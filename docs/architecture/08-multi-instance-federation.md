# zenpie 多实例对等联邦与集成管理规范

> 状态：v1（2026-12-08，M3 阶段一、阶段二已落地；§11 已定案）。
> 配套文档：总体架构见 [01-architecture.md](01-architecture.md)，桌面端布局见 [02-layout.md](02-layout.md)，插件 ABI 与加载器见 [03-plugin-abi.md](03-plugin-abi.md)，CI/CD 发版与 OTA 见 [04-cicd-ota.md](04-cicd-ota.md)，插件索引自发现与更新决策见 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)，端到端测试规范见 [06-e2e-testing.md](06-e2e-testing.md)，WebSearch 规范见 [07-websearch.md](07-websearch.md)，MCP Hub 规范见 [09-mcp-hub.md](09-mcp-hub.md)，Skills Hub 规范见 [10-skills-hub.md](10-skills-hub.md)，本地优先持久化与多层缓存规范见 [11-persistence-and-caching.md](11-persistence-and-caching.md)。
> 适用范围：定义 ZenPie 跨多台机器的**对等无中心多节点联邦（“无序”互联、默认单跳非传递汇聚）**与**本地桌面端零黑盒透明直管**规范，作为 M3 多实例能力的设计真源。

---

## 1. 典型场景、反模式剖析与核心定位

### 1.1 高频真实场景：多机对等节点与混合网络办公

开发者往往在多台机器上各自运行着 ZenPie 节点（`zenpied`），且每台机器所处的网络域不同：

- **远端云节点（如 `cloud-hk`）**：托管外部商用模型供应商（Anthropic、OpenAI、Gemini、DeepSeek 等及其 `KeyPool`）与公网 MCP 工具（含 `web_search` / `fetch`），公司在用、家里也在用。
- **公司本地/内网节点（如 `corp-pc` / `corp-lan`）**：托管公司内网独有的模型（Ollama / 内网 vLLM / 企业私有模型网关）与内网 MCP（内网 GitLab / Jira / 文档），**仅在公司网络可达**，远端节点无法反连，且通常存在内网代码不可外泄的边界要求。
- **家里机器 / 其他节点（如 `home-mac` / `home-gpu`）**：托管个人本地大模型与本机开发工具。
- **“随便连一个就行，大家都一样”的对等诉求**：
  - 不分“主节点 / 从节点 / 固定父子层级”，每台机器上的 `zenpied` 角色完全相同，彼此可以按可达性**无序、任意互联**（包括 `A ↔ B` 双向互联）。
  - 无论你在公司还是在家里，本机编程 Agent（`claude`、`codex`、`opencode`、`pi`、`dsh`、`zed`）只需对接你身边的**任意一个节点入口**（通常即本机 `127.0.0.1:3625`），就能同时使用该节点自身能力以及它关联的所有可达对等节点的能力；带着笔记本在公司与家之间移动时，**无需反复改写 6 个 Agent 的原生配置**。

### 1.2 为什么拒绝“把远端实例当成普通 Provider 串联”

将远端 ZenPie 实例塞成一个普通 OpenAI/Anthropic `provider` 接入本地（传统实例串联做法），或者只提供一个“顶栏单实例切换器”，都无法完整解决上述痛点：

| 维度 | 远端当普通 Provider（反模式） | 仅顶栏单实例切换（不完整） | ZenPie 对等扁平联邦（采用） |
| --- | --- | --- | --- |
| **本地 GUI 可见性** | **彻底黑盒**：本地只见一个 URL + 一把 Key，看不到远端真实供应商、每把 Key 的健康/429 冷却/401 状态、插件、MCP 与日志 | 可切到远端看细节，但多节点互为孤岛，缺少全局聚合视角 | **零黑盒**：桌面端平等直连所有可达节点管理面，既看全局聚合视图，又能一键下钻任意节点完整管理其内部全部细节 |
| **节点角色与拓扑** | 强行区分上下游串联，顺序僵化、极易成环 | 各自孤立，无法同时混用 | **完全对等、无序互联**：所有节点角色一致，可任意配对（支持 `A ↔ B` 双向关联），随便连哪一个入口体验都一致 |
| **本地 + 远端并发使用** | 模型归属与报错黑盒，难以区分来源 | **不支持**：Agent 同一时刻只能指一个实例，换网络要改配置 | **单跳扁平汇聚**：接入任意节点即可并发使用其自有能力 + 全部可达 Peer 自有能力，移动办公零改 Agent 配置 |
| **MCP 与按 Agent 权限** | 普通 Provider 只懂 LLM HTTP，无法联邦 `/mcp` 与按 Agent 隔离 | 仅单节点内有效，无法混排内网 MCP 与远端搜索工具 | 将各 Peer 的 `/mcp`（含 `web_search`/`fetch`）纳入同一三维矩阵，按 Agent 权限单调收窄 |
| **安全域与防外泄** | 混在同一个供应商列表里，内网模型挂掉容易静默回退到外部模型 | 手工切换，易误连 | 节点级安全域标签（`local`/`intranet`/`external`），**默认禁止跨安全域静默回退** |

### 1.3 架构原则与非目标（对齐 [PRODUCT.md](../../PRODUCT.md)）

ZenPie 多实例采用 **“节点完全对等 + 数据面默认单跳非传递汇聚 + 控制面桌面端直连零黑盒”**，严守以下边界：

- **无主从、无多跳串联**：所有 `zenpied` 完全平等，不引入主控中心、不做多跳递归转发（`A → B → C`）；**每个节点只向 Peer 暴露自己原生托管的能力，绝不二次转售其他 Peer 的能力**。既彻底根除多跳延迟叠加与重试风暴，又让任意无序互联（含 `A ↔ B`）**在结构上天然永不成环**。
- **不做云端 SaaS 与多租户平台**：无账号登录、无组织 RBAC、无分账计费与企业集中审计，仅服务个人跨设备与个人/小范围自托管节点。
- **不做分布式强一致集群**：无 Raft/etcd，不做自动双向配置同步或主从静默覆写；每个节点保持独立自治、单写者本地落盘。
- **不做静默局域网扫描与自动接入**：严守「默认不越界」，任何对等节点的添加与管理面接入都须经用户显式确认来源地址与凭据。
- **不打破 D5 宿主硬边界**：`skills` 与 `agent.*` 插件始终只运行在用户桌面端内嵌的 `zenpie-agent`，远端无头 `zenpied` 绝不触碰任何本机 Agent 配置文件。
- **单机零负担**：未关联任何其他节点时，后台零探活、数据面零额外跳数、桌面端保持单机极简形态。

