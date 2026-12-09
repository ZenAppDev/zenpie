# zenpie 中间件与观察者执行管线规范（M4）

> 状态：草案 v1（2026-12-08，M4 立项规范）。
> 配套文档：总体架构见 [01-architecture.md](01-architecture.md)，桌面端布局见 [02-layout.md](02-layout.md)，插件 ABI 与加载器见 [03-plugin-abi.md](03-plugin-abi.md)，端到端测试规范见 [06-e2e-testing.md](06-e2e-testing.md)，WebSearch 规范见 [07-websearch.md](07-websearch.md)，多实例对等联邦规范见 [08-multi-instance-federation.md](08-multi-instance-federation.md)，本地优先持久化与多层缓存见 [11-persistence-and-caching.md](11-persistence-and-caching.md)，跨设备同步规范见 [13-cross-device-sync.md](13-cross-device-sync.md)，Core Wasm ABI 细节见 [core-wasm-abi.md](../specs/core-wasm-abi.md)。
> 适用范围：定义 `zenpied` 网关侧多例 `middleware.*`（请求/响应洋葱拦截链）与 `observer.*`（异步只读观测扇出总线）的编排语义、零拷贝流式规则、故障策略、脱敏隔离边界、管理 API、桌面端交互归位及 E2E 验收锚点。

---

## 1. 定位、原则与边界

`middleware` 与 `observer` 是 [01-architecture.md §1.1](01-architecture.md) 已预留的两类网关侧多例槽位（`cardinality = "multi"`，运行于 `zenpied`），在 `wit/zenpie-plugin.wit` 中已定义 `interface middleware` 与 `interface observer`。本规范定义它们在 `zenpied` 数据面与控制面中的确定性执行语义。

### 1.1 五条硬原则（对齐 [PRODUCT.md](../../PRODUCT.md)）

1. **零启用零开销**：未配置或未启用任何 `middleware.*` / `observer.*` 时，网关直接跳过管线循环与事件序列化，推理与 MCP 路径零额外分配与延迟。
2. **显式确定性顺序**：`middleware.*` 的执行顺序严禁依赖目录扫描顺序、插件 ID 字典序或哈希表遍历，必须由 `gateway.json` 中的显式有序列表唯一确定。
3. **不越权、不穿防**：中间件位于鉴权与 Agent 作用域门禁之后，绝不允许放大 Agent 的模型/MCP 可见范围、绕过安全域 `allow_cross_zone_fallback = false` 或篡改联邦防环头（`X-Zenpie-Via` / `X-Zenpie-Hops-Remaining`）。
4. **流式零拷贝优先**：不改写请求体或响应体的中间件原样透传 `BodyHandle`，Wasm 线性内存零增长；需要流式改写 SSE 时，复用 [core-wasm-abi.md §5.6](../specs/core-wasm-abi.md) 的 `body-new-pipe` + `zenpie:abi#return` 提前交出响应头。
5. **观察者严格只读与零热路径阻塞**：`observer.*` 脱离请求关键路径运行在独立有界异步通道上；单个观察者慢响应、队列满、报错或 Wasm Trap 绝不允许影响推理/MCP 主请求或其他观察者；送入观察者前必须先经宿主凭据脱敏。

### 1.2 核心非目标

- 不在内核内置专用脚本引擎或硬编码脱敏正则：`middleware-redact`、`observer-ledger` 均作为标准 Wasm 插件维护在独立仓 `ZenAppDev/zenpie-plugins`（或社区仓库），与第三方插件零特权差异。
- 不将 `middleware.*` / `observer.*` 挂载到桌面端一级侧边栏（严守 [02-layout.md §2.3](02-layout.md) 防膨胀纪律）。
- 不把 `observer.*` 做成分布式日志收集器或强一致计费账本（遵守 [PRODUCT.md](../../PRODUCT.md) 不做企业集中审计与分账计费）。

---

## 2. 数据面执行模型：洋葱中间件链 + 异步观察者总线

