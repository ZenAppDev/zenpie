# zenpie M×N 协议转换架构规范（独占 `protocol` 槽位）

> 状态：v1（2026-12-09，已落地 ABI `1.1` 与内置四协议兜底转换，核心选型见 [ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)、[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）。
> 配套文档：总体架构见 [01-architecture.md](01-architecture.md)，桌面端布局见 [02-layout.md](02-layout.md)，插件 ABI 与加载器见 [03-plugin-abi.md](03-plugin-abi.md)，端到端测试规范见 [06-e2e-testing.md](06-e2e-testing.md)，多实例对等联邦规范见 [08-multi-instance-federation.md](08-multi-instance-federation.md)，本地优先持久化与多层缓存见 [11-persistence-and-caching.md](11-persistence-and-caching.md)，中间件与观察者管线见 [12-middleware-and-observer.md](12-middleware-and-observer.md)，跨设备同步规范见 [13-cross-device-sync.md](13-cross-device-sync.md)，Core Wasm ABI 细节见 [core-wasm-abi.md](../specs/core-wasm-abi.md)。
> 适用范围：定义 ZenPie 网关侧独占槽位 `protocol`（M×N 推理协议转换）的职责边界、Core Wasm ABI `1.1` 次版本契约、`wasmi` 并发与热切换排空语义、候选级异构回退、多实例对等联邦协作、有损特性降级规则、桌面端归位及 E2E 验收锚点。

---

## 0. 已确定的核心决策（D1–D7）

| # | 决策 |
| --- | --- |
| D1 | **槽位命名、内置兜底与首批 4 协议全量互转**：新增网关侧独占槽位 **`protocol`**（`cardinality = "exclusive"`，world `protocol-plugin`，官方外部插件 `protocol-bridge`）；首批覆盖 **`openai_chat`**（`/v1/chat/completions`，兼容别名 `openai`）、**`openai_responses`**（`/v1/responses`）、**`anthropic`**（`/v1/messages`）与 **`gemini`**（`/v1beta/models/{m}:(stream)GenerateContent`）四套公开协议 12 组有向互转。磁盘未安装外部 `protocol` 插件时，宿主自动激活纯 Rust 内置兜底编解码器（[`crates/zenpie-gateway/src/gateway/protocol_codec.rs`](../../crates/zenpie-gateway/src/gateway/protocol_codec.rs)，`active_plugin = Some("builtin")`）；安装外部插件后外部插件保持完全优先权（[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)） |
| D2 | **同协议优先 + 激活即启用跨协议**：同协议候选始终排在最前并走 `BodyHandle` 零拷贝直通；内置兜底或外部 `protocol` 插件生效时，路由默认允许同协议优先 + 异协议次选，同时在路由组/候选级提供 `allow_protocol_translation: bool`（缺省 `true`）用于显式禁转；`/v1/models` 与 `/v1beta/models` 同步按能力矩阵暴露可经转换到达的模型 |
| D3 | **ABI `1.1` 黑盒契约 + IR 封装在转换层内部**：WIT 包次版本升至 `zenpie:plugin@1.1.0`（宿主 `GENERATIONS` 保留 `1.1` 与 `1.0` 兼容代，预发布 `0.1` 已按 [ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md) 退役，存量 `1.0` 插件零重编）；WIT 仅暴露 `capabilities`、`translate-request`、`translate-response`，规范中间表示（Canonical IR）不锁死 ABI；对最终返回给客户端的非 2xx 上游错误体亦经 `translate-response` 转回入站协议格式（Failover 判定仍基于原始状态码） |
| D4 | **双档有损降级（默认 `best_effort` + 可选 `strict`）**：默认 `best_effort` 尽力映射核心语义、安全丢弃不可表达字段并在 `RequestTrace` 与可选诊断头记录有损警告；开启 `strict` 时遇到不可无损表达的关键特性返回 `400 (unsupported_feature)` 明确拒绝 |
| D5 | **多实例对等联邦入口兜底转换**：若目标 Peer 目录声明该模型原生支持入站协议 `M`，继续同协议单跳透传；若 Peer 仅支持 `N` 且入口节点激活了 `protocol` 插件，则由入口节点在发出前完成 `M → N`、收到响应后完成 `N → M`，严格保持单跳非传递与安全域隔离 |
| D6 | **高并发实例池、独占流式排空与候选级故障降级**：为 `Slot::Protocol` 提供独立高并发实例池配额（默认 `max_instances = 32`，可配置）与流式无进展超时（`stream_idle_timeout = 60s`）；宿主补齐独占槽位数据面 `Arc<WasmPlugin>` 原子获取与在途排空守卫；转换插件在请求阶段或响应头未发出前异常时，若有下一候选则视为候选失败继续 Failover（否则返回 `502 translation_failed`），响应头已发出时以流错误中止并回收句柄 |
| D7 | **桌面端收敛至「模型与路由」**：严守 [02-layout.md §2.3](02-layout.md)，不挂载左侧「能力中心」一级导航，与 `router` 同位收敛于「模型与路由」固定工作区；未安装任何 `protocol` 插件时折叠静默，零界面噪音 |

---

## 1. 定位、原则与边界

### 1.1 为什么是独占 `protocol` 槽位（而非 `middleware`、`provider` 或硬编码内核）

ZenPie 推理面默认奉行 **“同协议零拷贝直通”**，但在多 Agent 工作流中常出现入站客户端与上游供应商协议错配（例如仅支持 OpenAI Chat 的客户端调用 Anthropic Messages 专属模型，或 Claude Code 调用仅提供 OpenAI Responses / Gemini 端点的上游，或同一路由组内主备候选采用异构协议）。

- **不放入 `middleware.*`**：`middleware.on-request` 在 `router.select-candidates` **之前**执行（[12-middleware-and-observer.md §2](12-middleware-and-observer.md)），此时尚未确定命中的候选及其上游协议 `N`，且无法在主候选 `429/5xx` 触发跨源 Failover 到另一协议备候选时基于原始请求 `M` 重新转换。
- **不散落在各 `provider.*` 插件**：避免 `provider-std`、`provider-zenmux`、`provider-minimax`、`provider-glm`、`provider-opendesign`、`provider-copilot` 及社区插件重复维护 M×N 编解码，保持 provider 聚焦鉴权、KeyPool、端点映射、额度与极少量上游 quirk 修补。
- **保留独占 `protocol` 插件覆写与内置兜底双轨（[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）**：在未安装外部 `protocol` 插件时，宿主内置的 [`crates/zenpie-gateway/src/gateway/protocol_codec.rs`](../../crates/zenpie-gateway/src/gateway/protocol_codec.rs) 自动提供四协议 12 组有向流式/非流式兜底转换；一旦用户在磁盘安装外部 `protocol` 插件（如官方 `protocol-bridge` 或社区替代插件），外部插件立即取得优先权（启用或显式禁用均以外部插件状态为准）。

### 1.2 六条硬原则

1. **同协议零拷贝零退化**：当 `inbound_protocol == candidate_protocol` 时，宿主**绝不调用** `protocol` 插件，沿用既有 `BodyHandle` 零拷贝直通快路径，零额外延迟与内存分配。
2. **零启用零开销**：未安装或停用 `protocol` 插件时，`route_ctx.translatable_protocols` 为空，网关完全退化为现有严格同协议路由，既有行为 100% 兼容。
3. **候选级转换与异构 Failover**：转换发生在 `zenpied` 候选调度循环内部；原始入站请求 `M` 保留至找到可用候选为止，主候选失败可无损切换到不同协议的下一候选。
4. **最小权限与零隐式网络**：`protocol` 插件是纯数据转换器，推荐权限为 `http_allow_hosts = []`、`storage = false`、`use_slots = []`，不触碰用户凭据、不自行发外网请求。
5. **不越权、不穿防**：所有鉴权、Agent 模型白名单、联邦单跳限制（`X-Zenpie-Hops-Remaining: 0`）、防环头（`X-Zenpie-Via`）与安全域门禁（`allow_cross_zone_fallback`）均在宿主执行，转换插件不可绕过或伪造。
6. **纯 Rust 零 C 编译与 ABI 向后兼容**：核心与宿主库严守 [ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md) 零 C 红线；ABI 演进严格按 [ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md) 以 `1.1` 次版本加法推进，存量 `1.0` 插件免重编继续加载（预发布 `0.1` 已退役）。

### 1.3 核心非目标

- 不在内核固化 Canonical IR 结构或私有协议脚本引擎；
- 不在 `protocol` 插件中承接生图/生视频/音频 TTS/STT 等长尾多模态中转（对齐 [PRODUCT.md](../../PRODUCT.md)）；
- 不改变现有 `provider.*` 插件的 WIT 接口——`provider.*` 继续只接收它声明支持的标准协议请求。

---

## 2. 协议标识体系与入站入口扩展

### 2.1 四套标准协议规范标识

为区分 OpenAI Chat Completions 与 OpenAI Responses 两套差异显著的 API 契约，网关与路由统一采用以下规范协议 ID：

| 规范协议 ID | 兼容别名 | 网关入站端点（`127.0.0.1:3625`） | 模型名位置 | 流式判定 |
| --- | --- | --- | --- | --- |
| `openai_chat` | `openai` | `POST /v1/chat/completions` | JSON Body `model` | Body `stream == true` |
| `openai_responses` | `responses` | `POST /v1/responses`（**本次补齐**） | JSON Body `model` | Body `stream == true` |
| `anthropic` | — | `POST /v1/messages` | JSON Body `model` | Body `stream == true` |
| `gemini` | — | `POST /v1beta/models/{model}:generateContent` / `:streamGenerateContent`（含 `/v1/models/...`、`/v1{,beta}/publishers/{p}/models/...` 别名） | URL 路径 `{model}` | 动作 `streamGenerateContent` |

**向后兼容归一化规则**：
- 旧路由配置或旧 `provider` 插件声明的 `"openai"`，在网关与 `router-core` 内部视为 **`openai_chat`** 的等价别名（对外日志与 `list-models` 仍兼容识别）；
- 已支持 `/v1/responses` 的供应商（如 `provider-zenmux`、`provider-minimax`、`provider-opendesign`、`provider-glm`）在 `list-providers` / 路由候选中可显式声明 `"openai_responses"`（与 `"openai_chat"` 并列）；未声明 `"openai_responses"` 的旧 provider 不会在同协议快路径收到 `/v1/responses`，而是自动走 `openai_responses → openai_chat`（或其他声明协议）转换或报错。

### 2.2 `zenpied` 入站补齐清单

在 `crates/zenpie-gateway/src/gateway/inference.rs` 中：
1. `InferenceProtocol` 枚举扩展为 `OpenAiChat`、`OpenAiResponses`、`Anthropic`、`Gemini`；
2. 注册 `POST /v1/responses` 路由入口，复用 `Authorization: Bearer` / `x-api-key` 鉴权、联邦防环头、`middleware` 管线与 OpenAI 规范错误体格式；
3. `/v1/responses` 与 `/v1/chat/completions`、`/v1/messages`、Gemini 共享同一套 `proxy_dispatch` 候选调度循环。

### 2.3 模型目录暴露口径（`/v1/models` 与 `/v1beta/models`）

当 `protocol` 独占槽位存在已激活插件时，宿主缓存其 `capabilities()` 返回的有向转换图 `E ⊆ P × P`（键为插件当前 `generation`，热切换或卸载自动失效）：
- 对任一本地或在线联邦模型 `m`（原生支持协议集合为 `P(m)`），其对入站协议 `M` 可达当且仅当：
  $$\exists\, N \in P(m),\quad (N = M)\ \lor\ \bigl(\text{allow\_translation}(m) \land (M, N) \in E\bigr)$$
- **`GET /v1/models`**：列出对 `openai_chat` 或 `openai_responses` 可达的模型；若模型原生不支持 OpenAI 协议而仅通过转换可达，附带只读元信息 `"translated": true`（不破坏 OpenAI 客户端反序列化）。
- **`GET /v1beta/models`**：除原生声明 `gemini` 的模型外，同样列出可通过 `(gemini → N) ∈ E` 转换到达且允许跨协议的模型。
- **未激活 `protocol` 插件时**：`E = ∅`，目录严格退化为仅展示原生协议可达的模型（同步收紧 `/v1/models` 与 `/v1beta/models` 的口径一致性，避免列出无法调用的模型）。

---

## 3. 数据面执行模型与异构 Failover 管线

### 3.1 完整请求与响应流向

```text
Agent / Client（入站协议 M ∈ {openai_chat, openai_responses, anthropic, gemini}）
  │
  ▼
[1. 鉴权、安全域锁定与联邦头校验]   API Key 校验 → Caller(EffectiveScope) + FederationContext
  │
  ▼
[2. Middleware 请求链]             M1 → ... → Mk (on-request)，仍在入站协议 M 视角下执行
  │                                保留原始入站快照 orig_req = (M, path, headers, body_bytes)
  ▼
[3. Router 选路]                   router.select-candidates(route_ctx 含 translatable_protocols)
  │                                返回有序候选列表 [C1, C2, ...]（同协议候选优先，异协议候选次选）
  ▼
[4. 候选调度与跨源回退循环]         for C_i in candidates:
  │  ├─ 联邦/安全域/熔断门禁校验（与现有规则完全一致）
  │  ├─ 判定目标协议 N = C_i.protocol.unwrap_or(M)
  │  │
  │  ├─【快路径 N == M】──────────────▶ 直接透传 BodyHandle 调 provider.call / 单跳 Peer（零拷贝）
  │  │
  │  └─【转换路径 N != M】
  │      ├─ 4a. 调 protocol.translate-request(ctx{M→N, model, lossy_mode}, orig_req)
  │      │      ├─ 成功 → 得到上游 (N 协议 path, headers, body_handle, translate_meta, warnings)
  │      │      └─ 失败 → 若 strict 400 直接返回客户端；若插件故障且有下一候选则 Failover
  │      ├─ 4b. 用转换后的 N 请求调 provider.call 或单跳转发 Peer
  │      ├─ 4c. 宿主检查上游原始 HTTP 状态码：
  │      │      若 status ∈ {401, 403, 429, 5xx} 且存在下一候选 → 回报 router & KeyPool，
  │      │      立即回收句柄并 continue 到 C_{i+1}（不浪费响应转换！）
  │      └─ 4d. 锁定最终响应（2xx 或最终透传给客户端的错误响应）：
  │             调 protocol.translate-response(ctx{N→M, status, stream, translate_meta}, upstream_resp)
  │             ├─ 流式 2xx：经 body-new-pipe + zenpie:abi#return 提前交出 M 响应头并背压流式转换 SSE
  │             └─ 非流式 / 最终错误体：转为 M 规范 JSON / 错误体返回
  ▼
[5. Middleware 响应链]             Mk → ... → M1 (on-response)，始终看到一致的入站协议 M 响应
  │
  ▼
[6. 响应返回客户端 + Trace/Observer 异步记录]
```

### 3.2 关键语义细则

1. **原始请求保真用于异构 Failover**：
   - 进入候选循环前，宿主以 `Bytes`（引用计数 `O(1)` 克隆）持有经过 `middleware.on-request` 后的原始入站请求体、路径与清洗后请求头；
   - 每次尝试异协议候选 `C_i` 都从原始 `M` 请求重新发起 `M → N_i` 转换，绝不做 `M → N_1 → N_2` 二次链式转换（防语义衰减与字段污染）。
2. **错误响应转换与 Failover 解耦**：
   - 上游返回的 `401 / 403 / 429 / 5xx` 仍由宿主基于**上游原始 HTTP 状态码**执行 KeyPool 回报与跨源 Failover；
   - 仅当该响应将被最终返回给客户端（包括 `400` 等客户端错、或全部候选耗尽后的最后一个错误）时，才将其交由 `protocol.translate-response` 格式化为入站协议 `M` 的标准错误载荷（例如 Anthropic `{"type":"error","error":{...}}` ↔ OpenAI `{"error":{...}}` ↔ Gemini `{"error":{"code":...,"status":...}}`），同时保持或按表映射 HTTP 状态码与 `Retry-After` 头。
3. **转换插件异常的故障隔离策略（D6）**：
   - **`translate-request` 返回 `invalid-input`（如 `strict` 模式拒绝不支持字段）**：属于客户端请求与当前目标不兼容，若存在同协议或支持该特性的后续候选允许尝试，否则直接返回 `400 (unsupported_feature)`；
   - **`translate-request` 或响应头发出前的 `translate-response` 发生 Wasm Trap / Fuel 耗尽 / 超时 / `internal`**：
     - 宿主立即销毁故障 Wasm 实例并回收全部 `BodyHandle`；
     - 在 `RequestTrace` 的当前 `TraceHop` 中记为 `outcome = "failed"`（附 `detail = "protocol_translation_failed: ..."`）；
     - 若存在下一候选，继续 Failover；若无后续候选，返回 `502 Bad Gateway`（`translation_failed`，按入站协议 `M` 封装错误体）。
   - **响应头已通过 `zenpie:abi#return` 流式发出后发生异常**：无法再改写 HTTP 状态码，宿主以流错误终止下游 `Body::Channel`、立即回收所有未释放句柄并在日志与 `Observer` 发出 `request.failed`。

---

## 4. WIT 契约、Core Wasm ABI `1.1` 与宿主运行时

### 4.1 Core Wasm ABI `1.1` 次版本演进（兼容 `1.0`）

遵循 [core-wasm-abi.md §11](../specs/core-wasm-abi.md) 与 [ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)：
- `wit/zenpie-plugin.wit` 包版本由 `zenpie:plugin@1.0.0` 升至 **`zenpie:plugin@1.1.0`**，只做加法，不修改任何现有接口或函数签名；
- `crates/zenpie-abi/src/core.rs` 中：
  - `ABI_VERSION = "1.1"`、`WIT_PACKAGE = "zenpie:plugin@1.1.0"`、`ABI_MODULE = "zenpie:abi@1.1"`；
  - `GENERATIONS` 登记两代：`&[CURRENT (1.1), LEGACY_1_0 (1.0)]`（预发布 `0.1` 已按 ADR-0011 退役）；
  - 宿主通过 `wasmi::Linker::alias_module` 将同一套宿主导入实现并行挂到 `1.1` 与 `1.0` 两组模块名下；现有已发布的 `1.0` 插件**无需重新编译即可无感加载**；
  - `plugin.toml` 中仅使用 `protocol` 新槽位的插件需声明 `abi_version = "1.1"`。

### 4.2 WIT 接口契约（`wit/zenpie-plugin.wit`）

完整接口与类型签名以 [`wit/zenpie-plugin.wit`](../../wit/zenpie-plugin.wit)（`package zenpie:plugin@1.1.0;` 中的 `interface protocol` 与 `world protocol-plugin`）及 [`crates/zenpie-abi/src/core.rs`](../../crates/zenpie-abi/src/core.rs) 为唯一真源，遵守以下不变量：

- `world protocol-plugin` 继承 `gateway-base` 并导出 `protocol` 接口。
- `capabilities() -> result<json-bytes, plugin-error>` 声明支持的协议集合、有向转换对及 `supports_strict`。
- `translate-request(ctx, req) -> result<translate-request-outcome, plugin-error>` 返回转换后的上游 `http-request`、可选透传 `meta`（上限 `64 KiB`）与有损 `warnings`。
- `translate-response(ctx, resp) -> result<translate-response-outcome, plugin-error>` 返回转换后的入站 `http-response`（流式经 `BodyHandle` 管道 + `zenpie:abi@1.1#return` 提前交出响应头）与 `warnings`。

### 4.3 控制面载荷 Schema（字段名 JSON，忽略未知字段）

1. **`capabilities()` 返回值**：
   ```json
   {
     "schema_version": 1,
     "protocols": ["openai_chat", "openai_responses", "anthropic", "gemini"],
     "pairs": [
       {"from": "openai_chat", "to": "anthropic", "streaming": true},
       {"from": "openai_chat", "to": "gemini", "streaming": true},
       {"from": "openai_chat", "to": "openai_responses", "streaming": true},
       {"from": "anthropic", "to": "openai_chat", "streaming": true}
     ],
     "supports_strict": true
   }
   ```
   - 宿主启动或激活/热重载 `protocol` 插件后调用一次 `capabilities()`，结果按插件 `generation` 缓存在内存中，不每次请求重复调用。

2. **`translate-request(ctx, req)` 的 `ctx`**：
   ```json
   {
     "schema_version": 1,
     "request_id": "req_01JFK8A...",
     "from_protocol": "openai_chat",
     "to_protocol": "anthropic",
     "inbound_model": "claude-sonnet-4-5",
     "upstream_model": "claude-sonnet-4-5-20250929",
     "stream": true,
     "lossy_mode": "best_effort",
     "agent_id": "opencode"
   }
   ```
   - 插件在 `translate-request-outcome.req.url` 中给出**目标协议 `N` 的规范网关路径**（例如 `/v1/messages`、`/v1/chat/completions`、`/v1/responses` 或 `/v1beta/models/{upstream_model}:streamGenerateContent?alt=sse`），随后由宿主原样传给 `provider.call` 或单跳 Peer。
   - `translate-request-outcome.meta`（上限 `64 KiB`）为请求级只读透传上下文（如请求模型名、生成的工具 ID 映射、是否请求了 `include_usage`），由宿主原样带入同一次候选的 `translate-response` 的 `ctx.request_meta` 中，使插件保持无状态可并发复用。

3. **`translate-response(ctx, resp)` 的 `ctx`**：
   ```json
   {
     "schema_version": 1,
     "request_id": "req_01JFK8A...",
     "from_protocol": "anthropic",
     "to_protocol": "openai_chat",
     "inbound_model": "claude-sonnet-4-5",
     "upstream_model": "claude-sonnet-4-5-20250929",
     "stream": true,
     "lossy_mode": "best_effort",
     "is_error": false,
     "request_meta": { "...": "..." }
   }
   ```
   - 流式转换时，插件调用 `host::body-new-pipe()` 拿到 `(read_handle, write_handle)`，立即通过 `zenpie:abi#return` 提前返回 `translate-response-outcome`（`resp.body = read_handle`，响应头已更新为目标协议 `M` 的 `content-type: text/event-stream` 并剥离过期 `content-length`），然后循环执行 `body-read-chunk(upstream_body)` → 增量 SSE 状态机转换 → `body-write-chunk(write_handle)` → 结束时 `body-finish(write_handle, None)`。
   - `warnings` 字符串列表上限 32 条、单条上限 256 字节，超限由宿主截断。

### 4.4 宿主槽位注册、流式数据面排空与高并发配额

1. **`Slot::Protocol` 注册**：
   - 在 `crates/zenpie-host/src/slot.rs` 新增 `Slot::Protocol`；
   - `cardinality() == Cardinality::Exclusive`；
   - `runs_in_gateway() == true`；
   - `as_str() == "protocol"`。
2. **独占槽位数据面 `BodyHandle` 调用与 `Retired` 排空闭环**：
   - 现有 `SlotBus::invoke` 仅传递纯控制面字节，无法携带 `BodyHandle`；
   - 宿主需在 `zenpie-host`（`SlotBus` / `PluginLoader`）新增独占槽位数据面租约原语（如 `acquire_exclusive_plugin(Slot::Protocol) -> Option<ActivePluginLease>`）：
     - 通过与 `SlotBus` 相同的 `ArcSwap` 原子读取当前激活代的 `(plugin_id, generation, Arc<WasmPlugin>)` 并持有该代的 in-flight 计数守卫（与 `Retired::drain()` 共享计数器）；
     - 守卫存活期间（覆盖整条流式 `CallOutput` 生命周期），热切换/热更新/停用会等待在途 SSE 转换流排空或在排空超时后优雅回收，新请求立即切到新代。
3. **`wasmi` 并发实例池与资源配额（D6）**：
   - `RuntimeConfig` 新增按槽位覆盖的实例池上限：`protocol` 槽位默认 **`max_instances = 32`**（可在配置中调整，硬上限 `128`），避免多 Agent 并发长 SSE 流触及默认 `8` 实例上限导致排队阻塞；
   - 流式阶段沿用 `stream_idle_timeout = 60s`（单次块读取或写出超过 60s 无进展即打断并回收实例与句柄）；
   - 单个 Wasm 实例实测仅约 384 KB（[wasmi-spike-results.md](../knowledge/wasmi-spike-results.md)），32 并发常驻上限仍控制在十余 MB 级别，且闲置 `idle_reclaim_secs` 自动回收。

---

## 5. 路由协作与多实例对等联邦

### 5.1 `router-core` 路由协作契约

1. **网关传入 `route_ctx` 增量字段**：
   ```json
   {
     "op": "route",
     "model": "claude-sonnet-4-5",
     "protocol": "openai_chat",
     "agent": "opencode",
     "stream": true,
     "translatable_protocols": ["anthropic", "gemini", "openai_responses"]
   }
   ```
   - `translatable_protocols` 为当前激活 `protocol` 插件声明的、可从入站 `protocol` 转换到达的目标协议列表；未激活插件时为空数组 `[]`。
2. **`RouteCandidate` 返回增量字段**：
   ```json
   {
     "target": "provider",
     "plugin": "provider-std",
     "provider": "anthropic",
     "pool": "anthropic",
     "model": "claude-sonnet-4-5-20250929",
     "protocol": "anthropic"
   }
   ```
   - `protocol` 缺省时，网关视为与入站协议 `M` 相同（向后兼容现有 `router-core v0.1.x`）。
3. **选路优先级与禁用开关（D2）**：
   - 路由组与单候选支持可选布尔字段 **`allow_protocol_translation`**（缺省 `true`，单候选覆写路由组）；
   - 当激活了 `protocol` 插件且 `allow_protocol_translation == true` 时，`router-core` 将候选分为两档输出：
     1. **Tier 1（同协议直通）**：声明支持入站协议 `M` 的候选，按路由策略（`failover`/`round_robin`/`random`）与熔断状态排序，**永远排在最前**；
     2. **Tier 2（可转换异协议）**：不支持 `M` 但支持 `translatable_protocols` 中某协议 `N` 的候选，按策略排序并显式填出选中的 `protocol: N`（若某候选同时支持多种可转换协议，按插件 `capabilities()` 偏好顺序选取其一），排在 Tier 1 之后。
   - 若某条敏感路由显式设 `allow_protocol_translation = false`，`router-core` 严禁返回异协议候选，网关侧亦做二次防御校验。

### 5.2 多实例对等联邦（Peer）跨协议规则（D5）

严格遵守 [08-multi-instance-federation.md](08-multi-instance-federation.md) 的**单跳非传递**与**安全域防外泄**铁律：

| 目标 Peer 目录声明的模型协议 | 入口节点是否激活 `protocol` | 入口节点执行行为 |
| --- | --- | --- |
| 包含入站协议 `M` | 任意 | **同协议单跳透传**（零拷贝直通，不触发转换） |
| 仅包含 `N`（不含 `M`）且 `(M→N) ∈ E` | 已激活 | **入口节点兜底转换**：入口节点调本机 `protocol.translate-request(M→N)` → 单跳发给 Peer 的 `N` 端点（仍携带 `X-Zenpie-Hops-Remaining: 0` 与 `X-Zenpie-Via`）→ 收到 Peer 的 `N` 响应后由入口节点 `translate-response(N→M)` 流式转回客户端 |
| 仅包含 `N`（不含 `M`） | 未激活 | Peer 节点本身若启用了转换插件可由 Peer 承接，或返回 `404 model_not_found`（不触发二次跳转） |

- 安全域检查（`caller.allows_zone_env`、`allow_cross_zone_fallback`）永远在调用 `translate-request` **之前**完成，绝不为被安全域拦截的候选浪费转换计算，也不允许转换结果改变目标 Peer 或绕过单跳门禁。

---

## 6. 参考官方插件设计（`ZenAppDev/zenpie-plugins` · `protocol-bridge`）

官方首批参考插件维护在独立仓库 `ZenAppDev/zenpie-plugins/core/protocol-bridge/`（`id = "protocol-bridge"`，`slot = "protocol"`，`kind = "wasm"`，`abi_version = "1.1"`，纯 Rust 零 C 编译，零网络权限 `http_allow_hosts = []`）。

### 6.1 内部星型架构（`M → Canonical IR → N`）

```text
core/protocol-bridge/src/
├── lib.rs                 # WIT 1.1 导出入口、capabilities()、流式管道驱动
├── ir.rs                  # Canonical IR（Request / Message / Part / Tool / Response / StreamEvent / Error）
├── codecs/
│   ├── openai_chat.rs     # OpenAI Chat Completions 编解码 + 增量 SSE 状态机
│   ├── openai_responses.rs# OpenAI Responses 编解码 + 增量 SSE 状态机
│   ├── anthropic.rs       # Anthropic Messages 编解码 + 增量 SSE 状态机
│   └── gemini.rs          # Gemini generateContent / streamGenerateContent 编解码 + 增量 SSE 状态机
└── tests/                 # 4×4 = 16 组非流式/流式/Tool Call/Thinking/Error Golden Tests
```

### 6.2 核心语义映射与有损降级矩阵（D4）

| 语义维度 | `openai_chat` | `openai_responses` | `anthropic` | `gemini` | `best_effort` 降级 | `strict` 行为 |
| --- | --- | --- | --- | --- | --- | --- |
| 系统指令 | `messages[role=system/developer]` | `instructions` / `developer` | 顶层 `system` | `systemInstruction` | 合并多条 system 并记录提示 | 可无损映射 |
| 文本与图片多模态 | `content[]`（text / image_url） | `input[]`（input_text / input_image） | `content[]`（text / image） | `contents[].parts[]`（text / inlineData / fileData） | URL 图片转不支持 URL 的上游时给出警告 | 无法直传的外部媒体 URL 报 `400` |
| 工具定义与调用 | `tools` / `tool_calls` / `role=tool` | `tools` / `function_call` / `function_call_output` | `tools` / `tool_use` / `tool_result` | `functionDeclarations` / `functionCall` / `functionResponse` | 缺省 `call_id` 自动合成确定性 ID 并经 `request_meta` 对齐 | 缺失非法 schema 报 `400` |
| 思考 / 推理块 | `reasoning_content`（扩展字段） | `reasoning` item + `summary` | `thinking` / `redacted_thinking` | `thought: true` part | 保留文本思考内容；丢弃跨厂商不可验证的加密 `signature` / `thoughtSignature` 并记警告 | 强制要求透传加密签名时报 `400` |
| 结构化输出 | `response_format` | `text.format` | 无原生等价（或工具模拟） | `responseMimeType` + `responseSchema` | 无法原生表达的严格 JSON Schema 丢弃并记警告 | 报 `400 (unsupported_feature)` |
| 专属高级参数 | `n > 1`、`logprobs`、`seed`、`prediction` | `previous_response_id`、`store`、内置托管工具 | `cache_control`、专属 `anthropic-beta` | `safetySettings`、`cachedContent` | 忽略不支持字段并写入 `warnings` | 触发 `400 (unsupported_feature)` |
| 流式 Usage & 结束原因 | 末块 `usage` / `finish_reason` | `response.completed` | `message_start` + `message_delta` | `usageMetadata` / `finishReason` | 跨事件累积后在目标协议规范位置输出 | 可映射 |

**诊断头约定**：当 `lossy_mode == "best_effort"` 且 `warnings` 非空时：
- 宿主始终写入 `RequestTrace` / `TraceHop`；
- 当网关配置 `protocol.expose_warning_header = true`（默认开启）时，在响应头附加 `X-Zenpie-Translation-Warnings`（逗号分隔的短码，如 `dropped:cache_control,dropped:thinking.signature`，长度上限 1 KiB）。

---

## 7. 配置、管理 API、可观测性与桌面端归位

### 7.1 `gateway.json` 与跨设备同步

在 `gateway.json`（仍由 `zenpied` 单写者维护）新增可选 `protocol` 段：

```json
{
  "protocol": {
    "lossy_mode": "best_effort",
    "expose_warning_header": true,
    "max_instances": 32
  }
}
```

- 跨设备同步（[13-cross-device-sync.md §3.1](13-cross-device-sync.md)）：随 `gateway/router.json` 或独立 `gateway/protocol.json` 导出非敏感配置，并在 `gateway/plugins-desired.json` 记录期望激活的 `protocol` 插件版本（新设备仍需 Stage 2 人工确认）。

### 7.2 管理面 API（`127.0.0.1:3626`）与追踪增量

- **`GET /api/v1/protocol`**：返回当前激活的 `protocol` 插件 ID/代数、已缓存的 `capabilities` 转换矩阵、`lossy_mode`、`expose_warning_header`、实例池并发配额与实时活跃流数/转换失败计数。
- **`PUT /api/v1/protocol`**：原子更新 `lossy_mode`（`best_effort` / `strict`）、`expose_warning_header` 与 `max_instances`，变更经 SSE `protocol.updated` 推送桌面端。
- **`RequestTrace` / `TraceHop` 增量字段**（`crates/zenpie-api/src/lib.rs`，全部 `#[serde(default, skip_serializing_if = ...)]` 向后兼容）：
  - `TraceHop` 新增：`upstream_protocol: Option<String>`、`translated: bool`、`translation_warnings: Vec<String>`；
  - `Observer` 的 `request.completed` / `request.failed` 事件补充 `inbound_protocol`、`upstream_protocol`、`translated`。

### 7.3 桌面端界面归位（D7 · 零侧边栏膨胀）

严格遵守 [02-layout.md §2.3](02-layout.md)：
- **不新增左侧「能力中心」一级导航项**；
- 在固定核心工作区 **「模型与路由」** 顶部或子面板增加 **「协议转换」状态条 / 抽屉**：
  - 展示当前激活的独占 `protocol` 插件（支持一键切换已装候选或跳转插件中心）、支持的 `M → N` 转换矩阵标签、降级模式切换（`尽力映射 (best_effort)` / `严格模式 (strict)`）以及各路由组的「允许跨协议转换」开关；
  - 在「用量与日志」调用链详情中，对发生转换的跳清晰标注 `openai_chat ⇄ anthropic` 徽标与有损警告列表；
  - **零插件极简态**：未安装任何 `protocol` 插件时，该面板折叠为轻量提示或保持静默，不干扰高频操作。

---

## 8. 工作区模块归属与分阶段实施路径

### 8.1 模块改动清单（对齐 `tests/deps` 架构守门）

| 仓库 / Crate | 核心职责增量 | 守门约束 |
| --- | --- | --- |
| `wit/zenpie-plugin.wit` | 升至 `1.1.0`，新增 `interface protocol` 与 `world protocol-plugin` | 仅加法，不改动现有签名 |
| `crates/zenpie-abi` | `core.rs` 升至 `1.1`，`GENERATIONS` 保留 `1.0`/`0.1`，登记 `PROTOCOL` 与 `protocol-plugin` | `wit-parser` 一致性测试全绿 |
| `crates/zenpie-plugin` / `zenpie-plugin-test` | SDK 适配 `1.1` 导出与流式提前返回辅助；测试套件补齐 `protocol` 槽位与合规断言 | 纯 Rust 零 C |
| `crates/zenpie-host` | 新增 `Slot::Protocol`（独占/网关）；实现独占槽位数据面租约 + `Retired` 排空守卫；支持按槽位配置 `max_instances` | `CC=/bin/false` 零 C（[ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)） |
| `crates/zenpie-api` / `zenpie-core` | 新增 `ProtocolConfig`、`ProtocolStatus`、`/api/v1/protocol` 及 `TraceHop` 转换字段 | 未知字段宽容、向后兼容 |
| `crates/zenpie-gateway` | 补齐 `/v1/responses` 入站；改造 `proxy_dispatch` 候选循环与联邦 Peer 入口兜底转换；暴露 `/api/v1/protocol` 与同步导出 | 不引入图形与 `zenpie-agent` |
| `crates/zenpie-client` / `zenpie-desktop` | 封装 `/api/v1/protocol`；在「模型与路由」呈现协议转换控制区、在「用量与日志」展示转换徽标与警告 | UI 不依赖 `zenpie-core`/`zenpie-gateway` |
| `zenpie-plugins/core/router-core` | 接收 `translatable_protocols`，实现「同协议优先 + 可配置异协议次选」并输出 `RouteCandidate.protocol` | 兼容无转换插件旧网关 |
| `zenpie-plugins/core/protocol-bridge` | 官方参考独占插件：实现 `M → IR → N` 4 协议全量互转（含 SSE 增量状态机与 `best_effort`/`strict`） | `http_allow_hosts = []`，`wasm32-unknown-unknown` 纯 Rust |

### 8.2 分阶段推进顺序

1. **Phase 0（前置 Spike · 1–2 天）**：编写最小 `wasmi` 流式 SSE 转换压测原型（复用 `spikes/wasmi` / `tests/e2e/benches`），实测 10k-token + Tool Call 增量流在 `wasmi` 解释器下的 TTFT、吞吐、Fuel 消耗与 32 路并发内存占用，校准 `fuel_slice` / `max_instances` 默认值。
2. **Phase 1（契约与宿主底座）**：落地 WIT `1.1`、`zenpie-abi` 三代并行兼容、`Slot::Protocol`、独占槽位数据面租约排空机制与 `zenpie-plugin-test` 合规用例，确保全仓现有 `1.0`/`0.1` 插件零回归。
3. **Phase 2（网关数据面与路由联动）**：`zenpied` 补齐 `/v1/responses`、候选循环按需转换、Peer 入口兜底转换、`/api/v1/protocol` 与 `TraceHop` 字段；`router-core` 升级两档选路。
4. **Phase 3（官方 `protocol-bridge` 插件与桌面端闭环）**：在 `zenpie-plugins` 交付 `core/protocol-bridge`（4×4 全量 Golden Tests）与 `registry.json`；桌面端「模型与路由」接入状态面板与开关；全量跑通 §9 E2E 验收套件。

---

## 9. E2E 验收锚点

全部纳入 [06-e2e-testing.md](06-e2e-testing.md) Layer B（`daemon`）Hermetic 无外网验收体系（本地随机端口 + Fake OpenAI/Anthropic/Gemini 上游 + 真实编译的 `protocol-bridge.wasm` 与 `router-core.wasm`）：

| 锚点 | 验收重点 |
| --- | --- |
| `E2E-PROTO-001` | **零插件向后兼容与同协议零拷贝**：未装 `protocol` 插件时异协议请求维持 `404 (model_not_found)`；装入并激活后，同协议请求（如 OpenAI→OpenAI、Anthropic→Anthropic）完全不触发转换插件调用，`BodyHandle` 零拷贝直通且无延迟退化 |
| `E2E-PROTO-002` | **4×4 非流式与流式 SSE 互转矩阵**：覆盖 `openai_chat`、`openai_responses`、`anthropic`、`gemini` 跨协议非流式与流式 SSE 转换，验证文本、多轮对话、Tool Definition/Call/Result、基础 Thinking、Usage 与 Finish Reason 语义正确，且 SSE 首包提前返回无全量缓冲 |
| `E2E-PROTO-003` | **`best_effort` vs `strict` 与错误体规范化**：含跨协议不可表达字段（如 `cache_control`、`logprobs`）时，`best_effort` 成功透传并在 `RequestTrace` 与 `X-Zenpie-Translation-Warnings` 记录告警，`strict` 返回 `400 (unsupported_feature)`；上游返回非 2xx 最终错误时，响应体准确转为入站协议错误结构 |
| `E2E-PROTO-004` | **异构 Failover 与转换插件故障隔离**：路由组主候选为 `anthropic`、备候选为 `openai_chat`；主候选返回 `429` 时宿主基于原始入站请求自动回退并切换至备候选成功返回；注入 Trap/超时转换插件，验证响应头未发出前自动 Failover 至下一候选，响应头发出后干净中止流且 `live_body_handles()` 归零 |
| `E2E-PROTO-005` | **对等联邦单跳跨协议与安全域守门**：客户端以 `openai_chat` 请求仅在 Peer 上提供 `anthropic` 的模型，验证入口节点完成 `M→N` 与 `N→M` 转换且保留 `X-Zenpie-Hops-Remaining: 0`；验证未放行 `allow_cross_zone_fallback` 时安全域拦截优先于协议转换，不产生越界外泄 |
| `E2E-PROTO-006` | **独占热切换排空、卸载回退与模型目录联动**：在途长跨协议 SSE 流执行期间原子切换或热更新 `protocol` 插件，验证旧流平滑跑完再销毁旧代、新请求即时走新代；停用/卸载后 `/v1/models`、`/v1beta/models` 与路由立即回退为仅原生同协议模式，无残留句柄与实例 |
| `E2E-PROTO-007` | **高并发长流压力与取消防泄漏**：并发 16+ 条跨协议 SSE 长流（含半途中客户端断连取消），验证不触发 `max_instances` 饥饿死锁、无 Fuel 误杀，所有流结束后 `live_body_handles() == 0` 且实例池正确回收 |