---

## 2. 对等无序拓扑与双平面架构

### 2.1 对等网状互联（“随便连哪一个都一样”）

所有机器上运行的都是同一份纯净二进制 `zenpied`，角色完全对称——任意节点都可以同时拥有：

1. **本节点自有能力（Local Origin）**：装在本节点上的 `provider.*`（真实模型供应商/本地 Ollama/内网 vLLM）与本地上游 MCP（含 `web_search` / `fetch`）；
2. **关联的对等节点清单（Peers）**：指向其他任意可达的 `zenpied` 节点（无主从顺序要求，可星状、可网状、可双向 `A ↔ B`）。

```text
                       ┌────────────────────────────────────────────────────────┐
                       │   ZenPie Desktop（本机控制面工作台 + zenpie-agent）      │
                       │   • 控制面：按用户授权直连各个对等节点 /api/v1/* + SSE    │
                       │     （零黑盒查看/编辑每个节点的 Provider/KeyPool/MCP/插件）│
                       │   • 本机加载器：skills-hub + 6 家 agent.* ──▶ 安全落盘   │
                       └───────────┬──────────────────────────┬─────────────────┘
                                   │ 管理面直连 (HTTPS/本地)    │ 管理面直连 (HTTPS)
                                   ▼                          ▼
  本机 Agent ──▶ ┌──────────────────────────────┐  单跳非传递  ┌──────────────────────────────┐
  (任意一入口)    │ 节点 A：公司电脑 (corp-pc)    │ ◀════════▶ │ 节点 B：远端云主机 (cloud-hk) │
                 │ 自有：本地工具 / 局域网模型    │  双向合法   │ 自有：Anthropic/OpenAI Pool  │
                 │ Peer：[cloud-hk, corp-gpu]   │  天然无环   │       WebSearch + 公网 MCP    │
                 └──────────────┬───────────────┘            └──────────────┬───────────────┘
                                │ 单跳非传递（仅公司网可达）                  │ 单跳非传递（家里可达）
                                ▼                                           ▼
                 ┌──────────────────────────────┐            ┌──────────────────────────────┐
                 │ 节点 C：公司 GPU 机 (corp-gpu)│            │ 节点 D：家里电脑 (home-mac)   │
                 │ 安全域：intranet              │            │ 自有：本机 Ollama + 本地 MCP  │
                 │ 自有：内网 70B 大模型 + 内网MCP│            │ Peer：[cloud-hk]             │
                 └──────────────────────────────┘            └──────────────────────────────┘
```

**典型漫游体验（全对称，零特例）**：

- **在公司**：本机编程 Agent 对接公司电脑节点 A（`127.0.0.1:3625`）→ 同时用到 `corp-pc` 自有能力 + `corp-gpu` 内网大模型 + `cloud-hk` 外部商用模型与搜索；
- **回到家（带同一台笔记本，或用家里电脑节点 D）**：`corp-gpu` 自动进入 `Unreachable`（离线静默隔离，不阻塞）；本机与 `cloud-hk` 继续 100% 正常工作，**6 个编程 Agent 配置文件一行不改**；
- **仅连远端云节点 B**：若轻设备本地不跑模型，直接接入 `cloud-hk` 同样成立；如果 `cloud-hk` 经私有组网（如 Tailscale/WireGuard）反向关联了 `home-mac`，在外出设备上连 `cloud-hk` 也能一跳用到家里 GPU 模型——**每个节点完全一样，随便连接一个即可**。

### 2.2 Core 与 Plugin 职责边界（对齐 D1 / D2 / D5）

- **微内核底座（`zenpied` / `zenpie-core` / `zenpie-api` / `zenpie-client` / `desktop`）**：提供不可变节点身份 `instance_id`、Peer 注册表与 `enc:v1:` 推理凭据加密、每 Peer 独立代理与企业 CA 的纯 Rust `reqwest` 客户端、可达性健康状态机、单跳非传递目录镜像与流式转发（`BodyHandle` 零拷贝）、纵深防环校验，以及桌面端多节点零黑盒工作台。
- **独占 `router` 插件（如 `router-core`）**：负责逻辑模型别名、将请求路由到本节点 `provider` 或某个已关联 `peer`、以及显式跨节点回退策略。
- **独占 `mcp` 插件（如 `mcp-hub`）**：将本节点 MCP、反射的 WebSearch 工具（[07-websearch.md](07-websearch.md)）与各已关联 Peer 导出的自有 MCP 工具纳入同一套三维分配矩阵（加载什么 · 给哪个 Agent · `static`/`dynamic`）。
- **多例 `provider.*` 插件**：保持纯粹，仅对接真实模型供应商，不再套壳伪装另一个 ZenPie 节点。

---

## 3. 单跳非传递协议、节点身份与纵深防环

### 3.1 为什么“单跳非传递”是无序互联的关键

在多台机器彼此平等、允许 `A ↔ B` 双向互联的拓扑下，如果允许节点递归转发别人转给它的能力，就会引发三类严重问题：环路死循环、多跳重试雪崩、以及用户根本分不清一次请求绕了多少圈。

ZenPie 用一条极简硬规则根治这三类问题——**非传递单跳原则（Non-Transitive 1-Hop Rule）**：