```text
Agent / Client (127.0.0.1:3625：/v1/* 与 /mcp)
  │
  ▼
[1. 鉴权与作用域守门]  API Key 常量时间校验 → 锁定 EffectiveScope(Agent) 与 allowed_zones
  │
  ▼
[2. Middleware 请求链] 按 pipeline.middlewares 顺序执行 M1 → M2 → ... → Mk (on-request)
  │  ├─ 透传：req = None，原样沿用 BodyHandle（零拷贝）
  │  ├─ 改写：req = Some(new_req)，宿主立即回收被替换的旧 BodyHandle
  │  ├─ 短路：short_circuit = Some(resp) → 跳过后续中间件与上游，进入已执行前缀的逆序收尾
  │  └─ meta：各中间件返回的 meta 合并进 ctx.middleware_meta[plugin_id]
  │
  ▼
[3. 业务执行]          router → KeyPool → provider.* / 单跳 Peer 转发，或 mcp-hub
  │                    （宿主在发往 Peer 前强制重写/核验 X-Zenpie-Via 与 X-Zenpie-Hops-Remaining）
  ▼
[4. Middleware 响应链] 洋葱逆序执行 Mk → ... → M2 → M1 (on-response)
  │  ├─ 透传：原样返回输入 BodyHandle（SSE 字节帧不进 Wasm 内存）
  │  └─ 流式改写：body-new-pipe + zenpie:abi#return 提前交出响应头并背压写出转换后分片
  │
  ▼
响应返回给 Agent / Client
  │
  └──▶ [5. 宿主脱敏管线] 剥离/打码所有活跃 KeyPool 密钥、Authorization 与 Admin Key
         │
         ▼
       [6. 异步 Observer 扇出总线] 每插件独立有界 mpsc 队列（默认容量 1024）
         ├─▶ observer-1 (on-event / flush)
         ├─▶ observer-2 (on-event / flush)
         └─▶ observer-m (on-event / flush)
```

---

## 3. `middleware.*` 编排与运行时规则

### 3.1 `ctx` 请求上下文结构（`json-bytes`）

宿主向 `middleware.on-request` 与 `middleware.on-response` 传入统一 JSON 上下文，遵循字段名编码（接收方忽略未知字段）：

```json
{
  "schema_version": 1,
  "request_id": "req_01JFK8A...",
  "surface": "inference",
  "agent_id": "claude",
  "model": "claude-sonnet-4-5",
  "target_zone": "external",
  "short_circuited_by": null,
  "middleware_meta": {
    "middleware-redact": { "redacted_fields": 2 }
  }
}
```

- `surface`：`"inference"`（`/v1/*`）或 `"mcp"`（`/mcp`）；仅当该中间件在配置中订阅对应 `surfaces` 时才会被调用。
- `middleware_meta`：以 `plugin_id` 为键的只读传递表，前序中间件的 `request-outcome.meta` 自动合并，供后续中间件与自身 `on-response` 使用（单中间件 `meta` 上限 `64 KiB`）。

### 3.2 洋葱对称与短路语义

设启用的中间件顺序为 `[M1, M2, M3]`：

1. **正常流**：`M1.on-request → M2.on-request → M3.on-request → 上游 → M3.on-response → M2.on-response → M1.on-response`。
2. **短路流**：若 `M2.on-request` 返回 `short_circuit = Some(resp)`：
   - 不再执行 `M3.on-request` 与上游调用；
   - `ctx.short_circuited_by` 置为 `"M2"`；
   - 仅对其**外层已通过的中间件**逆序执行响应钩子（即仅执行 `M1.on-response`，不把 `M2` 自己构造的短路响应再喂回 `M2.on-response`）。
3. **冲突载荷判定**：若同一 `request-outcome` 同时给出 `req = Some(...)` 与 `short_circuit = Some(...)`，视为插件返回 `invalid-input` 错误，按该中间件的 `on_error` 策略处理。

### 3.3 故障隔离策略（`fail_open` vs `fail_closed`）

中间件调用出现超时、Fuel 耗尽、Wasm Trap、非法 JSON 或返回 `PluginError` 时，宿主按该中间件配置的 `on_error` 策略精确处理：

| 策略 | 适用场景 | `on-request` 故障行为 | `on-response` 故障行为 |
| --- | --- | --- | --- |
| **`fail_open`**（通用默认） | 埋点增强、标签改写、非关键策略 | 记录结构化错误与指标，**旁路跳过**该中间件，沿用入参原样继续后续链（不污染原请求） | 记录错误，**旁路跳过**该中间件，沿用入参响应继续返回 |
| **`fail_closed`**（安全类推荐） | 敏感数据脱敏（如 `middleware-redact`）、合规拦截 | 立即中止请求，向客户端返回 `503 Service Unavailable`（错误码 `middleware_failed`，注明故障插件 ID），**绝不把未脱敏载荷发往上游** | 立即中止响应（若尚未发出响应头则返回 `503`；若已流式发出响应头则以错误终止流管道） |

