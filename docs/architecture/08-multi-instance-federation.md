# zenpie 多实例联邦与菊花链集成管理规范

> 状态：草案 v1（2026-12-08）。
> 配套文档：总体架构见 [01-architecture.md](01-architecture.md)，桌面端布局见 [02-layout.md](02-layout.md)，插件 ABI 与加载器见 [03-plugin-abi.md](03-plugin-abi.md)，CI/CD 发版与 OTA 见 [04-cicd-ota.md](04-cicd-ota.md)，插件索引自发现与更新见 [05-plugin-discovery-update.md](05-plugin-discovery-update.md)，端到端测试规范见 [06-e2e-testing.md](06-e2e-testing.md)，WebSearch 规范见 [07-websearch.md](07-websearch.md)。
> 适用范围：定义 ZenPie 多实例并发使用、有向无环拓扑（含多跳菊花链）、本地桌面端透明控制面管理、跨实例模型与 MCP 聚合路由、安全域防外泄边界与断网容错机制，作为 M3 多实例能力的设计真源。

---

## 1. 典型场景、反模式剖析与架构定位

### 1.1 高频真实场景：公司 + 家里混合多实例

开发者的日常工作环境往往横跨多个网络域，最典型的组合如下：

- **远端共享实例（如 `cloud-hk`）**：部署在个人 VPS、云主机或家庭公网节点的无头 `zenpied`，统一托管外部商用模型供应商（Anthropic、OpenAI、Gemini、DeepSeek 等及其多 Key `KeyPool`）与公网 MCP 工具（含 `web_search` / `fetch`）。用户在**公司**和**家里**的客户端都连接这台远端实例，避免重复维护多份 API Key 与路由规则。
- **公司本地/内网能力（如 `local` / `corp-lan`）**：公司内网独有的模型（本地 Ollama / 内网 vLLM / 企业私有模型网关）或内网 MCP 服务（内网 GitLab / Jira / 知识库），**仅在公司网络可达**，远端公网实例无法反连，且往往伴随代码与数据不能外泄的内网边界要求。
- **本机编程 Agent 单入口限制**：本机上的 `claude`、`codex`、`opencode`、`pi`、`dsh`、`zed` 等编程 Agent 通常只绑定**单个**模型网关基地址和 `/mcp` 入口，却需要在同一工作流里**同时使用公司内网模型与远端外部模型**；当笔记本在公司与家里之间移动时，不应要求用户反复改写 6 个 Agent 的原生配置文件。
- **多跳菊花链拓扑（Daisy-Chain）**：部分办公环境存在跳板网络或分层部署（例如 `本机 local → 公司跳板 corp-jump → 远端 cloud-hk`，或 `本机 local → 公司内网网关 corp-lan → 内网 GPU 节点 gpu-node`），需要支持多跳串联与并行汇聚共存。

### 1.2 为什么拒绝“把远端实例当成普通 Provider 串联”

将远端网关伪装成一个普通 OpenAI/Anthropic `provider` 接入本地（传统网关串联做法），在工程与体验上存在结构性缺陷；而仅有“顶栏单实例切换器”又无法让本机 Agent 同时消费多个实例的能力。三种方案对比如下：

| 维度 | 远端当普通 Provider（反模式） | 仅顶栏单实例切换（不完整） | ZenPie 双平面一等公民联邦（采用） |
| --- | --- | --- | --- |
| **本地 GUI 可见性** | **彻底黑盒**：只见一个 URL + 一把 Key，看不到远端真实供应商、每把 Key 冷却/401 状态、插件、MCP 与日志 | 可切到远端看细节，但多实例互为孤岛，缺少跨实例全局视角 | **零黑盒**：既提供跨实例联邦聚合视图，又能一键下钻任意实例完整查看与编辑其全部内部细节 |
| **本地 + 远端并发使用** | 勉强串联，但模型归属、来源路由与错误诊断混乱 | **不支持**：本机 Agent 同一时刻只能指一个实例，回家/到公司要切配置 | **原生并发**：本机 `zenpied` 作为唯一稳定入口，并行汇聚本地/内网/远端多实例，移动办公零改配置 |
| **MCP 与按 Agent 权限** | 普通 Provider 只懂 LLM HTTP，无法联邦 `/mcp`、WebSearch 与按 Agent 隔离 | 仅单实例内有效，不能混排内网 MCP 与远端搜索工具 | 统一将远端 `/mcp`（含 `web_search`/`fetch`）纳入三维矩阵，按 Agent 权限单调收窄 |
| **多跳防环与重试控制** | 未知对面也是网关，易形成 `A→B→A` 死循环与逐跳重试风暴 | 无数据面串联 | 原生 `instance_id` 防环、`max_hops` 限跳、超时预算透传与防双重重试风暴 |
| **安全域与防外泄** | 混在同一供应商池里，内网模型挂掉容易静默回退到外部公网模型 | 手工切换，易误连 | 实例级安全域标签（`local`/`intranet`/`external`），**默认禁止跨安全域静默回退** |

### 1.3 架构定位与非目标（对齐 [PRODUCT.md](../../PRODUCT.md)）

ZenPie 多实例能力定位为 **“控制面透明直管 + 数据面一等公民 Peer 联邦”**，严格遵守以下非目标红线：