1. **目录只导出自有能力（`origin = local`）**：每个节点在 `GET /v1/federation/catalog` 中，**只声明本节点自己直接托管的模型供应商与 MCP 工具**，绝不把自己从其他 Peer 拉来的远端模型再二次转卖给下一个 Peer。
2. **单跳止步（`X-Zenpie-Hops-Remaining = 0`）**：节点 A 将请求转发给对等节点 B 时，固定携带 `X-Zenpie-Hops-Remaining: 0`；节点 B 收到后**只允许在本节点自有的 `provider` / `mcp` 上执行**，若命中的路由目标是另一个 Peer，直接拒绝并返回 `508 Loop Detected`（错误码 `federation_hop_limit`），绝不再往外二次转发。
3. **双向互联天然无环**：`A ↔ B` 互连时，A 只取 B 的自有能力、B 只取 A 的自有能力；两者平等对称，保存配置时**无需拒绝双向关联**，运行期也绝不可能死循环。

### 3.2 不可变节点身份（`instance_id`）与纵深防御头

即便单跳规则已在协议层阻断二次转发，为了防范用户误把本机地址、反向代理别名或 NAT 回环地址填成自己的 Peer，仍保留基于不可变身份的纵深防环校验：

- **稳定 `instance_id`**：每个 `zenpied` 数据目录首次初始化生成全局唯一、不可变的 `instance_id`（如 `inst_<ulid>`），持久化在 `<data-dir>/instance.json`，经 `GET /api/v1/status` 与 `GET /v1/federation/catalog` 公开。添加 Peer 时自动握手比对：若对端 `instance_id` 等于本机自身，立即拦截并报 `federation_self_peer`。
- **标准联邦 HTTP 头**：

| HTTP Header | 方向 | 语义与约束 |
| --- | --- | --- |
| `X-Zenpie-Via` | 请求 | 发起转发节点的 `instance_id`。入口节点收到后校验若包含自身 `instance_id`，立即返回 `508`（`federation_loop_detected`），彻底防反代/回环误配 |
| `X-Zenpie-Hops-Remaining` | 请求 | 默认固定为 `0`（单跳止步），对端收到后禁止再次跨 Peer 转发 |
| `X-Zenpie-Request-Id` | 请求 / 响应 | 跨节点共享追踪 ID（若客户端未传由入口节点生成），本机与对端日志、账本共用同一 ID，桌面端一键串联两端完整记录 |
| `X-Zenpie-Deadline-Ms` | 请求 | 入口剩余超时预算（毫秒），与对端 `REQUEST_BUDGET` 取较小值，防止超时堆积 |
| `X-Zenpie-Agent` | 请求 | 逻辑 Agent 标识提示（如 `claude`），对端只用来在其推理 API Key 权限内进一步收窄，绝不放大权限 |
| `X-Zenpie-Exhausted` | 响应 | 上游节点内部 `KeyPool` 与同源回退均已耗尽时置 `true`，入口节点收到后不对同一 Peer 盲目重试，杜绝重试风暴 |

### 3.3 零拷贝流式直通与取消传播

- 跨节点模型推理转发基于纯 Rust `reqwest` 与 `BodyHandle` 零拷贝直通：SSE 流式块直接透传给本机 Agent，不进 Wasm 线性内存、不做全量缓冲。
- 本机 Agent 取消生成或断连时，本机 `zenpied` 立即中止发往目标 Peer 的 HTTP 流，及时释放远端上游连接与 Token 消耗。

---

## 4. 跨节点模型命名空间、路由编排与安全域防外泄

### 4.1 规范化来源坐标与逻辑别名

每个节点自有的模型/路由在联邦内具有全局唯一坐标：

```text
<node_alias>/<model_or_route_id>
```

例如：`local/ollama-qwen2.5-coder`、`corp-gpu/deepseek-r1-70b`、`cloud-hk/claude-sonnet-4-5`。

对外 `/v1/models` 与路由支持两层清晰机制：

1. **带节点前缀直出（默认零冲突）**：挂载任意对等节点后，其自有模型可直接以 `<node_alias>/<model>` 形式暴露，一眼看清走哪台机器。
2. **逻辑别名映射（由 `router` 编排）**：在当前入口节点的 `router` 中，可将无前缀逻辑名绑定到指定节点模型（例如 `claude-sonnet-4-5 → cloud-hk/claude-sonnet-4-5`、`corp-coder → corp-gpu/deepseek-r1-70b`），无缝适配写死模型名的既有 Agent。
3. **同名冲突确定性守门**：若多个节点导出相同的无前缀模型名且未在 `router` 中显式指定归属或顺序，**严禁按上线先后随机覆盖**；强制保留节点前缀或在桌面端以琥珀色标出冲突待用户消解。

### 4.2 `router` 候选模型扩展（向后兼容）

独占 `router` 插件的 `select-candidates` 返回候选扩展支持 `target = "provider"`（缺省，兼容既有 M1/M2 插件）与 `target = "peer"` 两类目标：

```json
[
  {
    "target": "provider",
    "plugin": "provider-std",
    "provider": "local-ollama",
    "model": "qwen2.5-coder:32b",
    "pool": "local-ollama"
  },
  {
    "target": "peer",
    "peer_id": "cloud-hk",
    "model": "claude-sonnet-4-5",
    "allow_cross_zone_fallback": false
  }
]
```

`zenpied` 统一执行本机插件调用或单跳 Peer 流式转发，并将状态码、耗时与 `X-Zenpie-Exhausted` 回报给 `router.on-outcome`。

### 4.3 安全域（Network Zone）、环境标签与内网防外泄红线

公司内网模型往往处理私有代码与内部资料，绝不能与本机或远端公网模型混成一团，更不能因为下班回家或内网节点重启而静默把请求发往公网远端节点。每个节点同时具备**系统安全域（`zone`）**与可选的**用户环境标签（`env`，如 `公司`、`家里`、`云端`）**：

| 安全域标识（`zone`） | 语义 | 默认推断规则（用户可覆盖） | 典型环境标签（`env`） |
| --- | --- | --- | --- |
| `local` | 当前这台电脑本机回环 | `127.0.0.1` / `::1` / `localhost` | `本机` |
| `intranet` | 公司内网 / 家庭局域网 / 私有组网 | RFC 1918 私网段、`fc00::/7`、`100.64.0.0/10`、`.local`/`.internal` | `公司` / `家里` |
| `external` | 公网自托管远端节点 | 其余公网域名或公网 IP | `远端云` |