> **安全提示**：安全/脱敏类插件可在 `plugin.toml` 的推荐说明中标注建议 `fail_closed`，但最终策略以宿主配置 `pipeline.middlewares[].on_error` 为准，用户可在桌面端与管理 API 显式调整。

### 3.4 `BodyHandle` 零拷贝、替换与泄漏防线

- `on-request` / `on-response` 若不修改 body，直接透传原句柄（或返回 `req = None`），零内存拷贝。
- 若中间件调用 `body-from-bytes` 或 `body-new-pipe` 返回新句柄替换旧句柄，宿主在当前钩子返回后立刻释放不再被引用的旧句柄。
- 若单个中间件因超时/Trap 被打断，宿主立即释放该次调用新分配的所有悬空句柄并作废该 Wasm 实例（沿用 [core-wasm-abi.md §5.5](../specs/core-wasm-abi.md)）。
- 响应链中存在多个流式改写中间件时，宿主按序串联 `BodyHandle` 管道，背压自然由下游读取速率驱动，防止内存无界缓冲。

### 3.5 宿主不可篡改的保护头与边界

无论中间件在 `on-request` 返回何种改写结果，宿主在出链后强制复核：
- 禁止覆盖/伪造内部联邦头 `X-Zenpie-Via`、`X-Zenpie-Hops-Remaining`、`X-Zenpie-Request-Id`、`X-Zenpie-Deadline-Ms`、`X-Zenpie-Agent`；
- 禁止通过改写请求 URL/模型名突破当前 Agent 的 `EffectiveScope(Agent)` 或项目的 `allowed_zones`；命中越界直接以 `403 Forbidden`（`scope_violation`）拦截；
- 请求头与响应头单次改写总大小受宿主上限约束（默认 `64 KiB`）。

---

## 4. `observer.*` 异步只读观测总线

### 4.1 独立有界队列与背压隔离

每个处于激活且启用态的 `observer.*` 插件拥有独立运行上下文：

- **独立队列**：每插件独立 `tokio::sync::mpsc::channel(queue_capacity)`（默认 `1024`，宿主硬上限 `8192`）。
- **绝不阻塞热路径**：网关主路径仅执行 `try_send` 投递只读事件副本（所有活跃观察者共享同一份 `Arc<ObserverEvent>` 脱敏载荷，避免重复序列化）；队列满时按 `drop_newest` 立即丢弃并原子递增 `dropped_events`，绝不等待慢插件。
- **独立熔断与自愈**：单个观察者连续失败/Trap 达到阈值（默认 `5` 次）后进入短暂冷却（默认 `30 s`，期间跳过投递并累计 `circuit_open_drops`），冷却后半开探活一次，成功即恢复。
- **有序排空与 `flush()`**：
  - 周期性（默认每 `30 s` 且有新事件时）或收到 `POST /api/v1/observers/{id}/flush` 时调用 `observer.flush()`；
  - 插件停用、热重载（Stage 6）或 `zenpied stop` 优雅停机时，关闭通道并在排空预算内（默认 `5 s`）处理剩余队列并执行最后一次 `observer.flush()`。

### 4.2 强制宿主脱敏守门

事件在进入观察者总线前，必须统一经过与 [11-persistence-and-caching.md §3.3](11-persistence-and-caching.md) 相同的凭据脱敏管线：
- 自动抹除当前全部活跃 `KeyPool` 明文 Key、`Authorization` / `X-Api-Key` / `X-Zenpie-Admin-Key` 原始值与 OAuth Token；
- 仅传递非敏感摘要（如 `pool_id`、`key_id`、脱敏前缀、状态码、Token 计数、耗时、来源节点与安全域）；
- 默认不向观察者传递完整 Prompt / Completion 正文（除非用户在设置中显式开启 `include_bodies = false` 之外的选项，且依然经过凭据打码）。

### 4.3 标准事件目录（`schema_version = 1`）