- **不做云端 SaaS 与多租户平台**：不引入账号登录、组织 RBAC、成员分账计费或企业集中审计；多实例服务个人跨设备与个人/小团队自托管节点。
- **不做分布式强一致状态集群**：不引入 Raft/etcd 或自动双向主从配置同步；每个 `zenpied` 保持独立自治、单写者本地落盘，杜绝脑裂与静默覆盖。
- **不做无确认自动发现与自动接入**：不进行 mDNS 局域网广播自动挂载，所有远端实例与 Peer 必须由用户显式添加并确认来源地址、证书与凭据（严守「默认不越界」）。
- **不打破 D5 宿主硬边界**：`skills` 与 `agent.*` 插件始终只运行在本机桌面端内嵌的 `zenpie-agent`，远端无头 `zenpied` 绝不触碰任何本地 Agent 配置文件。
- **单机零负担**：未配置远端实例或 Peer 时，后台零探活开销、数据面零额外跳数、桌面端界面保持单机极简形态。

---

## 2. 拓扑模型与双平面架构

```text
┌───────────────────────────────────── 用户电脑（macOS / Windows / Linux）─────────────────────────────────────┐
│                                                                                                              │
│  ZenPie Desktop（控制面多实例工作台 + 本机 zenpie-agent）                                                     │
│   ├─ 控制面（直连优先，OS 钥匙串/DPAPI 存各实例 Admin Key）：                                                 │
│   │    • 联邦视图：跨实例拓扑、模型来源汇总、聚合 MCP、全链路追踪                                              │
│   │    • 下钻视图：直连任意实例 /api/v1/* + SSE，完整管理其 Provider/KeyPool/Router/MCP/插件                   │
│   └─ 本机 zenpie-agent：独占 skills-hub + 6 家 agent.* ──▶ Plan-Only Diff 落盘 ──▶ 本机编程 Agent 配置         │
│                                                                                     │                        │
│  本机编程 Agent（claude / codex / opencode / pi / dsh / zed）                         │ 始终仅指向唯一本地入口  │
│         │  HTTP /v1/* · /mcp · stdio(zenpied mcp)                                   ▼                        │
│         └──────────────────────────────────────────▶ 本机 zenpied（local · 127.0.0.1:3625）                   │
│                                                        ├─ 本地/公司局域网 provider.*（直连内网 Ollama/vLLM）   │
│                                                        ├─ 本地 stdio/HTTP MCP（经 mcp-hub）                   │
│                                                        └─ 一等公民 Peer 联邦转发（防环/限跳/BodyHandle直通）    │
└─────────────────────────────────────────────────────────────┬──────────────────────────┬─────────────────────┘
                                                              │ HTTPS（直连/企业 CA）      │ HTTPS（可独立配代理）
                                                              ▼                          ▼
                                            ┌───────────────────────────┐   ┌───────────────────────────┐
                                            │ 公司内网 zenpied (corp-lan)│   │ 远端无头 zenpied (cloud-hk)│
                                            │ 安全域：intranet           │   │ 安全域：external           │
                                            │ 内网大模型 + 内网 MCP       │   │ Anthropic/OpenAI KeyPool  │
                                            │ （可选受控中继至下级节点）   │   │ WebSearch + 外部 MCP       │
                                            └─────────────┬─────────────┘   └───────────────────────────┘
                                                          │ 多跳菊花链（可选）
                                                          ▼
                                            ┌───────────────────────────┐
                                            │ 私有子网节点 (gpu-node)     │
                                            │ 安全域：intranet           │
                                            │ （管理面经 corp-lan 受控中继）│
                                            └───────────────────────────┘
```

### 2.1 统一有向无环图（DAG）支持的四种拓扑

ZenPie 不把多实例写死成“只能串联 1 个上游”，而是统一建模为**有向无环图（DAG）**，自然覆盖全部现实形态：

1. **单机本地模式（0 Peer）**：与 M1/M2 完全一致，零额外概念。
2. **混合并行汇聚模式（推荐主力）**：本机 `local` 同时承载公司局域网 Provider（或挂接公司 `corp-lan` 实例）并挂接远端 `cloud-hk` 实例；本机所有 Agent 统一走 `127.0.0.1:3625`，兼得本地与远端能力。
3. **多跳菊花链模式（Daisy-Chain）**：如 `local → corp-jump → cloud-hk`（内网需经跳板出公网）或 `local → corp-lan → gpu-node`（机房 GPU 节点位于隔离私网），数据面逐跳安全转发，控制面支持直连或受控中继穿透。
4. **轻客户端纯直连模式（家里无本地模型）**：桌面端不强依赖本机 `zenpied`，可仅通过本机 `zenpie-agent` 将 Agent 配置直接指向远端 HTTPS `cloud-hk`（或在本地运行零本地插件的轻 `zenpied` 单挂 `cloud-hk`，方便日后随时叠加本地能力）。

### 2.2 Core 与 Plugin 职责边界（对齐 D1 / D2 / D5）

多实例联邦遵循微内核最小原语原则，与现有槽位体系无缝正交：

- **微内核底座（`zenpied` / `zenpie-core` / `zenpie-api` / `zenpie-client` / `desktop`）**：提供不可变实例身份 `instance_id`、Peer 注册表与 `enc:v1:` 凭据加密、每 Peer 独立代理与 CA 的纯 Rust `reqwest` 传输、可达性健康状态机、联邦目录镜像、防环/限跳/预算透传、`BodyHandle` 零拷贝流式转发，以及桌面端多实例工作台。
- **独占 `router` 插件（如 `router-core`）**：负责路由策略本身——决定逻辑模型别名映射到本地 `provider` 还是某个联邦 `peer`、配置跨实例候选顺序与安全域回退规则。
- **独占 `mcp` 插件（如 `mcp-hub`）**：将本地上游 MCP、反射的 WebSearch 工具（[07-websearch.md](07-websearch.md)）与来自各 Peer 的联邦 MCP 工具共同纳入统一三维分配矩阵（加载什么 · 给谁用 · `static`/`dynamic`）。
- **多例 `provider.*` 插件**：保持纯粹，仅负责接入真实模型供应商与账号鉴权，不再承担“套壳包装远端 ZenPie”的错误职责。

