# zenpie 本地优先持久化与多层缓存架构规范

> 状态：草案 v1（2026-12-08）。
> 配套文档：总体架构见 [01-architecture.md](01-architecture.md)，桌面端布局见 [02-layout.md](02-layout.md)，插件 ABI 与加载器见 [03-plugin-abi.md](03-plugin-abi.md)，CI/CD 发版与 OTA 见 [04-cicd-ota.md](04-cicd-ota.md)，插件索引自发现与更新决策见 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)，端到端测试规范见 [06-e2e-testing.md](06-e2e-testing.md)，WebSearch 规范见 [07-websearch.md](07-websearch.md)，多实例对等联邦规范见 [08-multi-instance-federation.md](08-multi-instance-federation.md)，MCP Hub 规范见 [09-mcp-hub.md](09-mcp-hub.md)，Skills Hub 规范见 [10-skills-hub.md](10-skills-hub.md)，中间件与观察者管线见 [12-middleware-and-observer.md](12-middleware-and-observer.md)，跨设备同步规范见 [13-cross-device-sync.md](13-cross-device-sync.md)。
> 适用范围：定义 ZenPie 全栈（`zenpied`、`zenpie-agent`、`zenpie-desktop`）的**本地优先（Local-First）持久化分层、`~/.zenpie/` 统一目录布局与单写者边界、多层缓存与 Stale-While-Revalidate（SWR）异步刷新机制、启动与插件中心零网络阻塞规范、崩溃自愈与 E2E 验收锚点**。

---

## 1. 问题根源、反模式剖析与核心原则

### 1.1 为什么必须把“持久化与缓存”独立定为架构红线

在早期实现与既有分散文档中，持久化与缓存规则没有统一收口，导致三个非常直观的体验与工程缺陷：

| 现存反模式 | 用户可感知的问题 | 架构根因 |
| --- | --- | --- |
| **1. 打开插件中心先阻塞拉外网，藏起本地已装插件** | 每次打开软件、切到「插件中心」或装删插件后，明明本地已经装好一堆插件，界面却先卡在「正在加载插件索引…」，弱网/断网时最长白等 30 秒才看到东西 | 把**本地已安装插件清单**与**远端 `registry.json` 发现 + 双宿主更新检查**捆成一个串行请求；`fetch_index` 哪怕本地早有缓存也无条件先发外网请求，且网关 `discover` + 网关 `check_updates` + 本机 `zenpie-agent` `check_updates` 连续打 3 次网 |
| **2. 高频运行态与界面偏好纯内存驻留，重启即失忆** | 关掉再开桌面端后，主题/窗口尺寸/上次页签重置、Agent 最近一次同步快照丢失、历史日志随内存清零、预览暂存包消失、已限流冷却中的 Key 重启立刻再撞限流 | 缺少统一的状态分层规范；桌面端无 `desktop.json`，网关日志只进内存 `MemorySink`，Agent 同步记录与暂存包仅存进程内存 |
| **3. 缓存与真源混放、缺乏复用与防风暴机制** | 清缓存后所有老插件重新弹“新上架”；重复预览/重装同一个包反复从 GitHub 下载；收到插件 SSE 事件时桌面端再次全量拉网，形成请求风暴；旧代码三平台路径仍散落在系统深层目录 | `last_seen_ids` 混在可丢弃缓存文件里；缺少内容寻址包缓存与 `(mtime, size)` 本地扫描快检；读缓存接口与远端同步接口未分离 |

### 1.2 五条架构铁律（对齐 [PRODUCT.md](../../PRODUCT.md) 与 [01-architecture.md](01-architecture.md)）

1. **本地优先、首帧零网络阻塞（Local-First, Zero-Network First Paint）**：桌面端冷启动、切页或打开「插件中心」「总览」「MCP」「Skills」「Agent 接入」时，**必须第一时间从本地磁盘与持久缓存渲染全部已安装插件、槽位状态、偏好与上次同步快照**。任何外网请求（插件 `registry.json`、MCP 黄页、`skills.sh`、OTA Release、远端节点探活）一律在首帧后后台异步执行，**绝对禁止用远端索引拉取挡住本地已有插件的展示**。
2. **本地资产与远端索引彻底解耦（Split Local Inventory vs Remote Sync）**：本机已安装插件清单、独占槽位状态与本地设置属于**纯本地确定性状态**，永不依赖外网；远端仓库目录与更新比对属于**可缓存、可延迟、可离线回退的异步视图**。两者在数据结构、管理面 API、桌面端状态通道和 SSE 事件上严格拆开。
3. **缓存先行 + SWR 后台刷新（Cache-First & Stale-While-Revalidate）**：所有外部索引与只读元数据都在本地持久缓存。打开界面默认**秒读本地缓存**并标注“上次同步时间”；缓存处于 `fresh_ttl` 内**零网络请求**；过期或用户主动点击「刷新」时走 **Single-Flight 同源去重 + `ETag` / `If-None-Match` 增量刷新**，双宿主（`zenpied` 与 `zenpie-agent`）共享同一份索引缓存，彻底杜绝重复打网。
4. **纯 Rust 零 C、无 SQLite、人类可读原子落盘（Zero-C, Atomic, Auditable）**：坚守 D6 零 C 红线（[ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)），不引入 `libsqlite3-sys` 或重型嵌入式数据库；全部持久文件采用纯 Rust 原子落盘（同目录临时文件 + `fsync` + 原子 `rename`），配置与元数据用带 `schema_version` 的 JSON/TOML，结构化日志用按日滚动 JSONL，敏感凭据统一经纯 Rust `aes-gcm` + `hkdf`（`enc:v1:`）加密。
5. **真源、运行态、缓存严格分目录，单进程单写者**：`config/` 与 `data/` 为用户持久真源，永不自动清空；`state/` 存放可恢复运行态与已读基线；`cache/` 任意文件被外部删除都可平滑重建而不丢配置、凭据或已读状态；每个文件明确唯一写入进程，彻底消除跨进程写竞争。