| `event_type` | 触发时机 | 关键字段摘要 |
| --- | --- | --- |
| `request.started` | 通过鉴权进入管线时 | `request_id`, `surface`, `agent_id`, `model`, `timestamp_ms` |
| `request.completed` | 请求正常结束（含流式结束或短路） | `request_id`, `surface`, `agent_id`, `model`, `target_type` (`provider`/`peer`/`mcp`/`short_circuit`), `target_id`, `zone`, `cross_zone_fallback`, `status`, `ttft_ms`, `latency_ms`, `usage` (`input_tokens`/`output_tokens`), `middleware_trace` |
| `request.failed` | 鉴权外各阶段失败或中间件 `fail_closed` | `request_id`, `surface`, `agent_id`, `error_code`, `stage`, `latency_ms` |
| `keypool.outcome` | `KeyPool` 回报健康/冷却/失效 | `pool_id`, `key_id`, `outcome` (`ok`/`rate_limited`/`unauthorized`/`transient_error`), `cooldown_ms` |
| `mcp.tool_called` | `/mcp` 工具调用完成 | `request_id`, `agent_id`, `tool_id`, `source`, `load_mode`, `latency_ms`, `ok` |
| `plugin.lifecycle` | 插件激活、重载、停用或隔离 | `plugin_id`, `slot`, `action`, `generation`, `reason` |

---

## 5. 配置 Schema、管理 API 与 CLI

### 5.1 `gateway.json` 管线段（单写者仍为 `zenpied`）

```json
{
  "pipeline": {
    "middlewares": [
      {
        "plugin_id": "middleware-redact",
        "enabled": true,
        "surfaces": ["inference", "mcp"],
        "on_error": "fail_closed",
        "timeout_ms": 2000
      }
    ],
    "observers": [
      {
        "plugin_id": "observer-ledger",
        "enabled": true,
        "events": ["request.completed", "request.failed", "keypool.outcome", "mcp.tool_called"],
        "queue_capacity": 1024,
        "flush_interval_secs": 30,
        "timeout_ms": 3000
      }
    ]
  }
}
```

- 新激活的 `middleware` 插件默认追加到 `pipeline.middlewares` 末尾（`enabled = true`、`on_error = "fail_open"`），确保顺序完全确定。
- 停用或卸载对应插件时，运行时立即跳过该条目；重新启用时保留用户既定排序与故障策略。

### 5.2 管理面 API（`zenpie-api`，挂 `127.0.0.1:3626`）

| 端点 / 事件 | 说明 |
| --- | --- |
| `GET /api/v1/pipeline` | 读取当前中间件有序列表、观察者配置及实时运行健康快照（每中间件错误计数、每观察者 `queued` / `delivered` / `dropped_events` / `circuit_open`） |
| `PUT /api/v1/pipeline` | 原子更新中间件顺序、启停开关、`surfaces`、`on_error` 策略与观察者订阅事件（校验引用的插件已安装且槽位匹配） |
| `POST /api/v1/observers/{id}/flush` | 显式触发指定观察者立即执行 `flush()` 并返回结果 |
| SSE `pipeline.updated` | 管线顺序或启停变更时推送桌面端刷新 |
| SSE `observer.health_changed` | 某观察者进入熔断/恢复或发生队列丢弃告警时增量推送 |

### 5.3 桌面端交互归位（零侧边栏膨胀）

严格遵守 [02-layout.md §2.3](02-layout.md)，不增加一级导航项：
- **中间件链**：归入「模型与路由」页内的「请求管线（中间件）」子区（支持上移/下移调序、启停开关、适用入口 `推理 / MCP`、故障策略 `旁路放行 (fail_open) / 失败阻断 (fail_closed)` 以及展开该插件自身声明式设置表单）。
- **观察者**：归入「用量与日志」页内的「观测器（Observers）」抽屉/面板（展示已装观察者列表、投递/丢弃/熔断状态、订阅事件筛选、手工 `立即刷盘 (Flush)` 与插件设置）。
- **零插件极简态**：未安装任何 `middleware.*` 或 `observer.*` 插件时，上述入口保持折叠静默，不制造界面噪音。

---

## 6. 首批参考官方插件（独立仓库 `ZenAppDev/zenpie-plugins`）

按 D1 原则，首批参考插件仅依赖公开 `zenpie-plugin`（Core Wasm Track A）与 `zenpie-decl`，维护在独立插件仓库，无任何内核特权：