---

## 3. 实例身份、防环协议与数据面菊花链转发

### 3.1 不可变实例身份（`instance_id`）

每个 `zenpied` 数据目录在首次初始化时生成全局唯一且不可变的 **`instance_id`**（格式如 `inst_<ulid>`），持久化于 `<data-dir>/instance.json`，通过 `GET /api/v1/status` 与只读联邦目录端点对外声明。

防环与拓扑校验**严禁仅依赖 URL、IP 或主机名**——同一台 `zenpied` 往往同时存在 `127.0.0.1:3625`、内网 IP、Tailscale IP 与公网域名多个访问入口；唯有基于 `instance_id` 才能在 NAT、反向代理与多网卡环境下 100% 识别环路。

### 3.2 原生联邦 HTTP 头部契约

每次跨 Peer 转发（`/v1/chat/completions`、`/v1/messages`、`/mcp` 与管理中继）均由宿主 `zenpied` 自动注入与校验以下标准联邦头：

| HTTP Header | 方向 | 语义与硬约束 |
| --- | --- | --- |
| `X-Zenpie-Via` | 请求（逐跳追加） | 逗号分隔的已途经 `instance_id` 有序列表（如 `inst_01J...,inst_01K...`）。入口实例收到后立即检查是否已包含自身 `instance_id`；若命中，立即拒绝并返回 `508 Loop Detected`（错误码 `federation_loop_detected`），绝不继续转发 |
| `X-Zenpie-Hops-Remaining` | 请求（逐跳递减） | 剩余允许联邦跳数。首跳默认注入 `4`（可在配置中调整，硬上限 `8`）。每经过一次 Peer 转发减 `1`；收到 `0` 且本跳仍需转发给下级 Peer 时，立即拒绝并返回 `508`（错误码 `federation_max_hops`） |
| `X-Zenpie-Request-Id` | 请求 / 响应 | 全链共享追踪 ID（首跳若客户端未提供则自动生成）。每一跳的结构化日志与 `observer` 账本共用该 ID，桌面端据此还原完整跨实例调用链 |
| `X-Zenpie-Deadline-Ms` | 请求（逐跳扣减） | 剩余总超时预算（毫秒）。每跳发出下游请求前扣减本跳已耗时间，并与本跳 `REQUEST_BUDGET` 取较小值，杜绝多跳级联超时堆积 |
| `X-Zenpie-Agent` | 请求 | 逻辑 Agent 标识提示（如 `claude`）。对端**绝不盲信**该头放宽权限，仅在对端推理 API Key 允许的范围内做进一步收窄 |
| `X-Zenpie-Exhausted` | 响应（上游回传） | 布尔标记（`true`）。表明上游实例已在其内部完成 `KeyPool` 切换与同源候选回退仍全部失败；下游收到后**不得对同一 Peer 盲目重试**，只决定是否切往下一个不同候选实例或直接报错，根治多跳重试风暴 |

### 3.3 控制面静态环路检测

除运行期 `X-Zenpie-Via` 兜底外，当用户添加、修改或启用某个 Peer 时，宿主立即向对端发起目录握手，读取对端的 `instance_id` 以及对端下游已启用 Peer 的传递闭包 `reachable_instance_ids`：

- 若对端 `instance_id` 等于本机自身，或本机 `instance_id` 出现在对端 `reachable_instance_ids` 中，配置校验直接拒绝并返回 `federation_cycle_detected`，在桌面端明确标出成环路径（如 `local → corp-jump → local`）；
- 若估算最大链深超过配置上限，立即给出明确告警并拒绝启用。

### 3.4 零拷贝流式直通与取消传播

- 跨 Peer 的模型推理响应复用纯 Rust `reqwest` 流与宿主 `BodyHandle` 零拷贝直通架构：流式 SSE 数据块直接经异步字节流透传给本机 Agent，不进 Wasm 线性内存，也不做全量缓冲，保持微内核低附加延迟。
- 当本机编程 Agent 中断生成或断开连接时，本机 `zenpied` 立即取消对应上游 Peer HTTP 请求，信号沿菊花链逐跳中止，及时释放上游连接与模型 Token 计费。

---

## 4. 跨实例模型命名空间、路由编排与防数据外泄

### 4.1 规范化来源坐标与逻辑模型别名

在多实例联邦中，任何模型或路由目标都拥有唯一规范化坐标：

```text
<instance_alias>/<model_or_route_id>
```

例如：`local/ollama-qwen2.5-coder`、`corp-lan/deepseek-r1-70b`、`cloud-hk/claude-sonnet-4-5`。

为同时满足“来源清晰不冲突”与“兼容固定模型名的既有 Agent（如 Claude Code）”两项需求，对外 `/v1/models` 与路由支持两层机制：