**防外泄硬规则**：

1. **默认禁止跨安全域静默回退（`allow_cross_zone_fallback = false`）**：凡绑定 `local` / `intranet` 的模型在目标节点不可达或失败时，宿主层强制拦截，**绝不自动回退至 `external` 节点**，直接返回 `503 Service Unavailable`（错误码 `peer_unreachable`，清晰提示“节点 `corp-gpu`（公司 · 内网）当前不可达，且未开启跨安全域回退”）。
2. **显式确认后才允许跨区容灾**：仅当用户在路由组中手动勾选“允许离线时回退到外部节点”并确认提示（如非敏感通用对话路由 `fast-chat: [home-gpu/qwen, cloud-hk/deepseek]`），宿主才放行跨区回退，并在日志与请求追踪（`RequestTrace.cross_zone_fallback`）中明确标注该次触发了跨安全域回退。`router-core` 的开关可写在路由组上（对组内全部 Peer 候选生效）或单个候选上（候选优先）。

### 4.4 本机、公司内网与远端公网的四重清晰区分

为彻底避免日常混合办公中的“分不清模型在哪跑、手滑把公司代码发去远端、改错远端配置”三类事故，ZenPie 从四个层面把三类节点划清边界：

1. **界面分区分组，不混为一谈**：顶栏下拉、总览、模型与路由、MCP 等所有聚合视图中，强制按 **`本机`** / **`内网（按环境标签如公司/家里分组）`** / **`远端（公网）`** 分组呈现；每条模型与 MCP 工具均附带素净来源说明（如 `公司 · corp-gpu` vs `远端 · cloud-hk` vs `本机 · local`），绝不把不同安全域的能力揉进同一张无来源扁平列表。
2. **命名防撞与零静默漂移**：未配置逻辑别名时默认携带节点前缀（`corp-gpu/qwen-coder` 与 `cloud-hk/qwen-coder` 泾渭分明）；配合上节 `allow_cross_zone_fallback = false`，内网节点离线时绝不悄悄切去公网远端。
3. **安全域 Profile 按项目锁安全域**：网关维护可复用的**安全域 Profile**（`gateway.json` 的 `zone_profiles`，管理面 `/api/v1/zone-profiles`），每个 Profile 是一组 **`allowed_zones` / `allowed_envs`** 收窄规则——例如「公司仓库」只允许 `local` + `intranet (公司)`，「个人项目」放开 `local` + `external (远端云)`。API Key 通过 `profile` 字段绑定 Profile，生效范围为 **Key 自身白名单 ∩ Profile**；改一个 Profile，绑定它的全部 Key（如公司仓库里各个 Agent 的 Key）立即同时收窄。Profile 仍被绑定时禁止删除；Key 指向的 Profile 不存在时一律拒绝（fail-closed）。按项目目录自动选择 Profile 随 [01-architecture.md §5](01-architecture.md) 四维 Project Profile 编排落地，届时直接复用这里的安全域 Profile。
4. **控制面操作作用域防误改**：当桌面端焦点切入某个远端或公司共享节点时，顶栏常驻单行素净作用域提示（标明节点名、安全域与环境标签），且所有高危原生确认弹窗（插件审批、热更新、删 Key、槽位切换）必须强制打印目标节点名、安全域、`instance_id` 与 URL。

### 4.5 可达性感知与网络切换无缝适应

每个 Peer 在本地维护轻量健康状态机：

- `Online`：探活或业务调用正常；
- `Degraded`：间歇超时或上游 `5xx`/`429`，界面标黄提示；
- `Unreachable`：连接拒绝/DNS 失败/不可达（例如笔记本从公司带回家），按指数退避（`5s → 15s → 30s → 60s`）低频后台探活；系统网络变更或用户手动点「重新探测」时立即触发单次探活。

当 `corp-gpu` 处于 `Unreachable` 时：

- 发往钉死在 `corp-gpu` 的请求 **`0 ms` 快速失败**，不白等 TCP 超时；
- 发往显式开启跨节点回退的路由 **`0 ms` 跳过不可达节点**；
- 发往 `cloud-hk` 与本机模型的请求完全不受影响；
- 回到公司网络后自动恢复 `Online` 并按 `revision` 刷新目录，全程无需重启桌面端或任何编程 Agent。

---

## 5. 跨节点 MCP（含 WebSearch）与本机 Agent 协同

### 5.1 单跳联邦 MCP 聚合与三维矩阵

公司内网节点上的内网 MCP（Jira / GitLab / 内网知识库）、远端云节点上的公网 MCP（含反射为 MCP 工具的 `web_search` / `fetch`、GitHub MCP、Context7）以及本机 stdio/HTTP MCP，可通过当前入口节点（通常为本机 `zenpied`）的唯一 `/mcp`（及 `zenpied mcp` stdio 桥接）统一呈现：

1. **只读自有工具镜像**：入口节点经各在线 Peer 的 `GET /v1/federation/catalog` 拉取对方**自有**且当前推理 API Key 可见的 MCP 工具清单，交由本机独占 `mcp-hub` 统一纳入三维矩阵（**加载什么 · 给哪个 Agent · `static` / `dynamic`**）。
   - **宿主只下发与转发**：宿主在 `discover-catalog` 的 `ctx.peers` 中下发已启用、在线、且调用方安全域允许的对等节点工具（`[{id, name, zone, env, tools}]`）；插件按矩阵过滤、命名后回传带 `peer: {id, tool}` 的条目；宿主只接受下发表里存在的 `(peer_id, tool)`，再单跳转发 `tools/call`。`/v1/federation/catalog` 调用插件时不下发任何 Peer，保证非传递。
   - **矩阵粒度与默认值**：每个对等节点在矩阵中占一行（分配 id `peer:<peer_id>`，与上游 MCP Server 同粒度）；**没有分配记录的节点默认不可见**，新增对等节点不会自动扩大任何 Agent 的可见范围（§7.3）。
