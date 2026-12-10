# 非对话推理协议同协议透传（范围与验收规范）

> 状态：阶段 1 方案提案（只含规范文档，不修改 `docs/architecture/`，档位 L2） · 日期：2026-12-10
> 关联文档：[PRODUCT.md](../../PRODUCT.md)、[core-wasm-abi.md](core-wasm-abi.md)、[decision-routing-scope.md](decision-routing-scope.md)、[08-multi-instance-federation.md](../architecture/08-multi-instance-federation.md)、[12-middleware-and-observer.md](../architecture/12-middleware-and-observer.md)、[14-protocol-translation.md](../architecture/14-protocol-translation.md)。
> ADR 核对：[ADR-0003](../adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md)、[ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)、[ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)、[ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)、[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md) 记录的测试条件均未变化，沿用原结论。

## 1. 做完后的效果与范围边界

当前 `zenpied` 推理面（`127.0.0.1:3625`）只注册了 4 套对话生成协议（`openai_chat`、`openai_responses`、`anthropic`、`gemini`）。代码索引、本地检索增强（RAG）和结构化判定客户端无法通过同一把网关 API Key 复用 ZenPie 的多密钥池、故障切换与联邦节点。

本方案在推理面新增 **`POST /v1/embeddings`**、**`POST /v1/rerank`** 与 **`POST /v1/systemone`** 三个端点，并对上游统一采用**同协议透传**策略。做完后的效果：

- 客户端可以用现有的网关 API Key（`Authorization: Bearer` 或 `x-api-key`）直接请求上述三个端点，复用 API Key 模型白名单、安全域门禁、中间件脱敏/审计链、观察者事件、多密钥池切换、跨候选故障切换（Failover）、单跳对等联邦与请求追踪。
- 同协议请求在无需改写模型名时直接透传原始字节，改写模型名时只替换顶层 `model` 字段，不改动任何厂商扩展字段，响应体经 `BodyHandle` 流式通道零全量缓冲回传。
- 供应商模型目录自动识别 `embeddings`、`rerank`、`systemone` 能力，在 `GET /v1/models` 中向后兼容列出，同时在桌面端向编程 Agent（`claude`、`codex`、`opencode`、`pi`、`dsh`、`zed`）同步配置时自动剔除纯透传模型，避免向量或重排模型污染对话模型选择器。

明确不做的事：

1. **不做跨协议转换。** 向量嵌入、文档重排与结构化选项概率在语义上不能与对话生成互转。[crates/zenpie-gateway/src/gateway/protocol_codec.rs](../../crates/zenpie-gateway/src/gateway/protocol_codec.rs) 维持 4 套对话协议的 12 组有向互转，不将这三类载荷塞入 Canonical IR（对齐 [14-protocol-translation.md §1.3](../architecture/14-protocol-translation.md) 与 [PRODUCT.md](../../PRODUCT.md)）。
2. **不改 WIT 与 Wasm ABI。** [wit/zenpie-plugin.wit](../../wit/zenpie-plugin.wit) 的 `provider.call` 已通过通用 `http-request`（`url` + `BodyHandle`）承载任意 HTTP 路径，`router.select-candidates` 通过 JSON 字符串扩展协议名，存量 `1.0` / `1.1` 插件无需重新编译（[ADR-0003](../adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md)、[ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)）。
3. **不新增第三方依赖或桌面端一级导航。** 核心与宿主保持纯 Rust 零 C 编译（[ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)），主界面不增加新的侧边栏入口。
4. **暂不单独支持 Gemini `:embedContent` / `:batchEmbedContents` 路径风格。** 首期统一收敛在 `/v1/embeddings` 标准 JSON 路径，待出现必须走 Google 原生嵌入路径的客户端需求时再单独评估。

---

## 2. 协议标识、别名与入站契约

### 2.1 网关协议分层与规范标识

[crates/zenpie-core/src/router.rs](../../crates/zenpie-core/src/router.rs) 将网关原生支持的 7 套协议显式划分为两类：