1. **带来源前缀直出（默认安全）**：挂载 Peer 后，其开放模型可直接以 `<peer_alias>/<model>` 形式暴露，天然零冲突，一眼看清流量去向。
2. **逻辑别名映射（由 `router` 编排）**：用户可在本地 `router` 中将任意逻辑名绑定到一个或多个规范化来源（例如将 `claude-sonnet-4-5` 映射至 `cloud-hk/claude-sonnet-4-5`，将 `corp-coder` 映射至 `corp-lan/deepseek-r1-70b`）。
3. **同名冲突确定性守门**：若多个实例导出相同的无前缀模型名且未在 `router` 中指定归属或优先级，系统**严禁按启动或拉取先后随机覆盖**；必须显式加前缀或由用户在 `router` 指定路由顺序，未消解冲突在桌面端以琥珀色告警标出。

### 4.2 `router` 候选结构扩展（向后兼容）

本机 `zenpied` 推理面调用独占 `router` 插件的 `select-candidates` 时，候选对象扩展支持本地 `provider` 与联邦 `peer` 两类目标；`target` 字段缺省为 `"provider"`，对既有 M1/M2 路由插件 100% 向后兼容：

```json
[
  {
    "target": "provider",
    "plugin": "provider-std",
    "provider": "corp-vllm",
    "model": "qwen2.5-coder-32b",
    "pool": "corp-vllm"
  },
  {
    "target": "peer",
    "peer_id": "cloud-hk",
    "model": "claude-sonnet-4-5",
    "allow_cross_zone_fallback": false
  }
]
```

`zenpied` 统一执行两类候选的调度与流式直通，并将成功、延迟、状态码与 `X-Zenpie-Exhausted` 结果一并回传给 `router.on-outcome`，让路由插件透明掌握各本地供应商与远端 Peer 的真实健康度。

### 4.3 安全域（Network Zone）与内网防数据外泄红线

公司内网模型往往涉及内部代码与敏感数据，绝不能因为离开公司网络或内网节点短暂不可用而静默把请求发往公网远端实例。因此引入**实例安全域（`zone`）**：

| 安全域标识 | 语义 | 默认推断规则（用户可覆盖） |
| --- | --- | --- |
| `local` | 仅本机回环 | `127.0.0.1` / `::1` / `localhost` |
| `intranet` | 公司局域网 / 家庭私网 / 私有 VPN | RFC 1918 私网段、`fc00::/7`、`100.64.0.0/10`、`.local`/`.internal` |
| `external` | 公网自托管远端节点 | 其余公网域名或公网 IP |

**防外泄硬规则**：

1. **默认禁止跨安全域静默回退（`allow_cross_zone_fallback = false`）**：任何归属 `local` 或 `intranet` 候选失败/离线时，宿主层强制拦截，**绝不自动回退到 `external` Peer**，直接返回清晰的 `503 Service Unavailable`（错误码 `peer_unreachable`，消息明确说明“实例 `corp-lan` 当前不可达，且该路由未启用跨安全域回退”）。
2. **显式授权才允许跨区容灾**：仅当用户在路由组中**显式勾选**“允许离线时回退至外部实例”（例如个人家用 GPU 离线时回退到 `cloud-hk` 的非敏感通用对话路由）并通过原生确认提示后，宿主才放行跨安全域候选切换，并在日志中明确标记本次触发了跨安全域回退。

### 4.4 可达性感知与网络切换无缝适应

每个 Peer 在本机 `zenpied` 中维护独立轻量健康状态机：

- `Online`：最近探活或业务请求成功，正常参与路由与目录同步；
- `Degraded`：间歇超时或上游返回 `5xx`/`429`，仍可按策略调用但在界面标黄提示；
- `Unreachable`：连续连接拒绝/DNS 失败/超时（如带着笔记本从公司回到家），按指数退避（`5s → 15s → 30s → 60s`）低频后台探活，并在检测到系统网络切换或用户手动点「重新探测」时立即触发单次探活。

当 `corp-lan` 处于 `Unreachable` 时：

- 发往钉死在 `corp-lan` 的请求 **`0 ms` 快速失败**，不再白等 5 秒连接超时；
- 发往显式允许跨实例回退的路由直接 **`0 ms` 跳过 `corp-lan`** 落入下一在线 Peer；
- 发往 `cloud-hk` 与本机模型的请求 100% 不受任何影响；
- 次日回到公司连上内网，探活自动将 `corp-lan` 恢复为 `Online` 并按 `revision` 刷新目录，全过程无需重启桌面端或任何编程 Agent。

---

## 5. 跨实例 MCP（含 WebSearch）与本机 Agent 协同

### 5.1 联邦 MCP 聚合与三维矩阵

公司内网 MCP（Jira / GitLab / 内网文档）与远端公网 MCP（含 `cloud-hk` 上反射为 MCP 工具的 `web_search` / `fetch`、GitHub MCP、Context7）可通过本机 `zenpied` 的唯一 `/mcp`（及 `zenpied mcp` stdio 桥接）同时暴露给本机 Agent：

1. **只读目录镜像**：本机 `zenpied` 通过各在线 Peer 的 `GET /v1/federation/catalog` 拉取当前推理 API Key 可见的远端 MCP 工具目录（含工具名、摘要、来源实例与建议加载模式），交给本机独占 `mcp-hub` 统一纳入三维分配矩阵（**加载什么 · 给哪个 Agent · `static` / `dynamic`**）。
2. **命名空间防碰撞**：默认保留原生工具名；若本地或不同 Peer 间存在同名工具，必须经 `<peer_alias>__<tool>` 前缀或用户在 `MCP` 详情页显式绑定别名消歧，禁止静默覆盖。
3. **动态渐进零冷启动膨胀**：设为 `dynamic` 的远端工具在 `tools/list` 中仅体现为轻量检索入口（`zenpie_find_tools` / `zenpie_call_tool`），只有 Agent 真正检索并调用时才向目标 Peer 发起 `/mcp` `tools/call`。
4. **单节点故障隔离**：某个 Peer 离线时，仅摘除/标灰该 Peer 贡献的工具条目，**绝不阻塞**本机与其他在线 Peer 的 `tools/list` 与工具执行。