2. **命名空间防碰撞**：默认保留原生工具名；与内置 `web_search` / `fetch`、本机上游前缀 `<server>__` 或另一可见节点的同名工具冲突时，改为 `<node_alias>__<tool>`，禁止静默覆盖。
3. **动态渐进按需触发**：设为 `dynamic` 的远端工具在 `tools/list` 中仅体现为轻量检索入口（`zenpie_find_tools` / `zenpie_call_tool`），只有 Agent 真正检索并调用时才单跳转发 `/mcp` `tools/call`。
4. **单节点故障隔离**：任一 Peer 离线时仅隔离该节点贡献的工具，绝不阻塞本机或其他在线 Peer 的 `tools/list` 与调用。

### 5.2 本机 `Skills` 与首批 6 家 `agent.*` 接入体验

- **坚守 D5 本地唯一落盘点**：`skills-hub` 与 `agent-{opencode,claude,codex,pi,dsh,zed}` 始终只运行在用户桌面端的 `zenpie-agent` 内，继续走「只读探测 → `SyncPlan` → 原生 Diff 审批 → `zenpie-edit` 原子写盘 → 快照回滚」。
- **一次配置，全场景漫游**：在「Agent 接入」抽屉中，默认推荐将 6 家 Agent 绑定到本机统一入口 `http://127.0.0.1:3625`（家里轻设备无本地网关时，也可直接下拉选择绑定某个远端 HTTPS 节点）。只要绑定本机节点，日后增删其他机器的对等节点、切换公司/家庭网络，**本机 Agent 配置文件零修改**。

---

## 6. 桌面端 GUI 零黑盒设计（对齐 [02-layout.md §2.1 / §4.5](02-layout.md)）

为彻底根除“把远端当 Provider 串联，本地 GUI 看不到远端细节”的痛点，桌面端在不新增左侧主导航项（严格遵守 [02-layout.md §2.3](02-layout.md) 防膨胀纪律）且 100% 复用 4 套标准页面模板与 3 个原生高阶组件的前提下，将顶栏升级为**「全局联邦视图 + 任意对等节点透明直管」双态作用域工作台**（完整页面线框图与组件映射见 [02-layout.md §4.5 / §5](02-layout.md)）。

### 6.1 顶栏双态作用域切换器与对等节点一键发现

仅存在本机单节点时，顶栏保持单机极简样式；存在 `>= 2` 个节点时，顶栏左侧切换器展示如下：

```text
┌──────────────────────────────────────────────────────────────────────────────────────────┐
│ [macOS 76px] [ 全部节点（联邦）· 3 在线 / 1 离线 ▾ ]  [ ⌘K 搜索节点、模型、工具… ] [状态] │
└──────────────┬───────────────────────────────────────────┬───────────────────────────────┘
               │ 下拉展开（按 本机 / 内网 / 远端 清晰分组，点任一项透明管理内部细节）│
               │ ▌ 全部节点（联邦视图）       全局汇聚      │
               │ ── 本机 ───────────────────────────────── │
               │ ● 本机节点 (local)           <1ms · 本机   │
               │ ── 内网 ───────────────────────────────── │
               │ ○ 公司 GPU (corp-gpu)        离线 · 公司   │
               │ ● 家里 Mac (home-mac)        19ms · 家里   │
               │ ── 远端 ───────────────────────────────── │
               │ ● 香港云节点 (cloud-hk)      42ms · 远端云 │
               │ ───────────────────────────────────────── │
               │ + 添加节点 / 管理对等连接…                  │
               └───────────────────────────────────────────┘
```

- **关联节点友好提示（遵守「默认不越界」）**：当你先接入某个节点（例如公司电脑或远端 `cloud-hk`），如果该节点本身已关联其他 Peer，桌面端在「设置 → 节点与联邦」及顶栏下拉中素净提示“发现其关联了 `corp-gpu` / `home-mac`，是否添加到本机桌面端控制面以便查看其内部细节？”——**绝不自动直连或探测**，仅在用户确认并填入对应节点的管理 Key 后，将该节点纳入平等直管列表。

### 6.2 全局联邦视图 vs 单节点透明下钻映射

| 页面（沿用既有 4 套模板） | 作用域：`全部节点（联邦视图）` | 作用域：选中任意单个节点（如 `cloud-hk` / `corp-gpu`） |
| --- | --- | --- |
| **总览**（`Dashboard`） | 顶部展示全节点在线数、延迟与聚合告警；中段展示平等的「节点状态与关联清单」，每行提供 `查看/管理详情` 与 `连接设置` | 展示该节点自身的 `/healthz`、运行时长、安全模式、已激活插件、各 `KeyPool` 冷却告警与今日请求量 |
| **模型与路由**（`MasterDetail`） | 左栏按所属节点分组列出全部可用供应商与模型，每行直接内联展示真实健康摘要（如 `cloud-hk · Anthropic · 3/4 Key 健康`、`corp-gpu · vLLM · 离线`）；右侧编排本机入口逻辑别名、回退顺序与防外泄开关，并提供一键 `打开该节点管理明细` | **零黑盒完整呈现该节点内部全部细节**：所有已装 `provider.*`、复用原生 `ui::KeyPoolEditor` 查看每把 Key 掩码/权重/优先级/`● 正常`/`◐ 冷却 38s`/`✕ 401 失效`，直接原地增删 Key、改策略、测活与调整该节点 `router` |
| **Agent 接入**（`GridCards`） | 管理本机 6 家 Agent 的四维同步，入口可选「本机节点（汇聚全部可达 Peer）」或直连指定节点，走 `Plan-Only` Diff 与回滚 | 若选中远端无头节点，素净提示“本机 Agent 配置落盘请在联邦视图或本机节点操作”，一键返回（坚守 D5 边界） |
| **能力中心 · MCP**（`MasterDetail`） | 聚合本机与全部在线 Peer 的自有 MCP 工具（含远端 `web_search` / `fetch`），在同一三维矩阵里勾选目标 Agent 与 `static`/`dynamic` | **完整管理该节点 `mcp-hub` 细节**：该节点的上游 MCP Server、WebSearch 搜索源顺序与搜索 `KeyPoolEditor` |
| **能力中心 · Skills**（`MasterDetail`） | 管理本机 `zenpie-agent` 的 `skills-hub` | 远端无头节点不运行 `skills` 槽位，导航栏自动隐藏该项 |
| **插件中心**（`GridCards`） | 汇总各节点待确认插件与可更新计数，点击即跳至对应节点处理 | 完整管理该节点的独占槽位、`registry.json` 自发现、权限 Diff 原生确认弹窗、热更新与回滚（远端无头节点按 `HostPolicy` 自动标注禁用 `rust-dylib`） |
| **用量与日志**（`Dashboard`） | 按 `X-Zenpie-Request-Id` 关联展示请求起止节点与真实执行详情及每跳状态与延迟（如 `claude → cloud-hk/claude-sonnet 200·42ms ⟶ [香港云] provider-std/anthropic:claude-sonnet 200·38ms`）；数据来自各节点 `GET /api/v1/requests`（内存环形缓冲最近 500 条，不落盘、不含凭据），对端节点需纳入桌面端直管才会展开其内部各跳 | 展示该节点自身的原始请求账本、Key 冷却事件与日志 |
| **设置**（`FormSettings`） | 含「节点与联邦」分组：增删对等节点、配置安全域、每节点独立代理与企业 CA、双向关联与一键测活 | 管理该节点自身的管理 Key 轮换、推理 API Key 签发/吊销、节点代理与安全模式解除 |