- **`CHAT_PROTOCOLS`**（对话生成协议，允许经独占 `protocol` 槽位按能力矩阵互转）：`openai_chat`、`openai_responses`、`anthropic`、`gemini`。
- **`PASSTHROUGH_PROTOCOLS`**（非对话透传协议，严格限制同协议直通）：`embeddings`、`rerank`、`systemone`。
- **`STANDARD_PROTOCOLS`**：上述两类的有序并集（共 7 项）。

新增三套透传协议的入站契约如下表：

| 规范协议 ID | `normalize_protocol` 兼容别名 | 网关入站端点（`127.0.0.1:3625`） | 入站鉴权 | 模型名提取位置 | `stream` | 网关自身错误体格式 |
| --- | --- | --- | --- | --- | --- | --- |
| `embeddings` | `embedding`, `openai_embeddings`, `openai-embeddings` | `POST /v1/embeddings` | `Authorization: Bearer` / `x-api-key` | JSON Body `model` | 固定 `false` | OpenAI `{"error": {"message", "type", "code"}}` |
| `rerank` | `reranking`, `openai_rerank`, `cohere_rerank` | `POST /v1/rerank` | `Authorization: Bearer` / `x-api-key` | JSON Body `model` | 固定 `false` | OpenAI `{"error": {"message", "type", "code"}}` |
| `systemone` | `system_one`, `system-one`, `decisions`, `decision`, `jev` | `POST /v1/systemone` | `Authorization: Bearer` / `x-api-key` | JSON Body `model` | 固定 `false` | OpenAI `{"error": {"message", "type", "code"}}` |

[crates/zenpie-gateway/src/gateway/protocol.rs](../../crates/zenpie-gateway/src/gateway/protocol.rs) 与 [crates/zenpie-desktop/src/ui/protocol.rs](../../crates/zenpie-desktop/src/ui/protocol.rs) 的协议名归一化函数与上表保持完全一致（大小写不敏感，去除首尾空白）。

### 2.2 请求与响应载荷口径

宿主只要求请求体为合法 JSON 对象且包含非空字符串字段 `model`（缺失或非 JSON 对象时按网关既有规则返回 `400 invalid_request` 或 `404 model_not_found`），不校验也不裁剪各协议的业务字段：

1. **`POST /v1/embeddings`**（兼容 OpenAI / ZenMux / Jina / Voyage / vLLM 等嵌入接口）：
   - 请求保留 `input`（字符串、字符串数组或 Token ID 数组）、`dimensions`、`encoding_format`、`user` 等全部字段；
   - 响应原样透传上游 `data[].embedding` 与 `usage`。
2. **`POST /v1/rerank`**（兼容 Cohere / Jina / Voyage / ZenMux / vLLM 等重排接口）：
   - 请求保留 `query`、`documents`（字符串或对象数组）、`top_n`、`return_documents`、`rank_fields`、`max_chunks_per_doc` 等全部字段；
   - 响应原样透传上游 `results[]` 及 `usage` / `meta`。
3. **`POST /v1/systemone`**（兼容 TypeSafe Jev 结构化判定协议，载荷形态对齐 [decision-routing-scope.md §3.4（2）](decision-routing-scope.md)）：
   - 请求保留 `state`、`questions` 等全部字段；
   - 响应原样透传上游 `answers` 及可选 `usage`。
   - **出站边界说明**：外部客户端、本机脚本或其他联邦节点可直接调用网关的 `POST /v1/systemone`；运行在本机沙箱内的 `router-core` 插件受宿主 `HttpPolicy` 禁止访问本机回环地址约束，仍直连已授权的外部 HTTPS 决策域名。

---

## 3. 数据面执行不变量

在 [crates/zenpie-gateway/src/gateway/inference.rs](../../crates/zenpie-gateway/src/gateway/inference.rs) 中，`InferenceProtocol` 扩展 `Embeddings`、`Rerank`、`SystemOne` 三个变体，复用 `proxy` → `proxy_inner` → `proxy_dispatch` 管线，并强制满足以下条件：