### 5.2 本机 `Skills` 与首批 6 家 `agent.*` 接入体验

- **本机落盘单入口不变**：`skills-hub` 与 `agent-{opencode,claude,codex,pi,dsh,zed}` 继续仅在用户桌面端的 `zenpie-agent` 内运行，延续「只读探测 → `SyncPlan` → 原生 Diff 审批 → `zenpie-edit` 原子写盘 → 快照回滚」。
- **一次同步，全场景通用**：在「Agent 接入」抽屉中，默认推荐将 6 家 Agent 的模型与 MCP 入口绑定到**本机统一联邦入口 `http://127.0.0.1:3625`**（纯轻客户端无本地网关时，也允许下拉选择直接绑定单个远端 HTTPS 实例）。绑定本机统一入口后，后续增删远端实例、调整公司/家里模型分流或切换网络环境，**本机 Agent 配置文件零修改**。

---

## 6. 桌面端 GUI 交互与控制面零黑盒设计（对齐 [02-layout.md](02-layout.md)）

为彻底解决“远端实例当成黑盒 Provider 后，本地 GUI 看不到远端细节也无法远程操作”的痛点，桌面端在严格遵守 [02-layout.md](02-layout.md) 视觉纪律（不膨胀左侧主导航、不堆卡片套卡片、复用 4 套标准页面模板与 3 个原生高阶组件）的前提下，将顶栏实例选择器升级为**「联邦全局视图 + 任意实例透明下钻」双态作用域工作台**。

### 6.1 顶栏双态作用域切换器（零侧栏膨胀）

当仅存在本机单个实例时，顶栏与既有单机布局完全一致；配置 `>= 2` 个实例后，顶栏左侧切换器展示如下：

```text
┌──────────────────────────────────────────────────────────────────────────────────────────┐
│ [macOS 76px] [ 全部实例（联邦）· 2 在线 / 1 离线 ▾ ]  [ ⌘K 搜索实例、模型、工具… ] [状态] │
└──────────────┬───────────────────────────────────────────┬───────────────────────────────┘
               │ 下拉展开（点击任意单实例即进入该实例完整控制面）│
               │ ▌ 全部实例（联邦视图）       汇聚视图      │
               │ ───────────────────────────────────────── │
               │ ● 本地实例 (local)           <1ms · 本机   │
               │ ● 香港远端 (cloud-hk)        42ms · 外部   │
               │ ○ 公司内网 (corp-lan)        离线 · 内网   │
               │ ● 机房 GPU (gpu-node)        18ms · 中继   │
               │ ───────────────────────────────────────── │
               │ + 添加实例 / 管理拓扑与连接…                │
               └───────────────────────────────────────────┘
```

- **不新增左侧主导航项**：左侧三段固定导航（`总览 / 模型与路由 / Agent 接入` | `能力中心：MCP / Skills` | `插件中心 / 用量与日志 / 设置`）保持零膨胀；实例增删与拓扑编辑统一由顶栏下拉底部入口与「设置 → 实例与联邦」承载。

### 6.2 联邦视图 vs 单实例下钻视图映射（100% 复用 4 套标准模板）

| 页面（沿用既有模板） | 作用域：`全部实例（联邦视图）` | 作用域：下钻单个远端实例（如 `cloud-hk`） |
| --- | --- | --- |
| **总览**（`Dashboard`） | 顶部展示全拓扑在线数、各实例延迟、聚合告警；中段直接呈现「实例拓扑与健康列表」，每行提供 `下钻管理` 与 `连接配置` | 展示该远端实例自身的 `/healthz`、运行时长、安全模式状态、已激活插件、远端各 `KeyPool` 冷却告警与今日请求量 |
| **模型与路由**（`MasterDetail`） | 左栏按来源实例分组列出本机供应商与全部远端实例贡献的模型路由，每行直显来源与健康摘要（如 `cloud-hk · Anthropic · 3/4 Key 正常`），右侧配置本机逻辑别名、跨实例候选顺序与防外泄开关，并提供一键 `进入 cloud-hk 管理明细` | **完整呈现远端实例内部全部细节**：所有已装 `provider.*`、复用原生 `ui::KeyPoolEditor` 查看每把 Key 的掩码/权重/优先级/`● 正常`/`◐ 冷却 38s`/`✕ 401 失效`，并直接原地增删 Key、改调度策略、点「测试」与调整远端 `router` |
| **Agent 接入**（`GridCards`） | 管理本机 6 家 Agent 的四维同步，选择入口为「本地联邦入口」或直连单实例，展示 `Plan-Only` Diff 与回滚 | 仅提示“本地 Agent 落盘仅在本机/联邦视图执行”，提供一键返回联邦视图入口（遵守 D5 边界，不暴露无效按钮） |
| **能力中心 · MCP**（`MasterDetail`） | 聚合本机与各在线 Peer 的 MCP 工具（含远端 `web_search` / `fetch`），统一在三维矩阵里勾选给本机哪些 Agent 用、静/动态模式与别名消歧 | **完整管理远端 `mcp-hub` 细节**：远端上游 MCP Server、远端 WebSearch 搜索源优先级与多 Key `KeyPoolEditor`、远端默认策略 |
| **能力中心 · Skills**（`MasterDetail`） | 管理本机 `zenpie-agent` 的 `skills-hub`（始终归属本机） | 远端无头节点不运行 `skills` 槽位，导航栏不展示该项 |
| **插件中心**（`GridCards`） | 快速总览各实例的插件待确认数与可更新计数，点击某实例条直接下钻处理 | 完整管理该远端实例的独占槽位、`registry.json` 自发现、权限 Diff 原生确认弹窗、热更新与一键回滚（按远端 `HostPolicy` 自动提示无头模式禁用 `rust-dylib`） |
| **用量与日志**（`Dashboard`） | 按 `X-Zenpie-Request-Id` 关联展示跨实例完整跳链（如 `claude → local → cloud-hk → provider-std/anthropic (Key #2)`）、逐跳耗时与真实失败归因 | 展示该远端实例自身的原始请求账本、冷却事件与结构化日志 |
| **设置**（`FormSettings`） | 含「实例与联邦」分组：增删实例、编辑 URL/安全域/每 Peer 代理与企业 CA、配置管理中继与连通性测活 | 管理该远端实例自身的管理 Key 轮换、推理 API Key 签发/吊销、远端代理与安全模式解除 |