### 6.3 防误操作边界与只读推理节点降级

- **远端作用域明确标识**：选中非本机节点时，顶栏右侧显示单行素净上下文提示（`正在管理节点：cloud-hk (https://zp.example.com)` + `返回联邦视图`）。
- **原生高危弹窗绑定目标节点**：执行插件权限确认、热更新、独占槽位切换、删 Key、解除安全模式时，原生系统弹窗顶部强制显示**目标节点名 + `instance_id` + 管理面 URL**，避免误操作。
- **只读推理节点（Inference-Only Peer）优雅降级**：若某台机器上的节点只提供了推理 API Key 而未给管理 Key（例如仅获授权调用），它依然平等参与数据面单跳汇聚与只读模型/工具目录展示；点进该节点时只读展示在线态与可用能力清单，素净提示“未配置管理 Key，仅提供只读推理接入”。

---

## 7. 双凭据隔离、传输安全与权限收窄

### 7.1 双凭据物理隔离（最小权限原则）

沿用 [01-architecture.md §6](01-architecture.md) 双端口隔离，数据面与控制面凭据彻底拆离：

| 凭据类型 | 作用范围 | 存放位置 | 泄露影响边界 |
| --- | --- | --- | --- |
| **Peer 推理 API Key** | 仅允许调用对端 `/v1/*`、`/mcp` 与只读 `/v1/federation/catalog`（可绑定对端模型与 Agent 白名单） | 加密存于本节点 `gateway.json`（`enc:v1:` 纯 Rust `aes-gcm` + `hkdf`） | 无法调用对端 `/api/v1/*`，无法读写对端配置、插件或任何上游供应商 Key |
| **节点管理 Key（`X-Zenpie-Admin-Key`）** | 桌面端直连管理对端 `/api/v1/*` 与 `/api/v1/events` SSE | **仅存于用户桌面端**：优先系统安全存储（macOS Keychain / Windows Credential Manager / Linux 经纯 Rust `zbus` 访问 Secret Service），不可用时降级写入 `desktop-nodes.json`（`0600`，按条标记 `admin_key_storage = "file"`），见 [ADR-0005](../adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md)；`zenpied` **绝不保存其他节点的管理 Key** | 即使某个 `zenpied` 节点被攻破，攻击者也拿不到其他节点的管理权 |

### 7.2 纯 Rust TLS、每节点独立代理与企业自签 CA

全链路复用纯 Rust 网络栈（`reqwest` 关闭默认特性 + `rustls-graviola` + `rustls-native-certs` + `webpki-roots`，坚守零 C 红线 [ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)）：

- **非回环默认强制 HTTPS**：除 `127.0.0.1` / `::1` 外默认强制 HTTPS；仅允许对 `intranet` 私网节点显式开启 `allow_insecure_http = true`（GUI 显示琥珀色安全提示），`external` 公网地址拒绝明文 HTTP。
- **每节点独立代理与根证书**：每个 Peer 可独立配置：
  - `proxy`：`inherit`（跟随全局）/ `direct`（强制直连不走代理）/ 显式代理 URL（`http://`、`https://`、`socks5h://`）——直接满足“连 `cloud-hk` 走代理，连 `corp-gpu` 强制直连”的日常需求；
  - `extra_roots`：追加企业内部自签根证书 PEM；
  - `cert_sha256_pin`（可选）：固定远端服务端证书 SHA-256 指纹。

### 7.3 按 Agent 权限单调收窄

遵守 [PRODUCT.md](../../PRODUCT.md)「底层强隔离」：

$$\text{EffectiveScope}(\text{Agent}) = \text{LocalScope}(\text{Agent}) \cap \text{PeerKeyScope}$$

对等节点上新增模型、供应商或 MCP 工具，绝不会自动扩大本机已受限 Agent 的可见范围；未授权 Agent 调用不可见模型或工具时，始终返回与“不存在”一致的错误，不泄露资源存在性。

---

## 8. 协议契约、配置 Schema 与工作区模块归属

### 8.1 推理面只读联邦目录（`GET /v1/federation/catalog`）

挂在推理面（默认 `3625`），经推理 API Key 鉴权并按 Key 作用域过滤，**仅导出本节点自有能力**，不泄露上游密钥、管理面信息或内网主机细节：