---

## 2. `~/.zenpie/` 统一目录布局与单写者边界

### 2.1 三平台统一根目录与多实例隔离

- **默认根目录**：macOS / Linux 为 **`~/.zenpie/`**，Windows 为 **`%USERPROFILE%\.zenpie\`**（落盘前经 `dunce` 剥离 `\\?\` 前缀），Unix 下根目录与敏感子目录权限收紧为 `0700`、含凭据文件收紧为 `0600`。
- **环境变量覆写**：设置 `ZENPIE_HOME=<dir>` 时，全部 6 个子目录整体收拢到该目录下（用于便携模式、容器部署与 E2E 隔离）。
- **开发/多实例隔离**：传入实例名（如 `dev`）时落在 `<root>/dev/` 下，与正式实例完全隔离。

```text
~/.zenpie/
├── bin/                                 # [仅 Windows 自安装] zenpie-desktop.exe + zenpied.exe（04 规范 / ADR-0014）
├── config/                              # [真源] 用户偏好与外部源清单（纯明文配置，可备份迁移）
│   ├── desktop.json                     # 桌面端 UI 持久化（主题、窗口尺寸/位置、上次页面/页签、筛选态）
│   ├── network.toml                     # 本机网络代理配置（System/Custom/Direct，0600，硬排除出 Git 同步）
│   ├── AGENTS.md                        # 全局受管指令规则正文（可选；存在且非空时由桌面端同步注入各 Agent 规则区块）
│   ├── update-prefs.json                # OTA 自动检查/下载偏好、跳过版本
│   ├── plugin-sources.toml              # 插件索引订阅源清单（官方 + 社区集合仓）
│   ├── mcp-registries.toml              # MCP 黄页源开关与私有索引地址（09 规范）
│   ├── skills-registries.toml           # Skills 索引源配置（skills.sh + 团队私有，10 规范）
│   ├── peers.toml                       # 多实例对等联邦节点列表与安全域标签（08 规范）
│   └── sync.toml                        # 跨设备私有 Git 同步配置（默认禁用，13 规范）
├── data/                                # [真源] 核心业务配置、加密凭据、信任账本与已装资产
│   ├── gateway.json                     # zenpied 网关配置（Key 哈希、内置 Router/MCP 配置、active_plugins、plugin_settings、enc:v1: KeyPool、granted_hosts、net）
│   ├── trust-ledger.toml                # zenpied 网关插件信任账本（联合 SHA-256 + 授权快照）
│   ├── agent-trust-ledger.toml          # zenpie-agent 本机插件信任账本（与网关账本物理分离）
│   ├── agent-active.json                # zenpie-agent 本机启用插件集合
│   ├── agent-settings.json              # zenpie-agent 本机设置（Skills 三维分配与 POSIX 相对路径；严禁内联存 files 正文）
│   ├── desktop-agent-keys.json          # 桌面端按 Agent 复用的推理 API Key 索引（明文优先存系统安全存储，不可用时 0600 回退）
│   ├── plugin-state/<id>.json           # 已装插件来源绑定（source_id / repository / version / tag / pinned）
│   ├── plugins/<id>/                    # 已安装插件平铺目录（<id>/data/ 为插件隔离存储，升级原样保留）
│   ├── plugins/.rollback/<id>/<ver>/    # 插件上一稳定版本回退快照（单插件仅保留最近 1 份）
│   ├── skills/<skill-id>/               # 远端锁入受管技能真源（origin = "remote"，对应 skills-lock.json）
│   ├── skills/local/<skill-id>/         # 用户自建/本机私有技能真源（origin = "local"，防远端安装覆写）
│   ├── skills-lock.json                 # 技能来源 commit SHA、目录 SHA-256 与各 Agent 映射锁
│   ├── agent-snapshots/<snap-id>/       # Agent 原生配置落盘前备份快照与还原清单
│   ├── sync-repo/                       # 跨设备同步私有 Git 本地工作副本（由 run/sync.lock 独占，13 规范）
│   ├── models/<model-id>/<revision>/    # 本机识别模型文件（用户确认后下载，固定 SHA-256，见 local-detect-scope 规范）
│   └── update/                          # OTA 已验证待替换双二进制暂存与启动对账状态（04 规范）
├── state/                               # [可恢复运行态] 重启连续性状态（删后可重建，不影响核心资产）
│   ├── loading-probe.json               # Stage 7 单插件初始化崩溃探针与 3次/60s Safe Mode 记录
│   ├── discovery-seen.json              # 各订阅源 last_seen_ids 已读基线（独立于 cache/，清缓存不重弹“新上架”）
│   ├── agent-sync-state.json            # 各 Agent 最近同步快照 ID、同步时间与落盘漂移基线
│   ├── sync-state.json                  # 跨设备同步基线 commit、三方哈希与待解冲突账本（13 规范）
│   ├── keypool-health.json              # KeyPool 冷却截止时间（Unix ms）与 401/403 失效标记
│   └── staged/<id>/                     # 待用户确认的安装/更新暂存元数据（附 24h TTL，支持跨重启继续确认）
├── cache/                               # [可丢弃加速缓存] 随时可清空重建，永不存用户真源或密文
│   ├── scan-index.json                  # 本地已装插件元数据与 (mtime, size) 联合哈希快检索引
│   ├── discovery/<source-id>.json       # 共享插件 registry.json 正文、revision、ETag、fetched_at、rate_limit_until
│   ├── discovery/update-summary.json    # 双宿主最近一次更新比对汇总快照（秒显更新徽标）
│   ├── packages/<sha256>.zenpie-plugin  # 内容寻址插件归档缓存（LRU + 256 MiB 上限，免重复下载）
│   ├── mcp-registries/<key>.json        # Official MCP Registry / 社区黄页搜索与 server.json 缓存
│   ├── skills-registries/<key>.json     # skills.sh / 自定义技能目录缓存
│   ├── ota-latest.json                  # GitHub Releases 最新版本 ETag/TTL 缓存（schema_version = 2，含预发布列表标记）
│   ├── federation/<peer-id>.json        # 对等节点只读能力目录缓存（断线置灰可读，08 规范）
│   └── dylib/<id>-<sha256>-<gen>.*      # rust-dylib 独立 inode 运行副本缓存（03 规范）
├── logs/                                # [可轮转日志] 按日滚动脱敏运行日志与结构化审计日志
│   ├── zenpied-runtime.YYYY-MM-DD.log   # zenpied 进程按日滚动日志（无 ANSI，保留最近 7 个文件）
│   ├── zenpie-desktop.YYYY-MM-DD.log    # 桌面端与 zenpie-agent 按日滚动日志（无 ANSI，保留最近 7 个文件）
│   └── zenpied-YYYY-MM-DD.jsonl         # 网关结构化请求/审计 JSONL 日志（供用量与日志视图回填）
└── run/                                 # [临时运行期] 退出即清理，权限 0700
    ├── zenpied.sock / lock              # 本机 IPC 套接字与单实例锁
    ├── zenpied.pid                      # 守护进程 PID 与动态端口信息
    ├── sync.lock                        # 跨设备同步协调器独占文件锁（13 规范）
    └── empty-hooks/                     # 只读空目录，用于 git -c core.hooksPath 防钩子 RCE