### 6.3 强防误操作边界与只读推理节点降级

- **远端作用域醒目提示**：当焦点切换到非本地实例时，顶栏右侧显示素净单行上下文提示（`当前作用域：远端实例 cloud-hk (https://zp.example.com)` + `返回联邦视图`）。
- **原生弹窗绑定目标实例**：执行权限确认、插件热更新、独占槽位切换、删除 Key、解除安全模式等高危操作时，系统原生模态框顶部必须显式展示**目标实例名 + `instance_id` + URL**，防止用户误把远端操作当成本地操作。
- **只读推理节点（Inference-Only Peer）优雅降级**：若用户仅配置了某个远端实例的推理 API Key 而未配置管理 Key（例如只获授权使用团队成员共享的推理节点），桌面端照常支持数据面联邦路由与只读模型/工具目录展示；点击下钻该实例时，仅展示只读健康状态与可用能力清单，素净提示“未配置管理 Key，仅提供只读推理接入”，绝不报错崩溃或展示无效编辑控件。

---

## 7. 控制面直连、受控管理中继与安全边界

### 7.1 双凭据严格隔离（最小权限原则）

沿用 [01-architecture.md §6](01-architecture.md) 的双平面物理隔离，多实例联邦将**数据面推理凭据**与**控制面管理凭据**彻底拆开存放：

| 凭据类型 | 作用范围 | 存放位置 | 泄露影响边界 |
| --- | --- | --- | --- |
| **Peer 推理 API Key** | 仅允许调用对端 `/v1/*`、`/mcp` 与只读 `/v1/federation/catalog`（且可绑定对端模型/Agent 白名单） | 加密存于本机 `zenpied` 的 `gateway.json`（`enc:v1:` 纯 Rust `aes-gcm` + `hkdf`） | 无法访问对端 `/api/v1/*`，无法读取或修改对端配置、插件或任何上游 Key |
| **远端管理 Key（`X-Zenpie-Admin-Key`）** | 管理对端 `/api/v1/*` 与 `/api/v1/events` SSE | **仅存于用户桌面端本机安全存储**（macOS Keychain / Windows DPAPI + Credential Manager / Linux Secret Service）；本机 `zenpied` **默认零持有** | 即使本机 `zenpied` 进程或推理面被攻破，攻击者仍拿不到远端管理权限 |

### 7.2 控制面直连优先 + 私有子网受控管理中继（Admin Relay）

1. **直连优先（默认）**：只要桌面端网络可直接访问目标实例管理面（如公网 HTTPS `cloud-hk` 或局域网直达 `corp-lan`），桌面端直接使用 `zenpie-client::AdminClient` 携带本地钥匙串中的 `X-Zenpie-Admin-Key` 直连对端管理面并建立独立 SSE 会话。
2. **受控管理面中继（按需开启，穿透隔离私网）**：当目标节点位于隔离内网、桌面端只能触达中间跳板实例（例如 `Desktop → corp-jump → gpu-node`）时，跳板实例可**按 Peer 显式开启**受控管理中继（默认 `allow_admin_relay = false`）：
   - 中继路径：`/api/v1/peers/{peer_id}/admin/{*rest}`（同步支持 `/api/v1/events` SSE 长连接透传）；
   - 双重鉴权与零留存：桌面端在发往 `corp-jump` 的 HTTPS 请求中同时携带 `X-Zenpie-Admin-Key`（校验跳板权限）与 `X-Zenpie-Peer-Admin-Key`（目标 `gpu-node` 的管理 Key）。`corp-jump` 验证自身管理权且确认目标 Peer 已开启 `allow_admin_relay = true` 后，将 `X-Zenpie-Peer-Admin-Key` 映射为发往 `gpu-node` 的 `X-Zenpie-Admin-Key` 经 HTTPS 转发；
   - **安全硬红线**：跳板实例**严禁**将 `X-Zenpie-Peer-Admin-Key` 持久化落盘、写入内存缓存或打印至任何日志/观测流；中继链路同样受 `X-Zenpie-Via` 防环与 `X-Zenpie-Hops-Remaining` 限跳约束。

### 7.3 纯 Rust TLS、每 Peer 独立代理与企业 CA