```json
{
  "protocol_version": 1,
  "instance_id": "inst_01JFK7Q8A9Z3M2N4P5R6S7T8V9",
  "name": "cloud-hk",
  "zone": "external",
  "revision": 42,
  "capabilities": ["inference", "mcp", "catalog"],
  "models": [
    {
      "id": "claude-sonnet-4-5",
      "protocols": ["anthropic", "openai"],
      "health": "healthy",
      "upstream_summary": "provider-std · 3/4 Key 正常"
    }
  ],
  "mcp_tools": [
    {
      "id": "web_search",
      "name": "web_search",
      "description": "Search the web and return ranked results.",
      "suggested_load_mode": "dynamic"
    }
  ]
}
```

### 8.2 管理面 Peer API 与 SSE 事件

在 `zenpie-api` 中延续宽容反序列化约定，于管理面（`3626`）新增：

| 端点 / 事件 | 作用 |
| --- | --- |
| `GET /api/v1/peers` | 列出本节点关联的全部对等节点、实时状态（`online` / `degraded` / `unreachable`）、延迟、安全域、已镜像自有模型/MCP 数量与修订号（附可选 `admin_url` 提示供桌面端经用户确认后直连） |
| `POST /api/v1/peers` | 添加对等节点（握手核验非自身 `instance_id`，推理 Key 以 `enc:v1:` 加密保存；允许双向互联） |
| `PUT /api/v1/peers/{id}` / `DELETE /api/v1/peers/{id}` | 修改节点参数/启停开关，或彻底解绑清理 |
| `POST /api/v1/peers/{id}/probe` | 立即触发单次探活并刷新对方自有能力目录 |
| `GET/POST /api/v1/zone-profiles`、`PUT/DELETE /api/v1/zone-profiles/{id}` | 安全域 Profile 增删改查（§4.4；仍被 API Key 绑定时拒绝删除） |
| `GET /api/v1/requests?request_id=&limit=` | 本节点请求追踪记录（最新在前，§6.2）：调用方、模型/工具、`via`、每跳状态与延迟、是否触发跨安全域回退 |
| SSE `peer.state_changed` / `peer.catalog_changed` | Peer 在线态或目录变更时增量推送桌面端刷新 |

### 8.3 `gateway.json` 对等节点配置片段

```json
{
  "instance_id": "inst_01JFK7P0000000000000000001",
  "zone": "intranet",
  "peers": [
    {
      "id": "corp-gpu",
      "name": "公司 GPU 节点",
      "zone": "intranet",
      "env": "公司",
      "inference_url": "https://gpu.corp.internal:3625",
      "admin_url": "https://gpu.corp.internal:3626",
      "api_key": "enc:v1:...",
      "proxy": "direct",
      "extra_roots": ["/etc/ssl/corp-root-ca.pem"],
      "allow_insecure_http": false,
      "enabled": true
    },
    {
      "id": "cloud-hk",
      "name": "香港云节点",
      "zone": "external",
      "env": "远端云",
      "inference_url": "https://zp.example.com",
      "admin_url": "https://admin.zp.example.com",
      "api_key": "enc:v1:...",
      "proxy": "http://127.0.0.1:7897",
      "enabled": true
    }
  ]
}
```

> 注：其他节点的管理 Key（`X-Zenpie-Admin-Key`）**绝不写入 `gateway.json`**，仅由桌面端按节点 ID 保存在操作系统安全存储（Keychain / Credential Manager / Secret Service）中，不可用时降级到桌面端 `0600` 文件（ADR-0005）。

### 8.4 工作区 Crate 分层归属（对齐 `tests/deps` 红线）

| Crate / 仓库 | 职责增量 | 架构红线约束 |
| --- | --- | --- |
| `zenpie-api` | `Status` 增加 `instance_id`、`zone`、`federation_protocol_version`；新增 Peer、联邦目录与联邦 HTTP 头常量 | 纯数据契约，零实现依赖，未知字段宽容 |
| `zenpie-core` | `GatewayConfig` 增加 `instance_id`、`zone` 与 `peers`；复用 `enc:v1:` 与纯 Rust `net::http_client` | 核心与宿主零 C 编译（ADR-0012） |
| `zenpied` | 实现 `GET /v1/federation/catalog`（仅导出自有能力）、Peer 健康状态机、`/v1/*` 与 `/mcp` 单跳非传递转发（含防自连/防反代环路/防重试风暴）及 `/api/v1/peers*` | 绝不引入图形依赖或 `zenpie-agent` |
| `zenpie-client` | 新增 `InstanceManager`：并行管理多个平等节点的 `AdminClient`、独立 SSE 重连与 `revision` 对账 | 仅依赖 `zenpie-api` 与纯 Rust `reqwest` + `rustls-graviola` |
| `desktop` | 升级顶栏双态作用域切换器（全部节点联邦视图 + 任意节点透明下钻）、关联节点确认导入、模型来源分组与「设置 → 节点与联邦」抽屉；系统安全存储存各节点 Admin Key（ADR-0005）；MCP 矩阵按节点一行管理 Peer 工具；「用量与日志」跨节点调用链 | UI 层仍不依赖 `zenpie-core` / `zenpied` / `zenpie-plugin` |
| `zenpie-plugins`（外仓 `router-core` ≥ 0.2.0 / `mcp-hub` ≥ 0.3.0） | `router-core` 支持编排 `target = "peer"` 候选、逻辑别名（`aliases`）与安全域防外泄开关（路由组或候选级 `allow_cross_zone_fallback`）；`mcp-hub` 经 `ctx.peers` 接入各 Peer 自有 MCP 目录并复用三维矩阵（`peer:<peer_id>`，默认不可见） | 与社区插件共用同一公开 ABI，零内核特权 |

---

## 9. E2E 验收锚点（细化 M3 `E2E-GATEWAY-006`）

端到端验收纳入 [06-e2e-testing.md](06-e2e-testing.md) 体系，严格遵循 Hermetic 无外网原则——在单机随机端口同时拉起 2–3 个完全平等的真实 `zenpied` 实例与本地 Fake LLM/MCP 服务：