### 3.1 强制同协议选路与零转换

1. 对 `PASSTHROUGH_PROTOCOLS` 请求，`proxy_dispatch` 固定令 `translatable_protocols = []`，不查询 `Slot::Protocol`。
2. 在 [crates/zenpie-core/src/router.rs](../../crates/zenpie-core/src/router.rs) 中：
   - `is_passthrough_only_protocol(inbound) == true` 时，`select_from_route` 忽略 `allow_protocol_translation`，只输出声明支持该协议的 Tier-1 同协议候选；
   - 未显式声明 `protocol` 或 `protocols` 的本机 `provider` 候选继续默认仅匹配 `openai_chat`。这保证既有的无协议标签聊天路由及指向聊天模型的 `default_route` 绝不会误接 `/v1/embeddings`、`/v1/rerank`、`/v1/systemone` 请求；无同协议候选命中时返回 `404 model_not_found`；
   - 未显式声明协议的联邦 `peer` 候选允许匹配 `STANDARD_PROTOCOLS`，随后在 `proxy_dispatch` 中核对目标 Peer 的 `FederationCatalog`：仅当对端模型支持相同入站协议（或对端目录未限制协议）时单跳转发，绝不触发入口跨协议转换。
3. 若外部自定义 `router` 插件返回了 `protocol` 与入站不一致的候选，`proxy_dispatch` 直接将该候选记为跳过，不调用 `protocol.translate-request`。

### 3.2 禁止注入对话推理参数与禁止递归决策

1. **禁止思考强度注入**：当 `protocol` 属于 `PASSTHROUGH_PROTOCOLS` 时，`proxy_dispatch` 不提取入站思考强度，不读取 `model_policy.reasoning_effort_for_agent` 注入 `reasoning_effort` / `thinking`，也不执行 Tier-4 思考强度降级重试，防止上游接口因未知字段返回 `400`。
2. **禁止动态选模摘要重入**：当 `protocol` 属于 `PASSTHROUGH_PROTOCOLS` 时，宿主跳过 [crates/zenpie-gateway/src/gateway/routing.rs](../../crates/zenpie-gateway/src/gateway/routing.rs) 的聊天消息扫描与 `build_prompt_digest`；即便外部 `router` 插件返回 `{"need_prompt_digest": true}`，宿主也不构造摘要、不二次重入，避免把重排文档当聊天历史处理或让 `/v1/systemone` 触发递归决策外呼。

### 3.3 请求体最小改写与响应直通

1. **零重序列化快路径**：当候选解析出的上游模型名 `eff_model` 与入站请求体中的 `model` 完全一致时，宿主直接将经过中间件链后的 `Bytes`（引用计数 `O(1)` 克隆）交给 `Body::from_bytes` 或联邦转发，不经过 JSON 重序列化，保证大批量嵌入文本或重排文档的字节零拷贝与浮点精度无损。
2. **仅改写 `model` 字段**：当路由别名或 `{provider_id}/{model_id}` 限定名映射使 `eff_model != model` 时，只修改顶层 `request["model"] = Value::String(eff_model)` 后序列化发出，其余键值保持不变。
3. **上游响应与故障切换**：
   - 发往本机 `provider.call` 的 `req.url` 原样保持入站规范路径（`"/v1/embeddings"`、`"/v1/rerank"` 或 `"/v1/systemone"`）；发往联邦 Peer 的 URL 为 `{peer.inference_url}{path}`；
   - 上游返回 `401`、`403`、`429` 或 `5xx` 且存在后续候选时，宿主按既有规则回报 `router` 与 `KeyPool` 并顺延切换下一候选；
   - 最终返回给客户端的 2xx 响应体与非 2xx 上游错误响应体均原样通过 `BodyHandle` 通道流式直通，不经 `protocol.translate-response` 改写。

### 3.4 中间件、联邦与遥测回填