全部联邦通信严格复用纯 Rust 栈（`reqwest` 关闭默认特性 + `rustls-graviola` + `rustls-native-certs` + `webpki-roots`，坚守零 C 红线 [ADR-0004](../adr/0004-Gateway-stays-zero-C-while-desktop-C-sources-are.md)）：

- **默认强制 HTTPS**：任何非回环（`127.0.0.1` / `::1`）联邦连接默认强制 HTTPS；仅允许对 `intranet` 私网节点显式开启 `allow_insecure_http = true`（GUI 显示琥珀色安全提示），`external` 公网地址一律拒绝明文 HTTP。
- **每 Peer 独立代理与证书配置**：每个 Peer 均可独立配置：
  - `proxy`：`inherit`（跟随全局） / `direct`（强制直连不走系统代理） / 显式代理 URL（`http://`、`https://`、`socks5h://`）——原生解决“访问远端 `cloud-hk` 走代理，访问公司 `corp-lan` 强制直连”的混合办公刚需；
  - `extra_roots`：追加企业内部自签根证书 PEM；
  - `cert_sha256_pin`（可选）：固定远端服务端证书公钥/证书 SHA-256 指纹，防御中间人攻击。

### 7.4 按 Agent 权限单调收窄

遵守 [PRODUCT.md](../../PRODUCT.md)「底层强隔离」：

$$\text{EffectiveScope}(\text{Agent}) = \text{LocalScope}(\text{Agent}) \cap \text{PeerKeyScope}$$

远端实例新增模型、供应商或 MCP 工具，绝不会自动扩大本机已受限 Agent 的白名单；对未授权 Agent 调用远端不可见工具或模型，始终返回与“不存在”一致的错误，不泄露资源存在性。

---

## 8. 协议契约、配置 Schema 与工作区模块归属

### 8.1 推理面只读联邦目录端点（`GET /v1/federation/catalog`）

挂在推理面（默认 `3625`），使用标准推理 API Key 鉴权（按 Key 绑定范围过滤返回内容，不暴露任何上游密钥、管理信息或内部主机地址）：

