# ZenPie 联网搜索（WebSearch）架构设计：`Slot::Tools` 反射与推理面混合协同

> 状态：`Slot::Tools` 工具插件（如 `tools-web-search`）承载 + `zenpie-gateway` 动态反射到 `/mcp` + 供应商插件自声明 `web_search` 能力 + 推理面原生透传/跨格式互转/有界模拟回退（零内核厂商硬编码表，见 [ADR-0023](../adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)）。
> 配套文档：[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[03-plugin-abi.md](03-plugin-abi.md)、[09-mcp-hub.md](09-mcp-hub.md)、[14-protocol-translation.md](14-protocol-translation.md)。

---

## 1. 定位与微内核边界

ZenPie 不内置聊天界面，Core 与桌面端也不内嵌搜索引擎厂商表或固定搜索源表单。搜索实现全部在插件里：

- **独立 `Slot::Tools` 插件承载搜索与抓取实现**：`web_search`、`fetch` 等工具由 `Slot::Tools` 插件（如 `tools-web-search`）通过 WIT `interface tools` 导出，参数、搜索源与密钥池完全由插件自带的 `ui-decl` 声明驱动。
- **网关动态反射到 `/mcp` 与二维矩阵**：`zenpie-gateway` 收集全部活跃 `Slot::Tools` 插件的工具（规范化 ID `tool:<plugin_id>::<name>`），通过 `ctx.plugin_tools` 注入 `Slot::Mcp::discover-catalog`（未装 `mcp-hub` 时也能经 `/mcp` 独立反射），并经 `GET /api/v1/mcp/tools` 渲染到 `MCP 服务` 页二维矩阵（默认关闭，按 AI 工具显式勾选）。
- **两条消费路径共用一套工具插件与多密钥轮换**：
  1. **显式 MCP 工具调用**：AI 工具通过 HTTP `/mcp` 或 `zenpie mcp [--profile <name>]` stdio 桥接调用已启用的 `tool:<plugin_id>::<name>`（如 `web_search` / `fetch`）。
  2. **推理请求内置搜索工具**：客户端在 `/v1/*` 或 `/v1beta/*` 推理请求中携带厂商原生联网搜索声明时，按模型供应商插件自声明的 `web_search` 能力自动原生直通、跨格式互转，或回退调用已反射的 `web_search` 工具（`Slot::Tools` 优先，兼容 `Slot::Mcp`）完成有界模拟合成。

---

## 2. 工具契约与推理面混合搜索流水线

```text
外部 AI 工具（Claude Code / Codex / OpenCode / Zed / Pi / ...）
  ├─ 1. MCP 调用 (/mcp 或 zenpie mcp) ─────────────────────────┐
  └─ 2. 推理请求原生搜索工具 (/v1/messages, /v1/responses, ...) │
         │                                                     ▼
         ├─ 供应商插件自声明原生支持（或经 protocol-bridge 互转）──▶ 直发上游模型
         └─ 上游不支持 / 设为模拟模式 ──▶ 有界模拟循环 ──▶ 活跃 Slot::Tools (web_search) / Slot::Mcp
                                                               │
                                                               ▼
                                          插件内多搜索源回退 + 宿主多密钥自动轮换 + 纯 Rust 受控出站
```

### 2.1 标准工具输入与输出

| 工具名称 | 规范化分配 ID 示例 | 输入参数 | 归一化输出 |
| --- | --- | --- | --- |
| `web_search` | `tool:tools-web-search::web_search` | `query: string`；可选 `max_results`、`allowed_domains`、`blocked_domains` | 搜索结果列表（标题、安全校验后的 URL、摘要与来源标识） |
| `fetch` | `tool:tools-web-search::fetch` | `url: string` | 最终 URL、标题、可读正文、截断标记与内容类型（严禁夹带任何密钥） |

各搜索源（AnySearch、Tavily、Exa、Brave、SearXNG 等）的协议差异、域名过滤、多源混排去重与冷却缓存全部收敛在 `Slot::Tools` 插件内部；Core 不保留任何搜索引擎清单或 `settings["search"]["sources"]` 结构解析。

### 2.2 插件分派与 AI 工具接入

- **宿主直派 `Slot::Tools`**：`zenpie serve` 在 `/mcp` 收到 `tool:<plugin_id>::<name>` 调用时，经完整 API Key 鉴权、Middleware 与 `RequestTrace` 后直派所属 `Slot::Tools` 插件（宿主调用预算上限 `120s`，实际仍按插件 `[limits].call_timeout_ms` 收窄），在 `ctx` 中传入 `{agent, caller_key_id, base_url, browser_session, available_media_models, now_unix_secs}`；`browser_session` 来自可选的 `X-Zenpie-Browser-Session` 请求头，仅用于浏览器插件隔离会话。
- **HTTP / stdio / 按需加载一致**：`zenpie mcp` stdio 桥接直接复用 `/mcp` 的调用密钥鉴权与按工具可见性过滤，并按临时 Key（或进程 ID）自动附加独立的 `X-Zenpie-Browser-Session`；设为按需加载（`dynamic`）时，AI 工具先经 `zenpie_find_tools` 检索，再经 `zenpie_call_tool` 动态调用 `load-tool-schema` 展开定义并执行。

### 2.3 推理面三模式路由与纯插件化 WebSearch

当推理请求携带原生联网搜索声明（Anthropic `web_search_*`、OpenAI Responses `web_search` / `web_search_preview`、OpenAI Chat `web_search_options` / `plugins: [{"id": "web"}]`、Gemini `googleSearch`）时，按全局或单供应商 `WebSearchMode`（`auto` 默认 / `native_only` / `emulate` / `off`）在三条路径之间裁决（[`crates/zenpie-gateway/src/gateway/inference/web_search.rs`](../../crates/zenpie-gateway/src/gateway/inference/web_search.rs)）：

1. **模式 1 — 供应商插件自声明原生直通**：网关不再维护静态厂商硬编码表，100% 读取模型供应商插件 `list-models` 返回的 `web_search` 能力字段（`supported`、`with_function_tools`、`quirks` 等）与 `capabilities.output_modalities`（媒体专用模型自动排除聊天路由与搜索注入）。
2. **模式 2 — 通用反射 `web_search` 工具模拟**：原生不支持或设为 `emulate` 时，[`crates/zenpie-gateway/src/gateway/inference/dispatch_provider_prep.rs`](../../crates/zenpie-gateway/src/gateway/inference/dispatch_provider_prep.rs) 中的 `can_emulate_web_search` 泛化检查活跃 `Slot::Tools`（优先）或 `Slot::Mcp` 是否存在可用 `web_search` 工具，由 [`crates/zenpie-gateway/src/gateway/inference/web_search/execute.rs`](../../crates/zenpie-gateway/src/gateway/inference/web_search/execute.rs) 驱动有界模拟循环（并发调用搜索工具并注入 `ctx.now_unix_secs` 与 `ctx.from_inference: true`），协议层轮次解析、搜索事件发射与消息追加全权委派 `Slot::Protocol`（`ws-parse-emit-round`、`ws-emit-searches`、`ws-append-round`、`ws-finish`）。
3. **跨格式互转、历史清洗与有界模拟循环**：经 `protocol-bridge` 互转四协议搜索声明与引用，在后续轮次剥离合成 `srvtoolu_zp_*` / `ws_zp_*` 工具块；模拟循环最多执行 `min(max_uses, 6)` 轮（附 `X-Zenpie-Searching` 防递归头），均不可用或设为 `off` 时平滑剥离搜索声明。

---

## 3. 界面归位、多密钥轮换与安全隔离

- **桌面端交互归位（对齐 [02-layout.md](02-layout.md)）**：不设独立 `WebSearch` 侧栏项，也不保留硬编码搜索源表单；所有活跃 `Slot::Tools` 插件反射出的工具（`web_search`、`fetch`、`generate_image`、`generate_video`、`generation_result` 等）均通过 `GET /api/v1/mcp/tools` 动态呈现在 `MCP 服务` 页二维矩阵中，点击行在右侧详情抽屉可一键跳转至该插件的通用 `ui-decl` 配置与密钥管理抽屉。
- **多密钥冷却与凭据零泄露**：插件内引用的所有密钥池均复用宿主多密钥调度与 `enc:v1:` 加密存储；仅确认额度/余额耗尽时冷却轮换，瞬态限流（RPM/TPM `429`）与 `502`/`503`/`504` 不拉黑健康密钥；密钥明文绝不进入工具返回值、日志或事件总线。
- **服务端强隔离与出站防护**：未分配给当前 AI 工具的反射工具在 `tools/list` 中不可见，越权调用返回与未知工具一致的错误；出站请求强制校验 `http_allow_hosts` HTTPS 白名单、拦截局域网/回环/危险重定向，并对抓取体积、超时与并发施加硬上限。

---

## 4. 端到端验收锚点

纳入 [06-e2e-testing.md](06-e2e-testing.md) 无外网本地 Fake 验收套件（[`tests/e2e/tests/daemon_plugins.rs`](../../tests/e2e/tests/daemon_plugins.rs)、[`tests/e2e/tests/desktop_matrix.rs`](../../tests/e2e/tests/desktop_matrix.rs)）：

- **`E2E-WEBSEARCH-001..004`**：`/mcp` 暴露并调用反射的 `web_search` / `fetch`、单源多密钥轮换与跨源故障切换、按 AI 工具白名单收窄，以及 `static` / `dynamic` 模式切换。
- **`E2E-WEBSEARCH-005..006`**：局域网/回环 SSRF 拦截、超大响应与全源失败安全报错，以及 `zenpie mcp` stdio 桥接与 `/mcp` 权限完全一致。