1. **鉴权、安全域与中间件管线**：API Key 的 `models` 白名单、`ZoneScope` 安全域校验、单跳联邦头（`X-Zenpie-Hops-Remaining: 0`、`X-Zenpie-Via`）、跨安全域回退拦截（`allow_cross_zone_fallback`）、`middleware` 请求/响应链（含改写 `model` 越界时的 `scope_violation` 拦截）以及 `observer` 的 `request.started` / `request.completed` / `request.failed` 事件与对话协议保持完全一致。入站请求体大小沿用推理面统一的 `16 MiB` 上限。
2. **非流式 JSON 遥测提取**：`StreamTelemetryTracker` 在 `TelemetryMode::Json` 下（仍受 `MAX_JSON_TELEMETRY_BYTES` 缓冲上限保护，超大向量响应触发 `json_overflow` 时立即清空内部解析缓冲且不影响下游逐块转发）：
   - `Embeddings` 与 `SystemOne` 复用 `inspect_openai` 提取顶层 `model`（写入 `served_model`）及 `usage.prompt_tokens` / `usage.input_tokens` / `usage.completion_tokens` / `usage.output_tokens`（当仅提供 `usage.total_tokens` 且无生成输出时回退记入 `input_tokens`）；
   - `Rerank` 除兼容上述 `model` 与 `usage` 字段外，同时兼容读取 Cohere 风格的 `meta.tokens.input_tokens` 与 `meta.tokens.output_tokens`。

---

## 4. 模型自动发现、目录暴露与编程 Agent 防污染隔离

### 4.1 `supported_apis` 协议推导与存量路由自愈

在 [crates/zenpie-gateway/src/gateway/provider_models.rs](../../crates/zenpie-gateway/src/gateway/provider_models.rs) 中，上游模型目录（如 ZenMux 或 OpenAI 兼容聚合网关）常在单条模型上返回 `supported_apis` 而不单独返回 `protocols`，或由插件填了通用默认 `protocols: ["openai"]`。归一化规则调整如下：

1. 从 `supported_apis`（大小写不敏感，剥离可选 `/v1/` 或 `/v1beta/` 前缀）识别标准协议：
   - `chat.completions` / `chat_completions` / `chat` / `openai_chat` → `openai_chat`
   - `responses` / `openai_responses` → `openai_responses`
   - `messages` / `anthropic` → `anthropic`
   - `generatecontent` / `streamgeneratecontent` / `gemini` → `gemini`
   - `embeddings` / `embedding` / `openai_embeddings` → `embeddings`
   - `rerank` / `reranking` → `rerank`
   - `systemone` / `system_one` / `decisions` / `decision` / `jev` → `systemone`
2. **纯透传模型替换默认 `"openai"`**：
   - 若 `supported_apis` 识别出了至少一项协议，且其中**全部属于 `PASSTHROUGH_PROTOCOLS`**（不含任何 `CHAT_PROTOCOLS`），则该模型的 `protocols` 直接设为识别出的透传协议列表，**剔除**兜底填入的 `"openai"` / `"openai_chat"`，并清空 `reasoning_efforts`；
   - 若 `supported_apis` 同时包含对话协议与透传协议（或仅含对话协议），则在保留既有 `protocols` 的基础上补齐缺失协议（保持现有 `responses` 提升行为 100% 兼容）。
3. **存量自动路由自愈**：`sync_routes_with_config_for_plugins` 同步模型时，对已存在的 `auto_discovered == true` 路由条目，若对应供应商模型的归一化 `protocols` 发生变化（例如旧缓存曾把嵌入模型标为 `["openai"]`，现修正为 `["embeddings"]`），原地更新该自动路由候选的 `protocols`，绝不修改用户手建路由（`auto_discovered == false`）。

### 4.2 `/v1/models` 目录兼容与编程 Agent 落盘过滤