| 插件 ID | 槽位 | 职责摘要 | 典型权限声明 | 推荐默认策略 |
| --- | --- | --- | --- | --- |
| `middleware-redact` | `middleware` | 推理请求发往上游前把密钥、用户名、主机名、IP、邮箱、手机号、MAC 地址、身份证号、自定义词与自定义正则换成稳定占位符，响应（含 SSE 流与工具调用参数）回到网关时还原为原文，Agent 侧始终看到真实值（§6.1） | `http_allow_hosts = []`, `storage = true`（仅存插件密钥与识别出的用户名） | `fail_closed` |
| `observer-ledger` | `observer` | 将 `request.completed` / `mcp.tool_called` 聚合为按日用量账本，支持导出 CSV / JSON 或上报自定义 Webhook | `storage = true`（可选用户显式授权上报域名） | 只读异步 |

### 6.1 `middleware-redact` 设计要点

**目标与边界**：防止密钥与可识别本机或个人的值随推理请求发给模型服务商。脱敏只作用于离开网关的请求；Agent 读写的文件、执行的命令与网关本机日志不受影响。

1. **替换后还原，不提供“只替换”模式**：编程 Agent 会把模型回复里的路径、主机名与 IP 直接用于读文件、执行命令与写文件。只替换不还原时，这些操作会拿到占位符而失败，占位符还会被写进用户文件。因此 `on-response` 一律把占位符换回原文。
2. **稳定占位符**：占位符 = 插件密钥对原文做 HMAC-SHA256 后截断。同一原文在任何请求中得到同一占位符，多轮对话前后一致，上游提示缓存不因脱敏失效。
   - 密钥、主机名、IP、邮箱、手机号、MAC 地址、身份证号、自定义正则匹配值写成 `{{KIND_xxxxxxxx}}`（8 位小写字母或数字）；
   - 用户名与自定义词写成长度相近的纯字母假词，使文件路径仍像路径；
   - 系统提示末尾追加一段说明，要求模型在回复和工具调用中原样保留占位符与假词。
3. **映射不落盘**：Agent 每次请求都携带完整对话，还原只需本次请求实际替换到的“占位符 → 原文”映射。插件实例池不保证同一请求的 `on-request` 与 `on-response` 落在同一 Wasm 实例，所以映射经插件密钥以 AES-256-GCM-SIV 加密（`request_id` 作附加认证数据）后写入 `request-outcome.meta`，由 `on-response` 从 `ctx.middleware_meta` 取回解密。超过单中间件 `64 KiB` meta 上限时退回实例内存；取不到映射时响应原样透传并只记录次数。
4. **识别方式**：只用规则与用户设置，不在插件内运行模型。
   - 规则：常见服务商 API Key 前缀、`Bearer` 令牌、JWT、AWS 访问密钥、IPv4/IPv6（回环与未指定地址除外）、邮箱、手机号、MAC 地址、带校验位的身份证号；
   - 用户名：从请求中的家目录路径（`/Users/<name>`、`/home/<name>`、`C:\Users\<name>`）识别，同一请求中单独出现的同名值一并替换；
   - 用户设置：主机名列表与自定义词（整词匹配），以及自定义正则（`regex`，线性时间，限制编译大小；有捕获组时只替换第 1 组；正则无效时拒绝请求）。网关可能运行在其他机器，插件不读取宿主机的系统信息。
5. **不改写的内容**：带签名的思考块（Anthropic `thinking` / `redacted_thinking`、Gemini `thought` 与 `thoughtSignature`）与内联二进制数据既不替换也不还原，避免上游签名校验失败。
6. **覆盖范围**：只订阅 `inference` 面，处理 Anthropic `/v1/messages`、OpenAI `/v1/chat/completions` 与 Gemini `generateContent` / `streamGenerateContent`；其余路径原样放行。[14-protocol-translation.md](14-protocol-translation.md) 规划的 `/v1/responses` 入口落地后，需同步支持 `openai_responses` 请求与响应格式，否则该入口的请求不会被脱敏。
7. **插件存储**：`storage = true` 只保存 32 字节插件密钥与最多 8 个识别出的用户名，不保存占位符与原文的对照表。宿主尚无随机数导入，密钥在首次处理请求时由宿主生成的 `request_id` 与首个请求体经 SHA-256 派生；`request_id` 只回给客户端与直连对等节点，不发往模型服务商。
8. **推荐管线配置**：`surfaces = ["inference"]`、`on_error = "fail_closed"`、`timeout_ms = 5000`（整段对话在 Wasm 内解析，单次 1.3 MB 对话约 0.25 s，为接近 16 MiB 改写上限的请求留余量）。

