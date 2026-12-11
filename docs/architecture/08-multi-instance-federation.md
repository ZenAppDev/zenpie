# ZenPie 远程服务器连接、工作区直管与单跳转发规范

> 状态：已落地（管理密钥系统安全存储见 [ADR-0005](../adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md)，跨格式入口兜底转换见 [14-protocol-translation.md](14-protocol-translation.md)）。
> 配套文档：[PRODUCT.md](../../PRODUCT.md)、[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[04-cicd-ota.md](04-cicd-ota.md)、[11-persistence-and-caching.md](11-persistence-and-caching.md)、[13-cross-device-sync.md](13-cross-device-sync.md)。
> 术语约定：产品界面与用户文档统一使用日常用语 **「远程服务器 / 连接远程服务器 / 本机 ▾ / 切回本机 / 网络范围（本机、局域网、公网）」**（「多设备同步」专指 [13-cross-device-sync.md](13-cross-device-sync.md) 的私有 Git 配置同步）；底层线上协议路径（`/v1/federation/catalog`、`/api/v1/peers`、`/api/v1/zone-profiles`）与 HTTP 头保持稳定向后兼容。

---

## 1. 场景定位与设计原则

开发者常在个人电脑（macOS / Windows 桌面端）之外，还在家庭 NAS、公司局域网 GPU 机或云主机上通过 Docker（`ghcr.io/zenappdev/zenpie`）运行 `zenpie serve`。如果把远程服务器当成普通 OpenAI 供应商串联，桌面端就只能看到一个黑盒 URL，看不到服务器上的供应商密钥健康度、插件、MCP 服务与请求日志；如果仅做孤立切换，本机 AI 编程工具又无法在不改配置文件的前提下同时调用本机与远程服务器的模型和工具。

ZenPie 采用 **「桌面端一键配对直管 + 网关间非传递单跳转发」** 架构，遵守四条边界：

1. **首启一键配对与零黑盒直管**：Linux Docker 或无头 `zenpie serve` 首次启动时（若未设 `ZENPIE_MASTER_KEY` 且无主密钥文件则自动生成 `<data-dir>/master.key` `0600`），自动签发初始管理密钥与 AI 调用密钥，并在日志中**仅首次打印一次**包含 `zenpie://connect?url=...&key=...&api_key=...&name=...` 配对码的连接信息框（后续可随时用 `zenpie key list|add|pair|remove|rotate` 管理）。在 Windows / macOS 桌面端粘贴该配对串即可一键完成连接，既可在顶栏切到该远程服务器直接管理全部配置，也可勾选允许本机直接转发调用其 AI 模型与 MCP 工具。
2. **对称角色与单跳止步（不支持多级跳转）**：每台 `zenpie` 服务角色完全对等，支持任意互联（含 `A ↔ B` 双向关联）；**每台服务器只对外导出自身直接托管的模型与 MCP 工具，绝不把从其他服务器引来的能力再次转手**，从根源上消除环路与多级重试风暴。
3. **网络范围隔离防外泄**：按 `local`（本机）、`intranet`（局域网，如家里/公司）与 `external`（公网）划分网络范围，**默认禁止局域网服务器离线时静默切换到公网服务器**。
4. **坚守本地落盘边界**：`skills-hub` 与 6 款 `agent.*` 插件始终只运行在用户本地桌面端的 `zenpie-agent` 中，远程服务器绝不触碰本地电脑上的 AI 工具配置文件；私网穿透交由 Tailscale / WireGuard / SSH 隧道等底层网络完成，ZenPie 不内置中继或 SaaS 账号体系。

---

## 2. 首启配对、双密钥隔离与传输安全

### 2.1 双密钥物理隔离

| 密钥类型 | 权限范围 | 存放位置 | 安全边界 |
| --- | --- | --- | --- |
| **远程服务器 AI 调用密钥** | 仅可访问对端 `:3625`（`/v1/*`、`/mcp` 与只读 `/v1/federation/catalog`），可绑定模型与工具白名单 | 本机 `data/gateway.json`（`enc:v1:` 加密） | 无法访问对端 `:3626` 管理接口，无法读取对端配置或上游密钥 |
| **远程服务器管理密钥（`X-Zenpie-Admin-Key`）** | 桌面端直连对端 `:3626`（`/api/v1/*` 与 `/api/v1/events` SSE） | **仅存于本地桌面端**：优先操作系统钥匙串，不可用时回退 `desktop-nodes.json` `0600`（[ADR-0005](../adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md)），并同步以本机 `MasterKey`（`enc:v1:`）加密备份至 `data/desktop-nodes.keys.json` 以支持跨设备 E2EE 同步与密钥恢复 | **任何 `zenpie serve` 网关绝不保存其他服务器的管理密钥**；单台服务器失守不波及其他服务器管理权 |

### 2.2 纯 Rust TLS、独立代理与按工具权限收窄

- **传输策略**：非回环地址默认强制 HTTPS；仅 `intranet` 局域网地址允许用户显式勾选允许内网 HTTP，公网 `external` 地址拒绝明文 HTTP。每台远程服务器可独立设置代理（跟随全局 / 强制直连 / 指定 HTTP 或 SOCKS5 代理）、企业根证书 `extra_roots` 与可选证书指纹 `cert_sha256_pin`。
- **单调权限收窄**：本机 AI 工具经远程服务器调用时的有效可见集严格等于 `本机工具授权 ∩ 远程调用密钥授权`；远程服务器新增模型或 MCP 工具不会自动扩大本机受限工具白名单，越权访问返回与资源不存在一致的错误。

---

## 3. 非传递单跳协议与防环机制

1. **目录只导出自有能力**：`GET /v1/federation/catalog`（挂在 `:3625`，由 AI 调用密钥鉴权过滤）仅返回当前服务器原生托管的模型与 MCP 工具，不下发任何关联服务器条目。
2. **单跳止步与不可变身份**：每台实例首次启动生成不可变 `instance_id`（持久化于 `<data-dir>/instance.json`）；添加自身为远程服务器时直接拒绝（`federation_self_peer`）。转发请求固定携带以下标准头，响应流经 `BodyHandle` 零拷贝透传并在客户端取消时立即中断上游连接：

| HTTP Header | 方向 | 约束语义 |
| --- | --- | --- |
| `X-Zenpie-Via` | 请求 | 入口实例 `instance_id`；对端检测到包含自身 ID 时立即返回 `508`（`federation_loop_detected`）防反代回环 |
| `X-Zenpie-Hops-Remaining` | 请求 | 固定为 `0`；对端仅允许在本机自有 `provider` / `mcp` 执行，若目标仍指向另一台服务器则返回 `508`（`federation_hop_limit`） |
| `X-Zenpie-Request-Id` | 请求 / 响应 | 跨服务器共享请求追踪 ID，供桌面端串联本机与远程服务器的每一跳耗时与状态 |
| `X-Zenpie-Deadline-Ms` | 请求 | 入口剩余超时预算，与对端预算取较小值 |
| `X-Zenpie-Agent` | 请求 | 逻辑 AI 工具标识提示，对端仅用于在调用密钥范围内进一步收窄权限 |
| `X-Zenpie-Exhausted` | 响应 | 对端多密钥与同源备用耗尽时置 `true`，入口收到后不再对同一台服务器重复重试 |

---

## 4. 跨服务器模型路由、网络范围防外泄与远程 MCP

### 4.1 模型前缀、别名与访问范围规则

- **默认前缀与显式别名**：远程服务器导出的模型在 `/v1/models` 中默认一律携带服务器前缀（如 `nas-docker/claude-sonnet-4-5`），消除多机同名随机覆盖；需要无前缀名称时由 `router` 的模型别名（`aliases`）显式绑定。路由候选支持 `target = "provider"`（本机供应商）与 `target = "peer"`（指定 `peer_id` 与 `allow_cross_zone_fallback`）。
- **网络范围与默认防外泄（`allow_cross_zone_fallback = false`）**：`local` 或 `intranet` 局域网服务器处于 `Unreachable`（离线，后台按 `5s → 15s → 30s → 60s` 退避探活）时，绑定它的请求 `0 ms` 快速返回 `503 (peer_unreachable)`，**严禁静默回退到 `external` 公网服务器**；仅当用户在模型路线中显式开启「切换到远程服务器备用」时才放行跨范围回退，并在 `RequestTrace.cross_zone_fallback` 留痕。
- **访问范围规则（Zone Profile）**：网关通过 `/api/v1/zone-profiles` 维护可复用的 `allowed_zones` / `allowed_envs` 规则集；AI 调用密钥绑定规则后生效范围为 `密钥白名单 ∩ 访问范围规则`，规则仍被绑定时禁止删除，指向未知规则时严格拒绝（fail-closed）。

### 4.2 远程服务器 MCP 工具接入

- 宿主将在线且当前访问范围允许的远程服务器自有 MCP 工具经 `ctx.peers` 传给本机 `mcp-hub`，每个远程服务器在 `MCP 服务` 二维分配矩阵中作为受控来源（`peer:<peer_id>`，**默认未分配不可见**）。
- 工具名默认保留原名（避免多余前缀干扰模型选工具），仅在与本机工具或其他可见服务器同名冲突时自动加 `<server_alias>__<tool>` 消歧；单台服务器离线仅隔离其贡献的工具，不阻塞本机与其他服务器。

---

## 5. 桌面端工作区交互与管理接口

### 5.1 顶栏工作区切换与一键配对（对齐 [02-layout.md §2.1](02-layout.md)）

- **常驻顶栏 `本机 ▾ / 🌐 远程服务器 ▾` 与配对自动推导**：点击展开服务器列表及 `+ 连接远程服务器…` 入口；[`crates/zenpie-desktop/src/federation/uri.rs`](../../crates/zenpie-desktop/src/federation/uri.rs) 支持从日志框或剪贴板自动提取 `zenpie://connect?...`（或 `zenpie://pair?...`）配对串，也支持手输 `http(s)://host[:port]` 或裸 IP / Tailscale / 局域网主机名，自动推导 `:3626` 管理端口、`:3625` 推理端口（HTTPS 反代保留无端口 URL）与 `NetworkZone`。勾选「允许本机直接转发」且配对串未附带 `api_key` 时，桌面端经已验证的管理接口自动在对端签发本机专用转发密钥 `desktop-local-forwarding`（[`crates/zenpie-desktop/src/session/remote.rs`](../../crates/zenpie-desktop/src/session/remote.rs)）。
- **远程工作区直管（供应商 / 模型 / 技能 / Agent 规则与策略）**：切入可管理远程服务器后，桌面端工作台管理客户端与 SSE 流直接指向对端，支持透明管理对端的 **模型供应商与密钥池**、**模型开关与策略**（`model_visibility`、`model_policy`）、**路由与转发**、**插件与 MCP 服务**，以及通过 [`crates/zenpie-gateway/src/gateway/remote_agent.rs`](../../crates/zenpie-gateway/src/gateway/remote_agent.rs) 直管远程受管技能（`/api/v1/skills*`）、全局 `AGENTS.md` 规则（`/api/v1/agent-rules`）与 Agent 同步策略（`/api/v1/agent-policies`）；切回本机或高风险确认弹窗显式标明目标服务器名称、地址与 `instance_id`。
- **本机原生文件硬锁与只读降级**：管理远程服务器期间，严格锁定本机电脑 `~/.claude` / `~/.codex` 等 AI 工具原生配置文件写入（仅编辑远程受管规则与策略），并清晰区分本机专属落盘操作；仅配置调用密钥而无管理密钥的服务器自动降级为只读模式。

### 5.2 管理接口与模块职责

管理接口（`:3626`，定义见 [`crates/zenpie-api/src/lib.rs`](../../crates/zenpie-api/src/lib.rs)）提供 `GET/POST /api/v1/peers`、`PUT/DELETE /api/v1/peers/{id}`、`POST /api/v1/peers/{id}/probe`、`/api/v1/zone-profiles*`、`/api/v1/skills*`、`GET/PUT /api/v1/agent-rules`、`GET/PUT /api/v1/agent-policies`、`GET /api/v1/requests` 及 SSE `peer.state_changed` / `peer.catalog_changed`：

| 模块 | 职责边界 |
| --- | --- |
| `zenpie-api` / `zenpie-core` | 远程服务器契约、追踪头常量、`instance_id` / `zone` / `peers` 配置与 `enc:v1:` 调用密钥加密 |
| `zenpie-gateway` / `zenpie` | 首启配对码生成、`zenpie key` CLI、`/v1/federation/catalog`、健康探活、单跳零拷贝流式转发与防环门禁 |
| `zenpie-desktop`（含 `client`） | 多服务器 `AdminClient` 与 SSE 连接管理（[`crates/zenpie-desktop/src/client.rs`](../../crates/zenpie-desktop/src/client.rs)）、系统钥匙串管理密钥存取（[`crates/zenpie-desktop/src/federation.rs`](../../crates/zenpie-desktop/src/federation.rs)）、顶栏工作区切换与一键配对面板 |
| `router-core` / `mcp-hub` | `target = "peer"` 路线编排、模型别名、跨范围备用开关与远程服务器 MCP 工具矩阵 |

---

## 6. 端到端验收锚点

由 [`tests/e2e/tests/daemon_federation.rs`](../../tests/e2e/tests/daemon_federation.rs) 完整覆盖（单机随机端口拉起多个平等 `zenpie serve` 实例，零公网依赖）：

- **`E2E-FED-001..004`**：`A ↔ B` 双向关联与单跳流式调用、`A → B → C` 二次转发 `508` 拦截与防自连/防重试风暴、局域网离线 `0 ms` 快速失败且严禁向公网静默外泄、调用密钥与管理密钥物理隔离及按工具权限交集收窄。
- **`E2E-FED-005..008`**：桌面端直连远程服务器透明管理与只读降级、远程服务器 MCP 二维矩阵分配与离线隔离、访问范围规则联动收窄，以及基于 `X-Zenpie-Request-Id` 的跨服务器请求链路串联。