```

### 2.2 单写者归属矩阵（消除跨进程锁争抢）

原则：**任何磁盘文件同一时刻只允许 1 个进程写入**；跨进程共享信息通过“单写者原子 `rename` + 其他进程只读”或经本机管理面 IPC 委托完成。

| 目录 / 文件 | 唯一写者 | 读取者 | 含密文 / 权限 | 清空后影响 |
| --- | --- | --- | --- | --- |
| `config/desktop.json`、`config/update-prefs.json`、`config/network.toml`、`config/AGENTS.md` | `desktop`（`network.toml` 原子 `0600` 写入；`AGENTS.md` 也可由用户直接编辑） | `desktop`、`zenpied`（只读 `network.toml`） | `network.toml` 含代理配置 / `0600`（硬排除出 Git 同步） | 重置桌面外观、代理回退系统默认，或不再注入全局规则区块 |
| `data/desktop-agent-keys.json` | `desktop` | `desktop` | 明文优先系统安全存储，回退 `0600` 文件 | 下次同步 Agent 时重新签发绑定该 Agent 的网关 Key |
| `config/plugin-sources.toml`、`config/peers.toml` | `zenpied` | `zenpied`、`zenpie-agent`、`desktop` | 否 / 常规 | 恢复仅官方源 / 无远端节点 |
| `data/gateway.json`、`data/trust-ledger.toml` | `zenpied` | `zenpied` | **是（`enc:v1:`） / `0600`** | **用户核心真源，严禁自动清理** |
| `data/agent-trust-ledger.toml`、`data/agent-active.json`、`data/agent-settings.json`、`data/skills*` | `zenpie-agent` | `zenpie-agent`（`zenpied` 仅经本机 IPC 只读 Skills 索引） | 否 / `0600` | **用户核心真源，严禁自动清理** |
| `data/plugin-state/<id>.json` | 对应归属宿主（网关槽位由 `zenpied`，本机槽位由 `zenpie-agent`） | 双宿主只读 | 否 / 常规 | **用户核心真源**，按插件 ID 天然分区无冲突 |
| `state/discovery-seen.json`、`state/agent-sync-state.json` | `desktop` / `zenpie-agent` | `desktop`、`zenpie-agent` | 否 / 常规 | 丢失已读提示或上次同步记录展示，不损实际配置 |
| `state/loading-probe.json`、`state/keypool-health.json` | `zenpied` | `zenpied` | 否 / 常规 | 恢复初始探针与健康态 |
| `cache/discovery/<source-id>.json` | **`zenpied` 统一主写**（无头网关未启动时由 `zenpie-agent` 兜底原子写） | `zenpied`、`zenpie-agent`、`desktop` | 否 / 常规 | 下次联网自动重建，本地已装插件管理完全不受影响 |
| `cache/scan-index.json`、`cache/packages/*`、`cache/*-registries/*` | 各自对应宿主原子写 | 各自宿主 | 否 / 常规 | 随时可一键清空，仅短暂丧失加速效果 |
| `config/sync.toml`、`data/sync-repo/`、`state/sync-state.json` | 持有 `run/sync.lock` 的同步协调器（桌面端或无头 `zenpied sync`） | `desktop`、`zenpied` | `secrets.enc.json` 为 `enc:sync:v1:` 密文 / `0600` | 重置同步工作副本，不影响本机已落地配置 |
| `data/models/<model-id>/<revision>/` | `zenpied`（先写同目录临时目录，逐个文件核对 SHA-256 后原子改名） | `zenpied`（加载前复算 SHA-256） | 否 / 常规 | 本机识别模型不可用，脱敏退回只用规则，直到用户再次确认下载；不计入 `cache/` 的容量上限，「清理缓存」不删除它（[local-detect-scope.md §6](../specs/local-detect-scope.md)） |
| `logs/*.log`、`logs/*.jsonl` | 各自进程追加写（`zenpied-runtime.*` / `zenpie-desktop.*` / `zenpied-*.jsonl`） | `zenpied`、`desktop`（经 `list_log_files` / `read_log_tail` 路径收束只读） | 强制脱敏、无 ANSI / `0600` | 仅清理历史诊断记录 |

---

## 3. 持久化分层清册：什么必须落盘与何时落盘

### 3.1 桌面端 UI 状态持久化（`config/desktop.json`）

桌面端关闭重启后应无缝衔接上次工作状态，而非回到空白初始态：

- **必持久化字段（`schema_version = 1`）**：
  - `theme`：`light` | `dark` | `system`；
  - `window`：`{ x, y, width, height, maximized }`（恢复前必须按当前多屏显示器边界钳制，防止外接屏拔掉后窗口飞出可视区）；
  - `sidebar_collapsed`：宽屏手动折叠偏好；
  - `last_page`：上次停留的一级页面（若指向已停用的动态能力插件则优雅回退到 `Overview`）；
  - `plugin_center_tab`：插件中心上次停留子页（**首次默认值必须是「全部已安装」或「独占能力槽位」，绝不默认进纯远端空白拉取页**）；
  - `last_scope`：多实例联邦视图下的上次作用域（本机 / 联邦视图 / 指定节点）；
  - `selections`：各 `MasterDetail` 页面上次选中的条目 ID 与筛选分段（`全部 | 静态 | 动态`）。
- **写盘时机**：窗口拖动/缩放经 **`300 ms` 去抖（debounce）** 异步写盘；主题、页签、筛选切换立即投递后台写盘任务；正常退出前执行一次同步 flush，保证零丢失且不阻塞 UI 主线程渲染帧。

### 3.2 运行态连续性持久化（`state/`）

解决“业务真源已经落盘，但高频运行态一重启全忘”的问题：

1. **Agent 同步状态索引（`state/agent-sync-state.json`）**：每次 `zenpie-agent` 完成 `Plan-Only` 落盘或回滚，原子更新该 Agent 的 `last_snapshot_id`、`last_synced_at`、`managed_files_sha256` 与 `drift_detected`。重启桌面端时立即呈现每个 Agent 的真实同步状态与一键回滚入口，不再回退为 `None`。
2. **插件已读基线（`state/discovery-seen.json`）**：记录每个订阅源用户已浏览过的 `plugin_id` 集合。从 `cache/discovery/` 中彻底剥离出来后，即使用户点击「清理缓存」，已看过的官方/社区插件也不会再次全部冒出 `新上架` 提示。
3. **KeyPool 冷却与失效状态（`state/keypool-health.json`）**：当某把 Key 触发上游 `429 Retry-After` 冷却或 `401/403` 永久失效时，将 `(plugin_id, pool_id, key_id, status, cooldown_until_unix_ms)` 经 `1 s` 防抖合并写入状态文件（**绝不记录任何明文 Key**）。守护进程重启后跳过已过期记录、继续遵守未到期冷却与失效标记，防止频繁重启反复撞击上游限流。
4. **待确认暂存包（`state/staged/<id>/`）**：预览安装/更新下载并校验通过的暂存包元数据与解压路径落盘登记（默认保留 `24 小时`），重启后若用户仍有未完成审阅可继续核对，超时或启动自检发现残余时自动清理。

### 3.3 按日滚动运行日志与结构化审计日志（`logs/`）

- **统一滚动文件日志（[`crates/zenpie-x/src/logging.rs`](../../crates/zenpie-x/src/logging.rs)）**：`zenpied` 与 `zenpie-desktop` 启动时通过纯 Rust `tracing-appender` 非阻塞写入 `~/.zenpie/logs/<prefix>.YYYY-MM-DD.log`（前缀分别为 `zenpied-runtime` 与 `zenpie-desktop`，关闭 ANSI 转义，自动桥接 `log::*` 与 `tracing::*`，级别由 `ZENPIE_LOG` 控制且默认 `info`，默认保留最近 `7` 个文件），确保 Windows `WINDOWS_GUI` 子系统不会丢弃诊断输出。设置页查看日志通过 `list_log_files` 与带规范路径收束（拒绝符号链接和目录穿越）的 `read_log_tail` 读取。
- **结构化请求与审计 JSONL**：`zenpied` 保留内存环形缓冲（如最近 `500` 条）供实时 SSE 与「用量与日志」首屏瞬时读取，同时将脱敏审计事件落盘至 `~/.zenpie/logs/zenpied-YYYY-MM-DD.jsonl` 并在重启后回填，写入前经过凭据脱敏管线，绝不落盘任何 API Key、Admin Key 或 OAuth Token。

---

## 4. 多层缓存与「本地优先 / SWR」刷新引擎

这是彻底解决**“打开插件很慢、先不显示本地已有插件却急着去网上拉索引”**的核心机制。

### 4.1 强制执行路径对比（彻底禁止阻塞本地视图）

```text
❌ 既有反模式（严禁）：
  打开桌面端 / 插件中心
    ──▶ 同步串行 admin.discover()       [打外网，最长卡 30s]
    ──▶ 同步串行 admin.check_updates()  [第二次打外网]
    ──▶ 同步串行 agent.check_updates()  [第三次打外网]
    ──▶ 期间 UI 整体为 None，显示「正在加载插件索引…」，本地已装插件完全被藏起！

✅ 本地优先 + SWR 强制架构（必须实现）：
  Phase 0：本地瞬时首帧（目标 < 16 ms，外网请求数 = 0）
    ├─ 读取 config/desktop.json ──▶ 立即恢复主题、窗口、上次页签
    ├─ 读取本地双宿主已装插件（命中 cache/scan-index.json）+ 独占槽位状态
    │     ──▶ 立刻完整渲染「已安装插件」与「独占能力槽位」（可立即启停/卸载/回滚）
    └─ 读取本地 cache/discovery/<source>.json + cache/discovery/update-summary.json
          ──▶ 立刻完整渲染「官方与社区仓库」缓存目录与上次更新徽标（标注“上次同步于 X 分钟前”）

  Phase 1：后台异步 SWR 校验（零阻塞，不清空已有视图）
    ├─ 判定各启用源：now - fetched_at < fresh_ttl (30 min) && !force?
    │    ├─ 是（Fresh） ──▶ 零网络请求，直接结束
    │    └─ 否（Stale / 用户手动点「刷新」）
    │          ──▶ 按 source_id 进入 Single-Flight 合并（同源同时最多 1 个在途 HTTP 请求）
    │          ──▶ 携带 If-None-Match (ETag) 发条件请求（连接超时 5s，总超时 10s）
    │          ├─ 304 Not Modified ──▶ 仅原子刷新 fetched_at，零正文解析、零列表重绘
    │          ├─ 200 OK ──▶ 校验 Schema/仓库一致性 → 原子落盘 cache/discovery/<source>.json
    │          │             ──▶ 双宿主纯本地重算 update-summary（< 1 ms）
    │          │             ──▶ 推送 SSE `plugin.catalog_updated`（仅增量更新目录与更新计数）
    │          └─ 超时 / 断网 / 403/429 限流
    │                ──▶ 写入 rate_limit_until，保留全部本地缓存视图可用
    │                ──▶ 仅在仓库标签右上角素净展示「离线缓存 · 上次同步于 …」
```

### 4.2 四层本地缓存策略与 TTL 矩阵

| 层级与缓存对象 | 磁盘路径 | Fresh TTL（免打网期） | 离线 / Stale 行为 | 一致性与安全校验 | 容量与淘汰策略 |
| --- | --- | --- | --- | --- | --- |
| **L1 本地插件扫描快检缓存** | `cache/scan-index.json` | 持久有效（文件未变） | 100% 本地可用 | 记录每个插件目录下受哈希文件清单的 `(rel_path, size, mtime_ns)` 与上次 `combined_sha256`；任一文件元信息变化立即全量重算；**Stage 2 首次确认、权限审批与激活前强制做真字节哈希复核，绝不因快检削弱安全门禁** | 自动移除已卸载插件条目 |
| **L2 插件仓库索引缓存** | `cache/discovery/<source-id>.json` | **30 分钟**（手动刷新可绕过） | **永久离线可读**，显示上次同步时间 | `ETag` + `revision` + `repository` 绑定核验；JSON 解析失败静默删除重建 | 每订阅源 1 份，删源即删 |
| **L2 双宿主更新比对快照** | `cache/discovery/update-summary.json` | 输入指纹一致即直接复用 | 纯本地 `< 1 ms` 随时重算 | 输入指纹 = `hash(本地双宿主已装插件版本集 + 各源 revision)` | 仅 1 份 |
| **L2 MCP 黄页 & Skills 索引缓存** | `cache/mcp-registries/`、`cache/skills-registries/` | 搜索结果 **15 分钟**；详情元数据 **60 分钟** | 离线直接展示缓存列表并标注同步时间 | `ETag` + 归一化查询键（`source + transport + query`） | 每目录上限 `32 MiB`，LRU 淘汰 |
| **L2 OTA Release 检查缓存** | `cache/ota-latest.json` | **6 小时**（手动「检查更新」绕过） | 离线保留上次检查结果 | `schema_version = 2`（含 `is_list` 预发布标记）+ `ETag` / `If-None-Match`，自动失效旧版 `not_found` 缓存 | 仅 1 份 |
| **L2 对等联邦节点能力缓存** | `cache/federation/<peer-id>.json` | 按远端 `revision` + SSE 驱动 | 断线置灰只读（[08-multi-instance-federation.md](08-multi-instance-federation.md)） | 远端 `revision` 与 `instance_id` 校验 | 每已配置节点 1 份 |
| **L3 内容寻址插件归档缓存** | `cache/packages/<sha256>.zenpie-plugin` | **永久有效**（内容不可变） | 离线重装/切换已下载过的版本秒装 | **命中前强制复算本地文件 SHA-256 == `<sha256>`**；不匹配立即删除并回退重新下载 | 默认上限 **`256 MiB`**，LRU 自动清理（优先清理 14 天未访问归档） |

### 4.3 接口解耦与四大防风暴硬规则

1. **读路径与刷新路径硬拆分（API 与内部方法契约）**：
   - **纯本地秒读接口（严禁发起任何外网请求）**：
     - `GET /api/v1/plugins`：返回网关已安装插件与运行态（`< 1 ms`）；
     - `GET /api/v1/plugins/catalog`：只读本地 `cache/discovery/*.json` 与 `state/discovery-seen.json`，结合双宿主已装清单返回目录与 `last_synced_at`、`stale` 标记；
     - `GET /api/v1/plugins/updates`：只基于本地已装插件与本地缓存索引做纯内存 SemVer / 兼容比对。
   - **显式异步同步接口（独立触发，不阻塞本地列表）**：
     - `POST /api/v1/plugins/sync`（载荷 `{ "source": Option<String>, "force": bool }`）：仅对已过期（或 `force = true`）的源并发执行 Single-Flight `ETag` 刷新，写入共享缓存并广播 SSE `plugin.index_refreshed`。
   - **兼容旧端点语义升级**：既有 `POST /api/v1/plugins/discover` 与 `POST /api/v1/plugins/check-updates` 增加可选 `cache_mode`（`"cache_only"` | `"swr"` | `"force_refresh"`），桌面端默认优先走纯本地读 + 后台 `sync`，**不再将本地已装列表绑死在网络拉取之上**。
2. **双宿主共享同一份索引缓存（3 次外网降为 0 或 1 次）**：
   - `zenpied` 与 `zenpie-agent` 共同指向 `~/.zenpie/cache/discovery/<source-id>.json`。
   - 刷新周期内统一由主写者拉取一次 `registry.json` 并原子落盘；`zenpie-agent` 的本机插件（`skills` / `agent.*`）更新检查直接读共享缓存做纯本地比对，**绝不各自重复请求同一个 GitHub URL**。
3. **彻底根除 SSE 回流请求风暴**：
   - 桌面端收到 `plugin.state_changed`、`plugin.index_refreshed`、`plugin.updates_checked`、`plugin.updated` 等 SSE 事件时，**只调用纯本地只读快照接口刷新内存与画面**，严禁在 SSE 回调里反向调用带外网请求的 `discover` / `check_updates`。
   - 桌面端状态模型将 `local_plugins`（本地已装 + 独占槽位，瞬时就绪）与 `remote_catalog`（远端目录 + 同步状态 + `last_synced_at`）**拆成两个独立状态槽**，二者互不等待、互不覆盖。
4. **冷启动后台任务延后解耦**：
   - 桌面端 `session` 线程建立本机连接后，**先立即推送本地总览、已安装插件、独占槽位、Agent 列表与缓存目录**进入主事件循环；
   - OTA 自动检查、过期索引 SWR 刷新、远端 Peer 探活统一交给独立 `tokio::spawn` 任务在首帧就绪后（如延迟 `1.5 s`）后台并行运行，**严禁在进入事件循环前同步 `await` 任何外网请求**。

---

## 5. 桌面端交互对齐与空状态约束

与 [02-layout.md §4.3 / §6](02-layout.md) 及 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md) 保持严格一致：

1. **打开「插件中心」的确定性体验**：
   - **有本地已装插件时**：无论联网、弱网还是完全离线，进入「插件中心」**第一帧即完整显示全部已安装插件、版本号、所属宿主、运行态与启停/卸载/回退按钮**，绝不允许出现「正在加载插件索引…」把本地插件挡住。
   - **切到「官方与社区仓库」标签页时**：
     - 已有本地缓存 → 立即渲染完整目录卡片，右上角素净显示 `上次同步：3 分钟前` 与手动按钮 `刷新`；若正在后台 SWR 校验，仅把按钮文案轻切换为 `刷新中…`，原有列表保持完全可浏览、可筛选、可点击安装；
     - 全新安装尚无任何本地缓存 → 仅在「官方与社区仓库」列表区域内显示单行轻提示与非阻塞拉取态（同时保留顶栏粘贴 GitHub URL / 本地目录路径直接安装的入口），此时切回「全部已安装」或「独占能力槽位」依然 100% 即时响应。
2. **「MCP 黄页」与「Skills 目录」同步遵循缓存优先**：
   - 打开 `MCP` 新增抽屉或 `Skills` 新增抽屉时，优先立即可搜本地已缓存的热门目录与上次查询结果，关键词输入经 `250 ms` 去抖后按需请求外网，返回后增量合并并写回对应 `cache/*-registries/`（与 [09-mcp-hub.md §3.1](09-mcp-hub.md)、[10-skills-hub.md §3.1](10-skills-hub.md) 对齐）。
3. **设置页提供可视化「存储与缓存管理」**：
   - 在「设置 → 存储与缓存」清晰列出 `~/.zenpie/` 目录路径（支持一键在系统文件管理器中打开）、真源体积与缓存体积（`cache/` + `logs/`），提供素净按钮 **`清理缓存`**——点击后仅清空 `cache/` 下可重建文件，**严格保留 `config/`、`data/` 与 `state/discovery-seen.json`**，并立即展示释放空间。本机识别模型（`data/models/`）单独列出占用空间和删除按钮。

---

## 6. 原子落盘、损坏分级自愈与历史目录迁移

### 6.1 三平台原子写盘协议（`zenpie-x::atomic_write`）

所有 JSON / TOML 持久化文件必须经同一纯 Rust 原子写原语落盘，杜绝进程崩溃或断电产生半截文件：

1. 在**目标文件同目录**创建随机后缀临时文件（确保与目标在同一文件系统/挂载点，保证 `rename` 原子性）；
2. 写入完整字节并调用 `File::sync_data()`；
3. Unix 上敏感文件在 `rename` 前收紧权限为 `0600`；
4. 执行原子替换：Unix 直接 `rename` + 父目录 `fsync`；Windows 使用带 `FILE_SHARE_DELETE` 的替换并在遇到防病毒/索引器瞬时文件锁（`ERROR_ACCESS_DENIED` / `ERROR_SHARING_VIOLATION`）时进行短指数退避重试（如 `10 ms → 30 ms → 80 ms`，最多 5 次）。

### 6.2 分级损坏自愈策略（安全与可用性平衡）

| 目录分类 | 文件损坏或版本不兼容时的处理策略 | 理由 |
| --- | --- | --- |
| **`data/` 安全真源**（`gateway.json`、`*trust-ledger.toml`、`skills-lock.json`） | **严格 Fail-Closed**：拒绝静默重置，报错并指出具体文件路径与原因，引导从备份恢复或显式修复 | 防止凭据密文损坏或信任账本被篡改时静默降级绕过安全审批 |
| **`config/` 与 `state/` 偏好与运行态**（`desktop.json`、`discovery-seen.json`、`agent-sync-state.json`、`keypool-health.json`） | **安全回退 + 留证备份**：将坏文件原子重命名为 `<name>.corrupt.<unix_ts>`，以安全默认值继续启动，并在界面/日志温和提示 | 界面偏好或状态缓存损坏绝不应把整个应用卡死无法打开 |
| **`cache/` 可丢弃缓存**（`discovery/*.json`、`scan-index.json`、`packages/*.zenpie-plugin`、`*-registries/*`） | **静默丢弃并按需重建**：直接删除损坏缓存条目并走正常回源/重算路径，零弹窗打扰 | 缓存本就非真源，删除重建是零风险自愈 |

### 6.3 历史平台分散目录向 `~/.zenpie/` 的平滑迁移

针对早期开发版本曾使用操作系统分散目录（macOS `~/Library/Application Support/ZenPie`、Windows `%LOCALAPPDATA%\ZenPie`、Linux `$XDG_DATA_HOME/zenpie`）的升级用户，定义无损一次性迁移规则：

1. **触发条件**：未显式设置 `ZENPIE_HOME`，目标 `~/.zenpie/data/` 尚不存在，且检测到旧平台数据目录存在有效 `gateway.json` 或 `plugins/`；
2. **安全复制而非破坏性移动**：以只读方式将旧目录中的 `data/`、`plugin-sources.toml`、`trust-ledger.toml` 复制并按新布局整理写入 `~/.zenpie/`，校验关键文件完整后在 `~/.zenpie/state/migrated-from.json` 记录源路径与时间；
3. **保留旧目录只读兜底**：迁移完成后**绝不自动删除旧目录**，仅在启动日志记录迁移摘要，待用户确认运行正常后可自行清理。

---

## 7. 性能预算（SLO）与存储上限

| 观测指标 | 硬性目标预算 | 验证方式 |
| --- | --- | --- |
| 打开「插件中心」呈现本地已装插件与独占槽位 | **`< 16 ms`（p95）** | 纯本地读内存/磁盘缓存，零外网调用 |
| 桌面端冷启动至首帧可见已装插件、Agent 状态与上次缓存目录 | **`< 150 ms`（p95）** | 启动期不阻塞等待 OTA / 远端索引 / Peer 探活 |
| `scan-index.json` 命中时复检 10 个本地插件目录 | **`< 5 ms`（p95）** | `(mtime, size)` 快检路径；变动目录即时回退全量 SHA-256 |
| 缓存 Fresh 期（30 min 内）反复打开插件中心 / 切页触发的外网请求数 | **`0 次`** | Fake Registry 请求计数断言 |
| 缓存过期后双宿主并发刷新单源触发的外网请求数 | **严格 `1 次`**（带 `If-None-Match`） | Single-Flight 合并 + 双宿主共享缓存 |
| 磁盘可丢弃空间总上限（`cache/` + `logs/`） | **默认 `<= 512 MiB`** | `packages/` 256 MiB + `logs/` 128 MiB + 元数据索引 128 MiB，超限自动 LRU 淘汰 |

---

## 8. E2E 验收锚点

纳入 [06-e2e-testing.md](06-e2e-testing.md) 体系（全部基于本地 `TempDir`、`ManualClock` 与进程内 Fake Registry，零外网依赖）：

| 锚点 | 所属层 | 验收重点 |
| --- | --- | --- |
| `E2E-PERSIST-001` | Layer B / C (`daemon` + `desktop`) | **本地优先零阻塞**：Fake Registry 故意挂起 5s 或直接拒绝连接时，打开插件中心与调用 `GET /api/v1/plugins`、`GET /api/v1/plugins/catalog` 在 `< 50 ms` 内完整返回全部本地已装插件与上次缓存目录，零白屏遮罩 |
| `E2E-PERSIST-002` | Layer B (`daemon`) | **Fresh TTL + Single-Flight + 零回流风暴**：缓存未过期时连续 5 次查询触发 `0` 次外网请求；过期后并发 5 路刷新仅发 `1` 次带 `If-None-Match` 请求；`304` 仅更新时间戳且 SSE 回推绝不二次触发外网请求 |
| `E2E-PERSIST-003` | Layer B / C (`daemon` + `desktop`) | **跨重启全量持久化**：重启 `zenpied` 与桌面端后，主题/窗口/页签（`desktop.json`）、Agent 最近同步快照（`agent-sync-state.json`）、已读基线（`discovery-seen.json`）、KeyPool 冷却态（`keypool-health.json`）、JSONL 日志与索引缓存全部完整恢复 |
| `E2E-PERSIST-004` | Layer A / B (`inproc` + `daemon`) | **扫描快检不降级安全门禁**：未改动插件命中 `scan-index.json` 毫秒级完成扫描；任意修改 `plugin.wasm` 或 `assets/` 字节（含恶意篡改）仍被全量 `digest_dir` 准确拦截为 `PendingConfirmation` |
| `E2E-PERSIST-005` | Layer A / B (`inproc` + `daemon`) | **内容寻址归档缓存与自愈**：同 SHA-256 `.zenpie-plugin` 二次预览/安装直接命中 `cache/packages/`（Fake Server 下载计数为 `0`）；人为破坏缓存包字节后自动剔除并重新安全下载校验 |
| `E2E-PERSIST-006` | Layer A / C (`inproc` + `desktop`) | **分级损坏自愈与清理缓存安全性**：损坏 `cache/` 静默重建；损坏 `config/desktop.json` 备份 `.corrupt` 并回退默认；损坏 `data/gateway.json` 密文严格 fail-closed；一键「清理缓存」后已装插件、凭据与 `discovery-seen.json` 零丢失 |