```json
{
  "protocol_version": 1,
  "instance_id": "inst_01JFK7Q8A9Z3M2N4P5R6S7T8V9",
  "name": "cloud-hk",
  "zone": "external",
  "revision": 42,
  "capabilities": ["inference", "mcp", "catalog", "admin_relay"],
  "reachable_instance_ids": ["inst_01JFK7Q8A9Z3M2N4P5R6S7T8V9"],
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

在 `zenpie-api` 中沿用宽容反序列化约定，于管理面（`3626`）新增：

| 端点 / 事件 | 作用 |
| --- | --- |
| `GET /api/v1/peers` | 列出已配置的全部 Peer、实时连接态（`online` / `degraded` / `unreachable`）、延迟、安全域、已镜像模型/MCP 数量与修订号 |
| `POST /api/v1/peers` | 新增 Peer（落盘前自动握手核验 `instance_id` 与静检环路，推理 Key 以 `enc:v1:` 加密保存） |
| `PUT /api/v1/peers/{id}` / `DELETE /api/v1/peers/{id}` | 更新 Peer 参数/启停开关，或彻底解绑清理 |
| `POST /api/v1/peers/{id}/probe` | 立即执行单次连通性探活并刷新联邦目录 |
| `ANY /api/v1/peers/{id}/admin/{*rest}` | 受控管理面中继（默认关闭，仅当该 Peer 显式启用 `allow_admin_relay` 且请求携合法双鉴权头时放行） |
| SSE `peer.state_changed` / `peer.catalog_changed` | Peer 在线态或远端目录变化时增量推送桌面端无感刷新 |

### 8.3 `gateway.json` 联邦配置片段

```json
{
  "instance_id": "inst_01JFK7P0000000000000000001",
  "zone": "local",
  "federation": {
    "max_hops": 4
  },
  "peers": [
    {
      "id": "corp-lan",
      "name": "公司内网",
      "zone": "intranet",
      "inference_url": "https://ai.corp.internal:3625",
      "admin_url": "https://ai.corp.internal:3626",
      "api_key": "enc:v1:...",
      "proxy": "direct",
      "extra_roots": ["/etc/ssl/corp-root-ca.pem"],
      "allow_insecure_http": false,
      "allow_admin_relay": false,
      "enabled": true
    },
    {
      "id": "cloud-hk",
      "name": "香港远端",
      "zone": "external",
      "inference_url": "https://zp.example.com",
      "admin_url": "https://admin.zp.example.com",
      "api_key": "enc:v1:...",
      "proxy": "http://127.0.0.1:7897",
      "allow_admin_relay": false,
      "enabled": true
    }
  ]
}
```

> 注：远端管理 Key（`X-Zenpie-Admin-Key`）**不写入 `gateway.json`**，仅由桌面端按 `instance_id` 保存在操作系统安全存储（Keychain / DPAPI / Secret Service）中。

### 8.4 工作区 Crate 分层归属（对齐 `tests/deps` 红线）

| Crate / 仓库 | 职责增量 | 架构红线约束 |
| --- | --- | --- |
| `zenpie-api` | `Status` 增加 `instance_id`、`zone`、`federation_protocol_version`；新增 Peer、联邦目录与联邦 HTTP 头常量 | 纯数据契约，零实现依赖，未知字段宽容 |
| `zenpie-core` | `GatewayConfig` 增加 `instance_id`、`zone`、`federation` 与 `peers`；复用 `enc:v1:` 与纯 Rust `net::http_client` | 网关全树零 C 编译（ADR-0004） |
| `zenpied` | 实现 `GET /v1/federation/catalog`、Peer 健康状态机、`/v1/*` 与 `/mcp` 联邦转发（防环/限跳/预算/防重试风暴）、`/api/v1/peers*` 与默认关闭的受控管理中继 | 绝不引入图形依赖或 `zenpie-agent` |
| `zenpie-client` | 新增 `InstanceManager`：管理多实例 `AdminClient`、独立 SSE 重连与 `revision` 对账、直连与中继双传输模式 | 仅依赖 `zenpie-api` 与纯 Rust `reqwest` + `rustls-graviola` |
| `desktop` | 升级顶栏双态作用域切换器（联邦视图 + 单实例下钻）、总览拓扑面板、模型来源分组与「设置 → 实例与联邦」抽屉；系统钥匙串存各实例 Admin Key | UI 层仍不依赖 `zenpie-core` / `zenpied` / `zenpie-plugin` |
| `zenpie-plugins`（外仓 `router-core` / `mcp-hub`） | `router-core` 支持编排 `target = "peer"` 候选、逻辑别名与安全域开关；`mcp-hub` 接入联邦 MCP 目录并复用三维矩阵 | 与社区插件共用同一公开 ABI，零内核特权 |

---

## 9. E2E 验收锚点（细化 M3 `E2E-GATEWAY-006`）

端到端验收纳入 [06-e2e-testing.md](06-e2e-testing.md) 体系，严格遵循 Hermetic 无外网原则——在单机随机端口同时拉起 2–3 个真实 `zenpied` 实例与本地 Fake LLM/MCP 服务，逐条验收：

| 锚点 | 所属层 | 验收重点 |
| --- | --- | --- |
| `E2E-FED-001` | Layer B (`daemon`) | **混合双实例并行汇聚**：本机 `zenpied` 同时托管本地模型/MCP 与挂接远端 `zenpied` Peer；单一本机 `/v1/*` 与 `/mcp` 入口并发路由本地与远端能力，流式 SSE 零拷贝直通，本机 Agent 配置零改写 |
| `E2E-FED-002` | Layer B (`daemon`) | **多跳菊花链、防环、限跳与防重试风暴**：`A → B → C` 三跳流式推理全通；静态配置环路与运行期 `A → B → A` 均被精确拦截（`508` / `federation_loop_detected`）；超 `max_hops` 返回 `federation_max_hops`；`X-Zenpie-Deadline-Ms` 逐跳扣减；上游回报 `X-Zenpie-Exhausted: true` 后下游不重复重试同一 Peer |
| `E2E-FED-003` | Layer B (`daemon`) | **网络切换与安全域防数据外泄**：停止模拟公司内网实例 `corp-lan` 后，钉死内网的模型立即 `0 ms` 返回 `peer_unreachable`，**严禁**静默回退至 `external` 远端实例；显式开启跨区回退的路由自动切换至健康 Peer；内网实例重启恢复后自动回到 `Online` |
| `E2E-FED-004` | Layer B (`daemon`) | **双凭据隔离与权限单调收窄**：本机 `zenpied` 仅持推理 API Key，尝试访问远端 `/api/v1/*` 返回 `401`；联邦暴露的模型与 MCP 工具严格等于本地白名单与远端 Key 作用域交集，不可见工具不泄露存在性 |
| `E2E-FED-005` | Layer B (`daemon`) | **受控管理面中继**：跳板实例默认关闭管理中继并拒绝中继请求；显式对目标 Peer 开启后，桌面客户端经中继携目标独立管理 Key 完成远端配置读取/修改与 SSE 订阅，且跳板磁盘与日志零留存目标 Key 明文 |
| `E2E-FED-006` | Layer C (`desktop`) | **桌面端控制面零黑盒透明管理**：同时连接本机与远端无头实例，联邦视图展示跨实例拓扑与来源归属；一键下钻远端实例可完整展示并编辑其内部 `provider`、`KeyPool` 冷却状态、`mcp-hub` 与插件中心；远端无头策略继续拒绝 `rust-dylib` 且零本机 Agent 探测 |

---

## 10. 分阶段落地路径（M3）

1. **阶段一（并行汇聚 + 控制面透明直连）**：
   - 落地 `instance_id`、`zone`、只读 `GET /v1/federation/catalog`、单跳 Peer 转发（含 `X-Zenpie-Via` / `X-Zenpie-Hops-Remaining` / 安全域防外泄红线）与每 Peer 独立代理/企业 CA；
   - 落地 `zenpie-client::InstanceManager`、桌面端顶栏双态作用域切换器（联邦视图 + 单实例直连下钻）与系统钥匙串多实例管理 Key 存储；
   - `router-core` 支持 `target = "peer"` 候选与逻辑别名，解锁 `E2E-FED-001`、`E2E-FED-003`、`E2E-FED-004`、`E2E-FED-006`。
2. **阶段二（多跳菊花链 + 联邦 MCP + 受控管理中继）**：
   - 落地多跳 `A → B → C` 预算透传、`X-Zenpie-Exhausted` 防重试风暴与全链路 `X-Zenpie-Request-Id` 日志关联；
   - 落地联邦 MCP 聚合入 `mcp-hub` 三维矩阵（含 `dynamic` 按需转发与单节点离线隔离）；
   - 落地默认关闭的按 Peer 受控管理面中继（含 SSE 透传），解锁 `E2E-FED-002` 与 `E2E-FED-005`。
