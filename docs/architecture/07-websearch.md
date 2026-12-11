# ZenPie 联网搜索（WebSearch）架构设计：MCP 工具反射与推理面混合协同

> 状态：纯插件化 `mcp-hub` 承载 + 推理面原生透传/跨格式互转/有界模拟回退（[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）。
> 配套文档：[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[03-plugin-abi.md](03-plugin-abi.md)、[09-mcp-hub.md](09-mcp-hub.md)、[14-protocol-translation.md](14-protocol-translation.md)。

---

## 1. 定位与微内核边界

ZenPie 是多 AI 工具能力编排与配置工作台，不内置聊天界面。对外部 AI 编程工具（`opencode`、`claude`、`codex`、`pi`、`dsh`、`zed`）而言，联网搜索不单设微内核槽位，也不单设侧栏菜单或独立 Profile 维度：

- **复用核心组件 `mcp` 槽位**：官方 4 个核心独占组件固定为 `router-core`（`router`）、`mcp-hub`（`mcp`）、`skills-hub`（`skills`）与 `protocol-bridge`（`protocol`）。`web_search` 与 `fetch` 由 `mcp-hub`（或社区替代 `mcp` 插件）统一实现并对外暴露。
- **两条消费路径共用一套搜索源与多密钥轮换**：
  1. **显式 MCP 工具调用**：AI 工具通过 HTTP `/mcp` 或 `zenpie mcp [--profile <name>]` stdio 桥接调用 `web_search` 与 `fetch`。
  2. **推理请求内置搜索工具**：客户端在 `/v1/*` 或 `/v1beta/*` 推理请求中携带厂商原生联网搜索声明时，按模型能力自动原生直通、跨格式互转，或回退调用 `Slot::Mcp::call-tool("web_search", ...)` 模拟合成。

---

## 2. 工具契约与推理面混合搜索流水线

```text
外部 AI 工具（Claude Code / Codex / OpenCode / Zed / ...）
  ├─ 1. MCP 调用 (/mcp 或 zenpie mcp) ─────────────────────────┐
  └─ 2. 推理请求原生搜索工具 (/v1/messages, /v1/responses, ...) │
         │                                                     ▼
         ├─ 上游原生支持（或经 protocol-bridge 跨格式互转）──▶ 直发上游模型
         └─ 上游不支持 / 设为模拟模式 ──▶ 有界模拟循环 ──▶ mcp-hub (web_search / fetch)
                                                               │
                                                               ▼
                                          多搜索源回退 + 宿主多密钥自动轮换 + 纯 Rust 受控出站
```

### 2.1 标准 MCP 工具输入与输出

| 工具 ID | 输入参数 | 归一化输出 |
| --- | --- | --- |
| `web_search` | `query: string`；可选 `max_results`、`allowed_domains`、`blocked_domains` | 搜索结果列表（标题、安全校验后的 URL、摘要与来源标识） |
| `fetch` | `url: string` | 最终 URL、标题、可读正文、截断标记与内容类型（严禁夹带任何密钥） |

上游搜索源（AnySearch、Tavily、Exa、Brave、DuckDuckGo 或自定义 HTTP 模板）的协议差异、域名过滤（原生字段或 `site:`/`-site:` 算子）、多源混合去重与冷却缓存全部在 `mcp-hub` 内部收敛。

### 2.2 插件分派与 AI 工具接入

- **宿主分派**：`zenpie serve` 调用 `mcp-hub` 的 `call-tool` 时统一传入调用方工具标识 `ctx.agent`、`tool-id`（`"web_search"` 或 `"fetch"`）与 `args`。
- **HTTP / stdio / 按需加载一致**：`zenpie mcp` stdio 桥接直接复用 `/mcp` 的调用密钥鉴权与按工具可见性过滤；设为按需加载（`dynamic`）时，AI 工具先经 `zenpie_find_tools` 检索，再经 `zenpie_call_tool` 展开定义并执行。

### 2.3 推理面三模式路由与四层混合 WebSearch（[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）

当推理请求携带原生联网搜索声明（Anthropic `web_search_*`、OpenAI Responses `web_search` / `web_search_preview`、OpenAI Chat `web_search_options` / `plugins: [{"id": "web"}]`、Gemini `googleSearch`）时，按全局或单供应商 `WebSearchMode`（`auto` 默认 / `native_only` / `emulate` / `off`）在三条路径之间裁决（[`crates/zenpie-gateway/src/gateway/inference/web_search.rs`](../../crates/zenpie-gateway/src/gateway/inference/web_search.rs)）：

1. **模式 1 — 模型原生直通与厂商兼容适配**：[`crates/zenpie-gateway/src/gateway/provider_models/web_search.rs`](../../crates/zenpie-gateway/src/gateway/provider_models/web_search.rs) 在模型目录补全已知供应商（DeepSeek、OpenRouter、xAI、Volcengine/Ark、GLM/Zhipu、MiniMax、Anthropic、OpenAI、Gemini）的原生支持、`with_function_tools` 约束与 `quirks`；同协议原生直通时自动重写厂商差异（DeepSeek Flash 转 `deepseek_web_search` / `deepseek_read_url`、OpenRouter 转 `plugins: [{"id": "web"}]`、xAI/Ark 剥离不支持的 `include` 或扩展字段）。
2. **模式 2 — `mcp-hub` 内置搜索源与多源混排**：原生不支持或设为 `emulate` 时，宿主经 `Slot::Mcp::call-tool("web_search", ...)` 委派并注入 `ctx.now_unix_secs`（供插件做缓存 TTL 判定而无需新增时钟导入）与 `ctx.from_inference: true`（[`crates/zenpie-gateway/src/gateway/inference/web_search/round.rs`](../../crates/zenpie-gateway/src/gateway/inference/web_search/round.rs)）；`settings.search.sources[]`（[`crates/zenpie-desktop/src/hub/search.rs`](../../crates/zenpie-desktop/src/hub/search.rs) `SearchSourceDraft`）支持 `enabled`、多密钥 `pool` 与 `mix` 混排开关，在 `mcp-hub` 内完成多源去重混排与冷却回退。
3. **模式 3 — 第三方 MCP 工具委派（`search.mcp_tool`）**：`can_emulate_web_search`（[`crates/zenpie-gateway/src/gateway/inference/dispatch_provider_prep.rs`](../../crates/zenpie-gateway/src/gateway/inference/dispatch_provider_prep.rs)）同时识别 `mcp-hub` 的 `search.sources` 启用源与 `search.mcp_tool`（委派外部 MCP 工具如 `exa::search`）或自定义 `Slot::Mcp` 插件；`parse_mcp_search_hits` 统一解析结构化 `results`/`items` 与嵌套 Markdown/URL 文本结果。
4. **跨格式互转、历史清洗与有界模拟循环**：经 `protocol-bridge` 互转四协议搜索声明与引用，在后续轮次剥离合成 `srvtoolu_zp_*` / `ws_zp_*` 工具块；模拟循环最多执行 `min(max_uses, 6)` 轮（附 `X-Zenpie-Searching` 防递归头），均不可用或设为 `off` 时平滑剥离搜索声明。

---

## 3. 界面归位、多密钥轮换与安全隔离

- **桌面端交互归位（对齐 [02-layout.md](02-layout.md)）**：不设独立 `WebSearch` 侧栏项；`web_search` / `fetch` 在 `MCP 服务` 页二维矩阵中按 AI 工具勾选开关与「常驻 / 按需」模式，点击行在右侧面板配置搜索源、`mix` 混排与多密钥轮换。
- **多密钥冷却与凭据零泄露**：搜索源直接复用宿主多密钥调度与 `enc:v1:` 加密存储（`429`/`5xx` 退避冷却、`401`/`403` 自动摘除）；密钥明文绝不进入工具返回值、日志或事件总线。
- **服务端强隔离与出站防护**：未分配给当前 AI 工具的搜索能力在 `tools/list` 中不可见，越权调用返回与未知工具一致的错误；出站请求强制校验 `http_allow_hosts` HTTPS 白名单、拦截局域网/回环/危险重定向，并对抓取体积、超时与并发施加硬上限。

---

## 4. 端到端验收锚点

纳入 [06-e2e-testing.md](06-e2e-testing.md) 无外网本地 Fake 验收套件（[`tests/e2e/tests/daemon_plugins.rs`](../../tests/e2e/tests/daemon_plugins.rs)、[`tests/e2e/tests/desktop_matrix.rs`](../../tests/e2e/tests/desktop_matrix.rs)）：

- **`E2E-WEBSEARCH-001..004`**：`/mcp` 暴露并调用 `web_search` / `fetch`、单源多密钥轮换与跨源故障切换、按 AI 工具白名单收窄，以及 `static` / `dynamic` 模式切换。
- **`E2E-WEBSEARCH-005..006`**：局域网/回环 SSRF 拦截、超大响应与全源失败安全报错，以及 `zenpie mcp` stdio 桥接与 `/mcp` 权限完全一致。