| 锚点 | 所属层 | 验收重点 |
| --- | --- | --- |
| `E2E-FED-001` | Layer B (`daemon`) | **对等双向互联与单跳并发汇聚**：节点 A（模拟公司机）与节点 B（模拟远端云）互相配置为 Peer（`A ↔ B`）；无论 Agent 连接 A 还是 B，均可通过单一入口同时流式调用双方自有模型与 MCP，且目录只导出各自自有能力、零二次转发 |
| `E2E-FED-002` | Layer B (`daemon`) | **单跳非传递守门、纵深防环与防重试风暴**：在 `A → B → C` 中验证 A 不会借 B 二次转发到 C（强制返回 `508` / `federation_hop_limit`）；拒绝自身 `instance_id` 成自环及伪造回环请求（`federation_loop_detected`）；上游回报 `X-Zenpie-Exhausted: true` 后下游不重复重试同一 Peer |
| `E2E-FED-003` | Layer B (`daemon`) | **网络切换与安全域防数据外泄**：停止模拟公司内网节点 `corp-gpu` 后，钉死内网的模型立即 `0 ms` 返回 `peer_unreachable`，**严禁**静默回退至 `external` 远端节点；显式开启跨区回退的路由自动切换至健康 Peer；内网节点恢复后自动回到 `Online` |
| `E2E-FED-004` | Layer B (`daemon`) | **双凭据隔离与权限单调收窄**：节点仅持 Peer 推理 API Key，尝试访问对端 `/api/v1/*` 返回 `401`；联邦暴露的模型与 MCP 工具严格等于本机白名单与对端 Key 作用域交集，不可见工具不泄露存在性 |
| `E2E-FED-006` | Layer B (`daemon`) | **联邦 MCP 三维矩阵（阶段二）**：对等节点工具未分配时不可见；按 Agent 分配后静态直出、动态经 `zenpie_find_tools` 检索并单跳调用；未授权 Agent 调用与不存在不可区分；单节点离线只隔离其工具；对端联邦目录只含自有工具 |
| `E2E-FED-007` | Layer B (`daemon`) | **安全域 Profile（阶段二）**：多把 API Key 绑定同一 Profile，改一处同时收窄；生效范围为 Key ∩ Profile（含环境标签）；绑定中的 Profile 不可删除；绑定不存在的 Profile 新建 Key 失败 |
| `E2E-FED-008` | Layer B/C (`daemon` + `desktop`) | **全链路追踪（阶段二）**：入口与对端共用 `X-Zenpie-Request-Id`，对端记录 `via` 含入口 `instance_id`；桌面端在全部受管节点上按 ID 拼出带每跳状态与延迟的调用链；`router-core` 逻辑别名把无前缀模型名绑定到对端模型 |
| `E2E-FED-005` | Layer C (`desktop`) | **桌面端控制面零黑盒透明管理**：同时直连本机与远端无头节点，联邦视图展示跨节点全景与来源归属；一键切入远端节点完整查看并编辑其内部 `provider`、`KeyPool` 实时冷却状态、`mcp-hub` 与插件中心；只读推理节点优雅降级；远端无头策略继续拒绝 `rust-dylib` 且零本机 Agent 探测 |

---

## 10. 分阶段落地路径（M3）

> 状态：阶段一、阶段二均已落地（`zenpie` 宿主 + `zenpie-plugins` 的 `router-core` 0.2.0 / `mcp-hub` 0.3.0），由 `E2E-FED-001`..`008` 覆盖。

1. **阶段一（对等节点单跳模型汇聚 + 桌面端零黑盒直管）**：
   - 落地不可变 `instance_id`、`zone` / `env` 标签、仅导出自有能力的 `GET /v1/federation/catalog`、单跳非传递模型转发（含防自连/纵深防环/防重试风暴与安全域防外泄默认策略）及每节点独立代理/企业 CA；
   - 落地 `zenpie-client::InstanceManager`、桌面端顶栏双态作用域切换器（按本机/内网/远端分组 + 任意节点透明下钻）、关联节点确认发现与系统钥匙串多节点 Admin Key 存储；
   - `router-core` 支持 `target = "peer"` 候选与逻辑别名，解锁 `E2E-FED-001`、`E2E-FED-002`、`E2E-FED-003`、`E2E-FED-004`、`E2E-FED-005`。
2. **阶段二（联邦 MCP 三维矩阵、Project Profile 环境锁定与全链路追踪）**：
   - 将各在线 Peer 导出的自有 MCP 工具（含远端 `web_search` / `fetch`）纳入本机 `mcp-hub` 三维分配矩阵（支持 `dynamic` 按需单跳调用与单节点离线隔离）；
   - 落地安全域 Profile 级 `allowed_zones` / `allowed_envs` 收窄（§4.4），在「用量与日志」联邦视图按 `X-Zenpie-Request-Id` 关联展示跨节点完整调用记录与每跳延迟（§6.2），解锁 `E2E-FED-006`、`E2E-FED-007`、`E2E-FED-008`。

---

## 11. 已定案事项

以下三项原为 M3 草案待决策项，已随实现定案：

1. **模型默认命名策略**：对等节点模型在 `/v1/models` 中**一律带节点前缀**（`cloud-hk/claude-sonnet-4-5`），防混淆最强；需要无前缀名的 Agent 由 `router-core` 的逻辑别名（`aliases`）显式绑定。MCP 工具则默认保留原名、仅冲突时加 `<node_alias>__` 前缀（§5.1），因为工具名进入模型上下文，前缀会干扰模型选工具。
2. **Project Profile 安全域联动节奏**：阶段一先在 API Key 上落地 `allowed_zones` / `allowed_envs`；阶段二补齐可复用的安全域 Profile（§4.4）。按项目目录自动选择 Profile 随四维 Project Profile 编排落地。
3. **极端隔离私网穿透方式**：统一通过 Tailscale / WireGuard / SSH 隧道等底层网络层拉平，ZenPie 保持零多跳与零管理中继；未来确有刚需时再以独立 Spec 评估默认关闭的受控中继。
