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

### 2.3 推理面四层混合 WebSearch（[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）

当推理请求携带原生联网搜索声明（Anthropic `web_search_20250305` / `web_search_20260209`、OpenAI Responses `web_search` / `web_search_preview`、OpenAI Chat `web_search_options`、Gemini `googleSearch`）时：

1. **供应商能力元数据（`provider.*`）**：各供应商在模型目录中声明 `web_search` 支持的协议、`with_function_tools` 约束（如 Gemini 同时携带普通函数工具时不支持原生搜索）与上游特性差异。
2. **模式裁决（[`crates/zenpie-core/src/config.rs`](../../crates/zenpie-core/src/config.rs)、[`crates/zenpie-gateway/src/gateway/inference.rs`](../../crates/zenpie-gateway/src/gateway/inference.rs)）**：支持全局与单供应商 `WebSearchMode`（`auto` 默认 / `native_only` / `emulate` / `off`）。原生支持则直通或跨格式互转；原生不支持（或设为 `emulate`）且 `Slot::Mcp` 已激活则走插件模拟；均不可用或设为 `off` 时平滑剥离搜索工具声明避免上游返回 `400`。
3. **跨格式互转与历史清洗（`protocol-bridge`）**：经 `CanonicalWebSearch` 互转四套协议的原生搜索声明、结果块与引用标注；模拟模式生成的 `srvtoolu_zp_` 合成工具块在后续多轮历史回放前自动剥离。
4. **薄宿主有界模拟循环（[`crates/zenpie-gateway/src/gateway/inference.rs`](../../crates/zenpie-gateway/src/gateway/inference.rs)）**：最多执行 `min(max_uses, 6)` 轮（附 `X-Zenpie-Searching` 防递归头），并发委派 `Slot::Mcp::call-tool("web_search", ...)` 并将结果合成为入站协议原生搜索事件与引用，同时累加 Token 用量与 `web_search_requests` 计数。

---

## 3. 界面归位、多密钥轮换与安全隔离

- **桌面端交互归位（对齐 [02-layout.md](02-layout.md)）**：不设独立 `WebSearch` 侧栏项；`web_search` / `fetch` 在 `MCP 服务` 页的「已添加与分配」二维矩阵中按 AI 工具勾选开关与「常驻 / 按需」模式，点击行打开右侧 `480px` 详情面板即可配置搜索源优先级与已保存的多密钥轮换。
- **多密钥冷却与凭据零泄露**：搜索源直接复用宿主多密钥调度与 `enc:v1:` 加密存储（`429`/`5xx` 退避冷却、`401`/`403` 自动摘除）；密钥明文绝不进入工具返回值、日志或事件总线。
- **服务端强隔离与出站防护**：未分配给当前 AI 工具的搜索能力在 `tools/list` 中不可见，越权调用返回与未知工具一致的错误；新增搜索源不会自动扩大既有受限工具白名单。出站请求强制校验 `http_allow_hosts` HTTPS 白名单、拦截局域网/回环/危险重定向，并对抓取体积、超时与并发施加硬上限。

---

## 4. 端到端验收锚点

纳入 [06-e2e-testing.md](06-e2e-testing.md) 无外网本地 Fake 验收套件（[`tests/e2e/tests/daemon_plugins.rs`](../../tests/e2e/tests/daemon_plugins.rs)、[`tests/e2e/tests/desktop_matrix.rs`](../../tests/e2e/tests/desktop_matrix.rs)）：

- **`E2E-WEBSEARCH-001..004`**：`/mcp` 暴露并调用 `web_search` / `fetch`、单源多密钥轮换与跨源故障切换、按 AI 工具白名单收窄，以及 `static` / `dynamic` 模式切换。
- **`E2E-WEBSEARCH-005..006`**：局域网/回环 SSRF 拦截、超大响应与全源失败安全报错，以及 `zenpie mcp` stdio 桥接与 `/mcp` 权限完全一致。