1. **`GET /v1/models` 与 `InferenceModelItem` 扩展**：
   - `GET /v1/models` 保持与 OpenAI 官方规范一致，列出当前调用方可见的全部启用模型（含对话模型与三类透传模型），每条模型 JSON 新增规范化后的 `"protocols": [...]` 数组；仅支持纯透传协议的模型不标记 `"translated": true`；
   - [crates/zenpie-api/src/lib.rs](../../crates/zenpie-api/src/lib.rs) 的 `InferenceModelItem` 按 [ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md) 追加可选字段 `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub protocols: Vec<String>`；
   - `GET /v1beta/models` 维持仅返回原生 `gemini` 或可从 `gemini` 转换到达的模型，天然不包含纯透传模型。
2. **编程 Agent 配置同步隔离**：
   - [crates/zenpie-desktop/src/agent_sync.rs](../../crates/zenpie-desktop/src/agent_sync.rs)（`available_agent_models_with_keypools`、`merge_live_or_fallback_models` 及实时 `/v1/models` 采集）在生成写入 6 家编程 Agent 原生配置文件的 `gateway.models` 与 `gateway.model_details` 时，过滤掉**仅支持非对话透传协议**的模型（判定条件：模型的有效 `protocols` 非空，且不存在任何属于 `CHAT_PROTOCOLS` 的协议）；
   - 同时支持对话协议与透传协议的多能力模型，或未携带协议元数据的旧自定义路由，继续正常保留在编程 Agent 模型列表中。

### 4.3 桌面端界面归位

遵守 [PRODUCT.md](../../PRODUCT.md) 克制扩展原则：

- [crates/zenpie-desktop/src/ui/key_sheet.rs](../../crates/zenpie-desktop/src/ui/key_sheet.rs)：`format_protocol_name` 补齐 `Embeddings`、`Rerank`、`SystemOne` 展示名；路由候选编辑抽屉的协议输入框占位提示更新为包含新增协议标识。
- [crates/zenpie-desktop/src/ui/protocol.rs](../../crates/zenpie-desktop/src/ui/protocol.rs)：`protocol_spec` 补齐三类协议的端点与说明；「协议转换」详情抽屉顶部的 4×4 跨协议转换矩阵保持只展示 4 套 `CHAT_PROTOCOLS`，在抽屉下方以紧凑只读说明列出 `/v1/embeddings`、`/v1/rerank`、`/v1/systemone` 三个同协议直通端点。

---

## 5. 跨仓职责与模块改动清单

### 5.1 主仓 `ZenAppDev/zenpie`

| 模块路径 | 改动职责 |
| --- | --- |
| [crates/zenpie-api/src/lib.rs](../../crates/zenpie-api/src/lib.rs) | `InferenceModelItem` 追加带 `#[serde(default)]` 的 `protocols: Vec<String>` |
| [crates/zenpie-core/src/router.rs](../../crates/zenpie-core/src/router.rs) | 定义 `CHAT_PROTOCOLS`、`PASSTHROUGH_PROTOCOLS`、`STANDARD_PROTOCOLS` 与 `is_passthrough_only_protocol`；扩展 `normalize_protocol`；透传协议禁 Tier-2 转换 |
| [crates/zenpie-gateway/src/gateway/protocol.rs](../../crates/zenpie-gateway/src/gateway/protocol.rs) | `normalize_protocol` 复用 `zenpie_core::router::normalize_protocol`，消除重复维护 |
| [crates/zenpie-gateway/src/gateway/provider_models.rs](../../crates/zenpie-gateway/src/gateway/provider_models.rs) | 扩展 `supported_apis` 协议推导；纯透传模型替换默认 `"openai"` 并清空 `reasoning_efforts`；`auto_discovered` 路由 `protocols` 自愈更新 |
| [crates/zenpie-gateway/src/gateway/inference.rs](../../crates/zenpie-gateway/src/gateway/inference.rs) | 注册 `/v1/embeddings`、`/v1/rerank`、`/v1/systemone`；实现同协议直通守门、禁注入 `reasoning_effort`、禁决策摘要重入、零重序列化快路径、`/v1/models` 输出 `protocols` 与非流式 JSON 遥测提取 |
| [crates/zenpie-desktop/src/agent_sync.rs](../../crates/zenpie-desktop/src/agent_sync.rs) | 过滤纯透传模型，防止写入编程 Agent 原生配置 |
| [crates/zenpie-desktop/src/ui/protocol.rs](../../crates/zenpie-desktop/src/ui/protocol.rs)、[key_sheet.rs](../../crates/zenpie-desktop/src/ui/key_sheet.rs) | 补齐协议展示名、抽屉同协议直通说明与手动路由占位提示 |