**后续宿主改进（不在本插件范围）**：随机数导入；或仅回传给同一中间件 `on-response` 的私有上下文字段。二者任一落地后，可去掉由 `request_id` 派生密钥与经 meta 加密传递映射的做法。

---

## 7. 工作区模块归属（对齐 `tests/deps`）

| Crate | 职责增量 | 架构红线 |
| --- | --- | --- |
| `zenpie-api` | 新增 `PipelineConfig`、`MiddlewareBinding`、`ObserverBinding`、`PipelineStatus` 与 `/api/v1/pipeline*` 路径常量 | 纯契约，未知字段宽容 |
| `zenpie-core` | `GatewayConfig` 增加 `pipeline` 字段与校验逻辑 | 零 C 编译（[ADR-0004](../adr/0004-Gateway-stays-zero-C-while-desktop-C-sources-are.md)） |
| `zenpie-host` | 补齐 `Loader` 对 `Slot::Middleware` / `Slot::Observer` 多例调用封装（含 `BodyHandle` 透传/替换回收） | 复用 `wasmi` Core Wasm 运行时，零新 C 依赖 |
| `zenpied` | 在 `/v1/*` 与 `/mcp` 接入中间件洋葱执行器与独立有界观察者扇出总线，暴露 `/api/v1/pipeline` 与 `flush` | 不引入图形与 `zenpie-agent` |
| `zenpie-client` / `desktop` | 封装管线管理 API；在「模型与路由」与「用量与日志」提供零侧边栏膨胀的管线排序与观察者状态面板 | UI 层不依赖 `zenpie-core` / `zenpied` |

---

## 8. E2E 验收锚点（细化 M4 `E2E-ECO-001`）

全部纳入 [06-e2e-testing.md](06-e2e-testing.md) Layer B（`daemon`）Hermetic 验收体系（本地随机端口 + Fake LLM/MCP 上游 + 编译好的测试 Wasm 中间件/观察者插件，零外网）：

| 锚点 | 验收重点 |
| --- | --- |
| `E2E-MW-001` | **顺序确定性与洋葱对称**：同时挂载 `M1`、`M2`、`M3` 三个中间件，验证请求按 `M1→M2→M3`、响应按 `M3→M2→M1` 依次执行且 `middleware_meta` 正确透传；调整配置顺序并调用 `PUT /api/v1/pipeline` 后新请求即时按新顺序生效；`M2` 短路时跳过 `M3` 与上游且仅回溯 `M1.on-response` |
| `E2E-MW-002` | **流式零拷贝与 SSE 改写防泄漏**：透传中间件转发 1,000 个 SSE chunk 期间 Wasm 线性内存零增长；改写中间件经 `body-new-pipe` + `zenpie:abi#return` 脱敏流式内容，提前返回响应头且中途取消后 `BodyHandle` 计数归零 |
| `E2E-MW-003` | **`fail_open` vs `fail_closed` 与越权隔离**：注入超时/Wasm Trap 中间件，验证 `fail_open` 旁路放行而 `fail_closed` 返回 `503 (middleware_failed)` 不泄露未脱敏载荷；验证中间件伪造联邦防环头或越界模型名被宿主强制拦截 |
| `E2E-OBS-001` | **异步只读零阻塞与脱敏守门**：挂载慢观察者（单事件阻塞 500ms）+ 正常观察者，并发发起推理请求验证主请求延迟不受慢观察者拖累、满队列丢弃计数精确递增且不阻塞热路径；断言观察者收到的全部事件均已彻底打码，零明文 API Key / Admin Key 泄露 |
| `E2E-OBS-002` | **熔断隔离与优雅停机 `flush()`**：故障观察者连续 Trap 触发熔断隔离不影响正常观察者与推理服务；插件热重载或 `zenpied stop` 时排空队列并触发 `observer.flush()`，验证账本数据零丢失 |
