# ZenPie 接口格式兼容与协议转换架构规范（核心组件 `protocol` 槽位）

> 状态：已落地 ABI `1.1`、内置四协议兜底转换、官方 `protocol-bridge` 插件与非对话接口同格式直通（[ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)、[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）。
> 配套文档：[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[03-plugin-abi.md](03-plugin-abi.md)、[07-websearch.md](07-websearch.md)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[12-middleware-and-observer.md](12-middleware-and-observer.md)。

---

## 1. 核心定位与设计边界

在多 AI 工具工作流中，客户端请求格式常与上游模型接口格式不一致（如 OpenAI 格式客户端调用 Claude 模型，或同一条备用路线内主备供应商采用不同接口格式）。ZenPie 在 `zenpie serve` 网关侧设置核心独占槽位 **`protocol`**（world `protocol-plugin`），遵循以下边界：

1. **相同格式直接转发、不同格式自动转换**：当入站格式与命中候选格式一致（`N == M`）时，宿主**不调用**转换器，直接走 `BodyHandle` 零拷贝流式直通；仅当命中异格式候选（`N != M`）时才按需执行转换。
2. **内置兜底 + 外部插件优先接管**：未安装外部 `protocol` 插件时，宿主内置编解码器（[`crates/zenpie-gateway/src/gateway/protocol_codec.rs`](../../crates/zenpie-gateway/src/gateway/protocol_codec.rs)）自动提供 4 套对话格式的 12 组有向互转；安装外部 `1.1` 插件（如 `ZenAppDev/zenpie-plugins` 中的 `core/protocol-bridge`，`http_allow_hosts = []` 零网络权限）后由外部插件优先接管。
3. **候选级调度与异格式备用切换**：转换位于网关候选循环内部，宿主以 `O(1)` 引用计数 `Bytes` 持有经过请求处理链后的原始入站请求；主候选遇到 `401/403/429/5xx` 回退到另一格式的备用候选时，始终从原始入站请求重新转换，不做二次链式互转。
4. **ABI `1.1` 黑盒契约**：[`wit/zenpie-plugin.wit`](../../wit/zenpie-plugin.wit) 仅暴露 `capabilities`、`translate-request` 与 `translate-response`，中间表示（Canonical IR）封装在插件内部不锁死 ABI；宿主 `GENERATIONS` 同时保留 `1.1` 与 `1.0`，旧 `1.0` 插件免重编加载（[03-plugin-abi.md §8.1](03-plugin-abi.md)）。

---

## 2. 7 套标准协议分层：4 套对话互转 + 3 套非对话直通

[`crates/zenpie-core/src/router.rs`](../../crates/zenpie-core/src/router.rs) 与 [`crates/zenpie-gateway/src/gateway/inference.rs`](../../crates/zenpie-gateway/src/gateway/inference.rs) 将 AI 接口（`:3625`）原生支持的 7 套协议显式划分为两类：

### 2.1 对话生成协议（`CHAT_PROTOCOLS` · 支持 4×4 跨格式互转）

| 规范协议 ID | 兼容别名 | 入站端点（`:3625`） | 模型名位置与流式判定 |
| --- | --- | --- | --- |
| `openai_chat` | `openai` | `POST /v1/chat/completions` | JSON Body `model`；`stream == true` |
| `openai_responses` | `responses` | `POST /v1/responses` | JSON Body `model`；`stream == true` |
| `anthropic` | — | `POST /v1/messages` | JSON Body `model`；`stream == true` |
| `gemini` | — | `POST /v1beta/models/{model}:generateContent` / `:streamGenerateContent`（含 `/v1/...` 与 `/publishers/...` 别名） | URL `{model}`；动作 `streamGenerateContent` |

- **模型目录联动**：`GET /v1/models` 与 `GET /v1beta/models` 按当前激活转换器的有向图展示原生可达及允许跨格式转换到达的模型（仅转换可达项附只读 `"translated": true`）。

### 2.2 非对话透传协议（`PASSTHROUGH_PROTOCOLS` · 严格同格式直接转发）

向量嵌入、文档重排与结构化选项判定在语义上不能与对话生成互转，因此统一采用**同格式直通**：

| 规范协议 ID | 兼容别名 | 入站端点（`:3625`） | 透传约束 |
| --- | --- | --- | --- |
| `embeddings` | `embedding`, `openai_embeddings` | `POST /v1/embeddings` | 复用调用密钥鉴权、网络范围、请求处理链、多密钥轮换、跨候选备用与远程服务器单跳转发；固定不触发跨格式转换 |
| `rerank` | `reranking`, `openai_rerank`, `cohere_rerank` | `POST /v1/rerank` | 同上；非流式遥测同时兼容 `usage` 与 Cohere 风格 `meta.tokens` |
| `systemone` | `system_one`, `decisions`, `decision`, `jev` | `POST /v1/systemone` | 同上；沙箱内 `router-core` 仍直连已授权外部 HTTPS 域名，不回连本机回环 |

非对话透传强制遵守四条不变量（由 [`tests/e2e/tests/daemon_passthrough.rs`](../../tests/e2e/tests/daemon_passthrough.rs) `E2E-PASS-001..005` 守卫）：
1. 选路固定令 `translatable_protocols = []`，未显式声明该透传协议的聊天候选绝不误接请求；
2. 禁止注入对话思考强度参数（`reasoning_effort` / `thinking`），禁止触发智能选路聊天摘要重入；
3. 上游模型名不变时直接零重序列化转发原始 `Bytes`（保障大批量向量浮点无损），模型名映射变化时仅改写顶层 `"model"` 字段；
4. 桌面端向 6 款 AI 编程工具同步对话模型列表时自动剔除纯向量/重排模型，避免污染对话模型选择器。

---

## 3. 执行流水线、远程服务器协同与有损降级

```text
入站请求 (格式 M) ──▶ 鉴权与网络范围守门 ──▶ 请求处理链 (格式 M) ──▶ router 选出候选序列 [Tier-1 同格式优先, Tier-2 可转换次选]
  └─ 遍历候选 C_i (目标格式 N):
       ├─ N == M：直接透传 BodyHandle 调用 provider.call 或远程服务器单跳转发（零拷贝）
       └─ N != M：
            1. protocol.translate-request(M → N, lossy_mode)
            2. 调用 provider.call 或发往远程服务器 N 端点（遇 401/403/429/5xx 且有后续候选则直接回退下一候选）
            3. 锁定最终响应（2xx 或最终错误体）后调 protocol.translate-response(N → M)
               （流式 2xx 经 body-new-pipe + zenpie:abi@1.1#return 提前交出响应头并逐块转换 SSE）
  ──▶ 响应处理链 (格式 M) ──▶ 返回客户端 + 记录 RequestTrace / 异步事件
```

- **高并发实例池与无停机排空**：`Slot::Protocol` 默认配置 `max_instances = 32`（硬上限 `128`，流式无进展超时 `stream_idle_timeout = 60s`，32 路并发 p95 TTFT `3.91 ms` 实测见 [ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)），并通过数据面激活代租约确保热切换或更新时在途长 SSE 流完整跑完后再销毁旧代。
- **远程服务器入口兜底**：始终先做网络范围校验；目标远程服务器模型支持入站格式 `M` 时直接同格式单跳透传，仅支持 `N` 时由本机入口完成 `M → N` 与 `N → M` 转换，严格维持 `X-Zenpie-Hops-Remaining: 0` 单跳不变量。
- **双档降级与故障隔离**：
  - `best_effort`（默认）：尽力映射系统指令、多模态、工具调用、思考文本与流式 Token 用量，丢弃跨厂商不可验证的专属字段（如加密思考签名、`cache_control`、`logprobs`）并在 `RequestTrace` 与可选 `X-Zenpie-Translation-Warnings` 响应头记录提示。
  - `strict`：遇到目标格式无法原生表达的字段立即返回 `400 (unsupported_feature)`。
  - 转换器在响应头发出前发生异常且存在后续候选时自动回退下一候选（无后续候选返回 `502 translation_failed`）；响应头发出后异常则终止流并回收全部 `BodyHandle`。

---

## 4. 管理接口、界面归位与端到端验收

- **管理接口与桌面端归位（对齐 [02-layout.md](02-layout.md)）**：管理接口（`:3626`）提供 `GET/PUT /api/v1/protocol` 与 SSE `protocol.updated`，并在 `TraceHop` 记录 `upstream_protocol`、`translated` 与 `translation_warnings`。桌面端不设独立侧栏项，在 **`路由与转发 -> 接口格式兼容 (4×4)`** 标签页内直接平铺展示 4×4 格式兼容矩阵、可复制的本地接口地址、兼容模式切换与 `curl`/SDK 示例。
- **端到端验收（[`tests/e2e/tests/daemon_protocol.rs`](../../tests/e2e/tests/daemon_protocol.rs) & [`daemon_passthrough.rs`](../../tests/e2e/tests/daemon_passthrough.rs)）**：覆盖同格式零拷贝（`E2E-PROTO-001`）、4×4 非流式/流式 SSE 互转（`002`）、`best_effort` vs `strict` 与错误体转写（`003`）、异格式回退与插件陷阱隔离（`004`）、远程服务器单跳跨格式与防外泄优先级（`005`）、热切换排空（`006`）、高并发长流取消零句柄泄漏（`007`），以及非对话透传（`E2E-PASS-001..005`）。