### 5.2 插件仓 `ZenAppDev/zenpie-plugins` 协同核查项

1. **`providers/*`（`provider-std`、`provider-zenmux`、`provider-glm` 等）**：核查 `provider.call` 对 `req.url` 为 `/v1/embeddings`、`/v1/rerank`、`/v1/systemone` 时均按 `base_url` + 路径 + Bearer 凭据原样转发（不设仅限聊天路径的白名单拦截），且 `provider.models` 保留上游返回的嵌入、重排与判定模型及其 `supported_apis` / `protocols`。
2. **`core/router-core`**：现有 Wasm 对未知协议字符串已按原值做同协议相等匹配，规范协议名可零重编工作；后续小版本同步补齐别名归一化（如 `decisions` → `systemone`、`openai_embeddings` → `embeddings`），并在入站协议属于 `PASSTHROUGH_PROTOCOLS` 时直接跳过外部决策调用。

---

## 6. 端到端验收锚点

全部基于 `tests/e2e/` 离线假上游（`Upstream`）自动运行，不访问公网：

| 锚点 | 验收重点 |
| --- | --- |
| `E2E-PASS-001` | **三端点同协议直通与零字段污染**：配置 `embeddings`、`rerank`、`systemone` 路由（含同名直通与逻辑别名改写 `model`）并开启全局 Agent 默认 `reasoning_effort = "high"`；分别请求 `POST /v1/embeddings`、`/v1/rerank`、`/v1/systemone`，断言假上游收到原样扩展字段（`dimensions`、`documents`、`top_n`、`state`、`questions`）、模型名按路由准确映射、请求体不含 `reasoning_effort`、`Slot::Protocol` 转换计数保持 `0` |
| `E2E-PASS-002` | **跨协议严格隔离与 `default_route` 防串台**：即使内置或外部 `protocol` 插件处于激活态且 `default_route` 指向 `openai_chat` / `anthropic` 对话模型，向对话模型或未注册模型发送 `/v1/embeddings`、`/v1/rerank`、`/v1/systemone` 请求仍返回 `404 model_not_found`；反之向纯透传模型发送 `/v1/chat/completions` 亦返回 `404`，且 `GET /v1beta/models` 不列出任何纯透传模型 |
| `E2E-PASS-003` | **密钥池轮换、跨候选故障切换与遥测回填**：主候选返回 `429` 或 `502` 时自动切换到备选候选成功返回；全部候选失败时原样透传最后一次上游非 2xx 错误体与状态码；`RequestTrace` 准确记录 `protocol`、`served_model` 与 `input_tokens`（覆盖 OpenAI `usage.prompt_tokens` 与 Cohere Rerank `meta.tokens.input_tokens`） |
| `E2E-PASS-004` | **单跳联邦透传与安全域守门**：节点 B 暴露 `embeddings` / `rerank` / `systemone` 模型，节点 A 通过 `peer_id/model` 或路由别名单跳转发成功，请求头携带 `X-Zenpie-Hops-Remaining: 0`；未开启 `allow_cross_zone_fallback` 时，本机/内网透传候选失败不会越界回退到公网节点 |
| `E2E-PASS-005` | **`supported_apis` 自动发现与编程 Agent 落盘零污染**：供应商 `models` 返回同时含对话模型与 `supported_apis: ["embeddings"]` / `["rerank"]` / `["systemone"]` 的模型目录（含旧缓存带 `protocols: ["openai"]` 的自愈场景）；断言 `GET /v1/models` 列出全部模型并附带准确 `protocols`，而桌面端 `plan_agent_sync` 产出的 Agent 配置仅包含对话模型，不含任何纯透传模型 |
