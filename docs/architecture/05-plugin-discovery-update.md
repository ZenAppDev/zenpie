# zenpie 插件索引自发现与更新规范

> 状态：草案 v3（2026-12-08），配套总体架构见 [01-architecture.md](01-architecture.md)，桌面端布局见 [02-layout.md](02-layout.md)，插件 ABI 与加载器见 [03-plugin-abi.md](03-plugin-abi.md)，主仓 CI/CD 与 OTA 见 [04-cicd-ota.md](04-cicd-ota.md)，端到端测试规范见 [06-e2e-testing.md](06-e2e-testing.md)，WebSearch 规范见 [07-websearch.md](07-websearch.md)，多实例对等联邦规范见 [08-multi-instance-federation.md](08-multi-instance-federation.md)，MCP Hub 规范见 [09-mcp-hub.md](09-mcp-hub.md)，Skills Hub 规范见 [10-skills-hub.md](10-skills-hub.md)，本地优先持久化与多层缓存规范见 [11-persistence-and-caching.md](11-persistence-and-caching.md)。
> 适用范围：定义插件仓库索引（`registry.json`）的自动化生成与校验契约，以及 ZenPie 双宿主（`zenpied` + `zenpie-agent`）基于该索引完成**官方/订阅源新插件自发现**与**已安装插件版本更新、权限 Diff 审批、无感热重载及回滚**的完整机制。

---

## 1. 核心定位与设计边界

ZenPie 的微内核与插件物理分仓，插件生态不依赖中心化应用商店服务器，而是以**插件仓库自带的静态索引文件 `registry.json`（Index）**作为单一真源，完成两件核心工作：

1. **新插件自发现（New Plugin Discovery）**：当官方插件仓库 `ZenAppDev/zenpie-plugins`（或用户订阅的社区插件集合仓）上架新插件并刷新 `registry.json` 后，客户端下次刷新索引即可自动发现新上架插件并按槽位呈现，无需升级 ZenPie 本体，也无需手工粘贴 URL。
2. **已安装插件版本更新（Installed Plugin Update）**：将本机已安装插件清单与对应来源仓库的 `registry.json` 最新版本号比对，自动检出可升级版本，经兼容性预筛、包级与联合 SHA-256 校验、权限 Diff 人工确认后原子热更新。

同时严守六条产品与安全红线（对齐 [PRODUCT.md](../../PRODUCT.md)、[03-plugin-abi.md](03-plugin-abi.md) 与 [11-persistence-and-caching.md](11-persistence-and-caching.md)）：

- **本地优先、缓存先行，绝不阻塞本地插件展示**：本机已安装插件清单与独占槽位状态属于纯本地资产，打开插件中心或启动桌面端时必须第一帧立即可见；远端 `registry.json` 与更新比对默认秒读本地持久化缓存，后台走 Fresh TTL + Single-Flight + `ETag` 异步刷新（SWR），**严禁把本地已装插件挡在远端拉网之后**。

- **官方与社区零特权同权**：`ZenAppDev/zenpie-plugins` 只是默认预置的第一个索引订阅源，任何社区或团队仓库只要维护同格式 `registry.json`，加入订阅后即享有完全一致的新插件自发现与版本更新能力；官方源也可禁用或移除。
- **默认不越界与零遥测**：只读拉取公开 `registry.json`，不上传本机已安装插件清单、账号或设备指纹；发现的新插件仅在插件中心展示，**绝不自动下载或启用**。
- **变更即失效，永不静默提权**：任何插件更新都会导致联合 SHA-256 变更；宿主必须在 **Stage 0（零代码执行）** 解析新版 `plugin.toml` 并展示版本与权限 Diff，经用户明确确认后方可落盘激活。
- **双宿主统一核心**：网关槽位插件（`router` / `mcp` / `provider` / `middleware` / `observer`，运行于 `zenpied`；WebSearch 收归 `mcp`，见 [07-websearch.md](07-websearch.md)）与本机槽位插件（`skills` / `agent`，运行于桌面端内嵌的 `zenpie-agent`）共用同一套纯 Rust `zenpie-host::discovery` / `zenpie-host::updater` 实现，全链路零 C 编译依赖（`reqwest` + `rustls-graviola` + `sha2` + `tar`/`flate2`）。
- **不断流热更新 + 保留数据 + 秒级回滚**：升级过程原样保留 `<plugins-dir>/<id>/data/` 与宿主加密凭据，留存上一版本回退快照并走 [03-plugin-abi.md §7](03-plugin-abi.md) Stage 6 旁路预热与 `ArcSwap` 原子切流，失败自动回退。

---

## 2. 插件仓库索引（`registry.json`）生产与 Schema 规范

```text
  插件仓库（ZenAppDev/zenpie-plugins 或社区集合仓）
   ├─ core/{router-core,mcp-hub,skills-hub}/plugin.toml
   ├─ providers/std/plugin.toml
   ├─ agents/{opencode,claude,codex,pi,dsh,zed}/plugin.toml
   └─ registry.json  ◀── 插件仓 CI 发版时自动重建、校验并提交，绝不靠手工维护
         │
         │  静态 HTTPS 只读拉取 + ETag / If-None-Match（1 次请求覆盖整仓全部插件）
         ▼
  ZenPie 客户端（桌面端插件中心 + zenpied / zenpie-agent）
   ├─ 与上次索引快照 diff ──▶ 新插件自发现（标为 NewInRegistry，不自动安装）
   └─ 与本地 scan_root 比对 ──▶ 已装插件版本更新（UpdateAvailable / Incompatible）
```

### 2.1 `registry.json` 完整 Schema（`schema_version = 1`）

在 [03-plugin-abi.md §6.2](03-plugin-abi.md) 最小示例基础上，明确支撑「新插件自发现」与「已装插件版本更新」所需的顶层与条目字段（新增字段均向后兼容，旧宿主忽略未知字段）：

| 层级与字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `schema_version` | `u32` | 是 | 固定 `1`；结构破坏性演进时递增 |
| `repository` | `string` | 是 | 索引所属 GitHub 仓库 HTTPS URL（如 `https://github.com/ZenAppDev/zenpie-plugins`） |
| `revision` | `u64` | 是 | 单调递增索引修订号（每次有新插件上架或版本发布时 +1），便于客户端快速感知变化 |
| `updated_at` | `string` | 是 | RFC 3339 UTC 更新时间 |
| `plugins[].id` | `string` | 是 | 全局唯一插件 ID（须与包内 `plugin.toml` 的 `id` 严格一致） |
| `plugins[].name` / `description` / `license` | `string` | `license` 可选 | 展示名称、简介与 SPDX 许可证 |
| `plugins[].path` | `string` | 是 | 源码在插件仓库内的相对路径（如 `core/mcp-hub`、`agents/codex`） |
| `plugins[].version` | `string` | 是 | 最新稳定 SemVer 版本号（如 `"1.0.0"`） |
| `plugins[].tag` | `string` | 是 | 对应 GitHub Release Tag（如 `"mcp-hub-v1.0.0"`） |
| `plugins[].abi_version` | `string` | 是 | 兼容的 `zenpie-abi` 主次版本（如 `"1.0"`） |
| `plugins[].decl_version` / `min_host_version` | `string` | 否 | 声明式 UI 版本与最低宿主版本，供下载前兼容性预筛 |
| `plugins[].kind` | `string` | 是 | `"declarative"` \| `"wasm"` \| `"rust-dylib"` |
| `plugins[].targets` | `string[]` | `rust-dylib` 必填 | 原生动态库支持的 target triple 列表；`wasm`/`declarative` 可省略或为 `["*"]` |
| `plugins[].slots` | `array` | 是 | `[{ "slot": "...", "cardinality": "exclusive" \| "multi" }]`，用于分类与独占校验 |
| `plugins[].download_url` | `string` | 是 | `.zenpie-plugin` 下载地址，**必须以 `<repository>/releases/download/<tag>/` 开头** |
| `plugins[].sha256` | `string` | 是 | `.zenpie-plugin` 归档的 64 位小写十六进制 SHA-256 |
| `plugins[].published_at` | `string` | 是 | 该版本发布时间（UTC），辅助排序与“近期上架”展示 |
| `plugins[].summary` / `changelog_url` | `string` | 否 | 本次版本一句话变更说明与 Release 页面链接 |
| `plugins[].deprecated` | `object` | 否 | 可选弃用提示（`{ "reason": "...", "replacement_id": "..." }`），仅告警不强制卸载 |

### 2.2 插件仓库侧 Index 自动生成与守门流水线

为保证 `registry.json` 永远与最新上架插件和已发布 Release 严格一致，插件仓库 CI 执行闭环生成，禁止人工手改哈希或版本号：

1. **PR 校验阶段**：扫描仓库内所有 `*/plugin.toml`（复用 `zenpie-host::Manifest` 校验规则），检查 `id` 全局无重复、每个插件编译 Core Wasm（`wasm32-unknown-unknown`，及按需 `rust-dylib`）并通过 `zenpie-plugin-test` 一致性测试。
2. **发版阶段（单插件或批量发版）**：
   - 打 `<plugin-id>-v<version>` Tag → 使用 `zenpied plugins pack` 打包 `.zenpie-plugin` 并计算确定性 SHA-256 → 上传至 GitHub Release；
   - 发版脚本自动重建 `registry.json`：保留未变更插件的既有发布记录，写入本次新上架或新版本插件的元数据、`download_url`、`sha256` 与 `published_at`，递增 `revision` 并更新 `updated_at`；
   - **发布前一致性断言**：校验 `registry.json` 中每个条目的 `download_url` 可达（HTTP 200）、内容哈希与 `sha256` 一致，且 `id`/`version` 与归档内 `plugin.toml` 匹配后，再无强推写回插件仓默认分支（与 [04-cicd-ota.md §3.5](04-cicd-ota.md) 保持一致）。

---

## 3. 客户端订阅源管理与增量同步

### 3.1 多源订阅清单（`<config-dir>/plugin-sources.toml`）

客户端本地维护订阅源清单（默认落盘在 `~/.zenpie/config/plugin-sources.toml`，向下兼容历史 `<data-dir>/plugin-sources.toml` 平滑迁移，见 [11-persistence-and-caching.md §2 / §6.3](11-persistence-and-caching.md)），开箱默认仅预置官方插件仓 1 条索引，用户可随时添加社区或团队内部插件集合仓：

```toml
schema_version = 1

[[sources]]
id = "official"
name = "ZenPie Official Plugins"
repository = "https://github.com/ZenAppDev/zenpie-plugins"
index_url = "https://raw.githubusercontent.com/ZenAppDev/zenpie-plugins/main/registry.json"
enabled = true
```

- **单仓库补充能力**：对于未维护 `registry.json` 的独立社区单插件 GitHub 仓库，用户仍可直接粘贴 `https://github.com/<owner>/<repo>` 安装（按 `registry.json` → GitHub Releases `.zenpie-plugin` → 根目录纯声明 `plugin.toml` 顺序只读探测），其后续更新通过该仓库的 GitHub Releases API 检查。
- **来源绑定防劫持**：每个已安装插件在宿主状态目录 `<data-dir>/plugin-state/<id>.json`（**存放在插件目录之外，绝不干扰 `combine_sha256`**）记录 `source_id`、`repository`、`installed_version`、`installed_tag`、`package_sha256`、`combined_sha256`、`pinned`（版本锁定开关）。**更新检查只认该插件最初安装的来源仓库**，即使另一个订阅源出现同名 `id` 也绝不会跨源劫持替换。

### 3.2 本地优先缓存、SWR 后台同步与防限流（对齐 [11-persistence-and-caching.md §4](11-persistence-and-caching.md)）

- **1 次请求覆盖整仓 + 双宿主共享缓存**：`ZenAppDev/zenpie-plugins` 中全部官方插件统一通过 **1 次** `registry.json` 拉取完成新插件发现与全量版本比对；`zenpied` 与 `zenpie-agent` **共享同一份** `<cache-dir>/discovery/<source-id>.json` 缓存，单次刷新绝不对同一源重复发多次外网请求，彻底避免触碰 GitHub 60 次/小时未认证限流。
- **缓存先行 + Fresh TTL + Single-Flight 条件刷新（SWR）**：
  - **纯本地秒读（默认打开路径）**：打开插件中心、切换页面或响应本地状态变更事件时，**只读本地已装清单与本地缓存快照（`<cache-dir>/discovery/<source-id>.json` + `update-summary.json`）**，外网请求数为 `0`，首帧 `< 16 ms` 呈现；
  - **Fresh TTL（默认 30 分钟）与 Single-Flight 合并**：距上次成功拉取未超过 `30 分钟` 时，后台常规触发直接复用本地缓存不打网；超过 `30 分钟` 或用户显式点击「刷新」时，按 `source_id` 经 Single-Flight 合并（同源同时最多 1 个在途请求）携带 `If-None-Match` 发起条件请求（连接超时 `5s`、总超时 `10s`），返回 `304 Not Modified` 时仅更新 `fetched_at`、零正文解析、零界面闪烁；
  - **已读基线独立于缓存**：`last_seen_ids` 持久化在 `<state-dir>/discovery-seen.json` 而非可丢弃的 `cache/` 文件内，清理缓存不会导致历史插件反复重弹 `新上架`；
  - **内容寻址归档缓存**：下载校验通过的 `.zenpie-plugin` 同步缓存在 `<cache-dir>/packages/<sha256>.zenpie-plugin`（LRU + `256 MiB` 上限，复用前强制复算 SHA-256），重复预览或重装同版本零二次下载。
- **刷新时机、限流退让与离线可用**：
  - 支持用户随时手动强制刷新（绕过 Fresh TTL）；后台默认仅在首帧就绪延迟后按 TTL 检查 1 次及每 24 小时检查 1 次（设置页可一键关闭后台检查），**严禁在进入事件循环前同步阻塞等待外网**；
  - 遇 `403`/`429` 限流时记录 `rate_limit_until` 并遵循 `X-RateLimit-Reset` 暂停退让；用户可在设置页可选填个人只读 GitHub Token（以 `enc:v1:` 加密存储）提高限额，始终不强制登录；
  - 离线或弱网状态下直接读取本地缓存快照与 `<plugins-dir>` 扫描结果，清晰标注“上次同步时间”，不影响已安装插件管理、启停、卸载与本地快照回滚。

---

## 4. 自发现与更新检查双引擎逻辑

每次成功获取最新 `registry.json`（或比对缓存快照）后，客户端同步产出两份确定性结果：

### 4.1 官方/订阅源新插件自发现（New Plugin Discovery）

1. 将本次索引的插件 ID 集合与上次本地已读快照（`last_seen_ids`）及本机已安装插件集合做差集：
   - `id` 不在已安装集合中、且未出现在 `last_seen_ids` 中 → 标为 **`NewInRegistry`**（新上架可发现插件）。
   - 若某条目带有 `deprecated` 标记，在发现列表中折叠或标灰，不作新增推荐。
2. 对新发现的插件执行**本地兼容预判**（校验 `abi_version`、`min_host_version`、`kind` 与当前平台 `targets` 及宿主 `allow_dylib` 策略），兼容项正常展示一键安装入口，不兼容项注明所需最低宿主版本。
3. **不越界约束**：自发现结果仅在桌面端「插件中心 → 官方与社区仓库」与 CLI `zenpied plugins discover --new` 中呈现，用户浏览后更新 `last_seen_ids`；**绝不自动下载、安装或开启任何新插件**。

### 4.2 已安装插件版本比对与兼容性预筛（Update Check）

对 `zenpie-host::scan::scan_root` 扫描到的每个本地已安装插件（分别汇总 `zenpied` 网关目录与 `zenpie-agent` 本机目录）：

1. **本地/开发插件分流**：`origin_kind` 为 `local_archive` 或 `dev_dir` 的插件跳过远端索引比对；`--dev <dir>` 仅响应显式开启的本地文件变更监听（带 `300ms` 去抖，权限扩张仍强制确认）。
2. **版本锁定检查**：若 `pinned = true`，直接归类为 `Pinned`，跳过升级提示与批量更新。
3. **SemVer 与兼容矩阵校验**：
   - 从该插件绑定的 `source_id` 索引中查找同 `id` 条目，按 `semver::Version` 判断 `index.version > installed_version`（默认仅追踪稳定版）；
   - 校验 `schema_version`、`abi_version`、`min_host_version` 与运行形态/目标平台（`rust-dylib` 需 `HostPolicy.allow_dylib == true` 且包含当前 target triple）；
   - 核验 `slots` 未改变既有独占槽位归属或基数（否则标为 `Rejected("slot_changed")`）。
4. **输出结果状态**：
   - `UpToDate`：已是该索引源最新稳定版本；
   - `UpdateAvailable { installed, latest, summary, changelog_url, download_url, sha256 }`：可进入安全预览与更新流程；
   - `UpdateIncompatible { installed, latest, reason }`：明确告知新版存在但需先升级宿主（如「v0.2.0 需要 ZenPie >= 0.2.0」），绝不静默丢弃或误报最新。

---

## 5. 安全更新执行、权限 Diff 审批与原子回滚

```text
  [UpdateAvailable(v2)] ──(用户点「查看更新」)──▶ [Staging: 隔离暂存 + Stage 0]
                                                    ├─ 校验 download_url 严格属于原 repository
                                                    ├─ 纯 Rust 流式下载(30s 空闲超时, <= 64 MiB)
                                                    ├─ 校验归档 SHA-256 == registry.json.sha256
                                                    ├─ 防穿越/防炸弹解压 + 核对包内 id/version
                                                    └─ 零代码执行解析新版 plugin.toml 与 combine_sha256
                                                                   │
                                                                   ▼
                                                  [AwaitingApproval: 展示 UpdateDiff]
                                                    ├─ 版本、来源链接、旧/新联合 SHA-256
                                                    ├─ 逐项 Diff：http_allow_hosts / use_slots /
                                                    │  storage / agent_paths / probe_binaries
                                                    └─ 升格为 rust-dylib 醒目琥珀色高危提示
                                                                   │
                                                     (用户原生对话框 / CLI 显式确认)
                                                                   ▼
                                                  [Applying: 快照 + 原子替换 + Stage 6 热重载]
                                                    ├─ 旧运行文件(保留 data/)移至 .rollback/<id>/<v1>/
                                                    ├─ 新版落盘 <plugins-dir>/<id>/ 并写信任账本
                                                    └─ 激活态走旁路预热 + ArcSwap 切流；停用态保持停用
                                                                   │
                                          ┌────────────────────────┴────────────────────────┐
                                          ▼                                                 ▼
                                    [Active(v2)]                                    [失败自动回滚 v1]
                                留存最近 1 份 v1 快照                         还原旧文件与旧信任账本，不断流
```

### 5.1 安全校验与权限 Diff 门禁

- **URL 与归档守门**：`download_url` 必须严格匹配 `https://github.com/<owner>/<repo>/releases/download/<tag>/<file>.zenpie-plugin`，拒绝含 `?`、`#`、`\`、`%`、`..` 的异常路径；解压时使用纯 Rust `tar` + `flate2`（`rust_backend`），拒绝 `..`、绝对路径、盘符前缀与越界符号链接，按**实际写入字节数**限流（`<= 512` 文件、`<= 64 MiB`）；解压后核验包内 `plugin.toml` 的 `id` / `version` / `repository` 与索引声明一致，并计算确定性 `combine_sha256`。
- **分级审批规则**：
  - **无权限扩张且未升格形态的补丁更新**：仍须用户确认（因 SHA-256 已变化，旧信任失效）；批量更新时可在统一摘要面板中一次批准多个此类补丁。
  - **存在任意权限扩张（新增域名、总线槽位、开启存储、新增本地探测路径/二进制）或 `kind` 升格为 `rust-dylib`**：**强制逐个独立弹出原生确认框**，禁止纳入一键批量通过。

### 5.2 原子切换、独占热重载与秒级回滚

- **数据隔离保留**：替换 `<plugins-dir>/<id>/` 时原样保留 `<plugins-dir>/<id>/data/`、宿主配置与加密 `KeyPool` 凭据。
- **回滚快照**：旧版运行文件先原子移至 `<plugins-dir>/.rollback/<id>/<old_version>/`（单插件仅留最近 1 个稳定回退点，避免空间堆积）。
- **无停机切流与停用态保护**：
  - 对正在运行的插件（含 `router` / `mcp` / `skills` 独占槽位），直接触发 [03-plugin-abi.md §7 Stage 6](03-plugin-abi.md) 旁路预热（解析新版 `wasmi::Module` 字节码或动态库新 inode 副本）与 `ArcSwap` 原子切流，排空旧代后释放资源，不触发 `exclusive_slot_conflict`；
  - 对原本处于停用态的插件，更新后**保持停用态**，绝不趁更新擅自激活。
- **失败自动回滚与崩溃一键回退**：Stage 4 实例化或声明一致性核验失败时自动还原 `.rollback/` 与旧信任账本；若更新后发生 Stage 7 初始化崩溃进入 `Quarantined`，桌面端告警横幅与 CLI 直接提供「回退至 v<old>」入口，复用本地旧快照与旧信任记录秒级恢复，无需联网。

---

## 6. CLI、管理 API 与桌面端交互契约

### 6.1 `zenpied` CLI 子命令

```text
zenpied plugins sources list | add <repo-url> | remove <source-id> | enable|disable <source-id>
zenpied plugins discover [--source <id>] [--new] [--slot <slot>] [--json]
zenpied plugins check-updates [--json]
zenpied plugins update [<plugin-id> | --all] [--review] [--yes-unchanged-perms]
zenpied plugins pin <plugin-id> | unpin <plugin-id>
zenpied plugins rollback <plugin-id>
```

> 无头脚本中 `--yes-unchanged-perms` 仅允许自动放行「权限未扩张且未升格 `rust-dylib`」的更新；任何权限扩张或形态升格一律拒绝自动放行，必须人工交互确认。

### 6.2 管理面 API（`127.0.0.1:3626`）与 SSE

读缓存与远端同步严格拆分为两类端点，杜绝打开界面或收到 SSE 事件时反复阻塞拉网（详设见 [11-persistence-and-caching.md §4.3](11-persistence-and-caching.md)）：

| 端点 / 事件 | 说明 |
| --- | --- |
| `GET / POST / DELETE /api/v1/plugins/sources` | 订阅源增删改查与启停 |
| `GET /api/v1/plugins/catalog` | **纯本地秒读（零外网）**：读取本地缓存目录、`last_synced_at`、`stale` 标记与 `NewInRegistry` 新插件差集 |
| `GET /api/v1/plugins/updates` | **纯本地秒读（零外网）**：按绑定来源基于本地缓存索引比对已装插件版本状态 |
| `POST /api/v1/plugins/sync` | 异步后台同步订阅源（`{ "source"?: id, "force"?: bool }`），走 Fresh TTL + Single-Flight + `ETag`，完成后经 SSE 增量推送 |
| `POST /api/v1/plugins/discover` / `check-updates` | 兼容保留端点，支持 `cache_mode = "cache_only" \| "swr" \| "force_refresh"`；桌面端常规刷新一律优先走本地秒读 + 后台 `sync`，**严禁在 SSE 回调里再次触发外网拉取（防回流风暴）** |
| `POST /api/v1/plugins/:id/update/preview` | 优先命中 `cache/packages/<sha256>`（未命中再下载），校验双 SHA-256 并返回 Stage 0 `UpdateDiff`（零代码执行） |
| `POST /api/v1/plugins/:id/update/apply` | 携带核对后的 `expected_combined_sha256` 落盘切换、更新信任账本并热重载 |
| `POST /api/v1/plugins/:id/rollback` | 回退至本地最近 1 份稳定快照 |
| SSE：`plugin.index_refreshed` / `plugin.updates_checked` / `plugin.updated` / `plugin.rolled_back` | 实时推送桌面端更新状态与自发现结果；客户端收到后仅刷新纯本地读视图 |

### 6.3 桌面端交互对齐（[02-layout.md §4.3](02-layout.md)、[11-persistence-and-caching.md §5](11-persistence-and-caching.md)）

- **本地优先、首帧即现**：打开桌面端或进入「插件中心」时，**必须立即展示本机已安装插件与独占槽位状态（`< 16 ms`）**，严禁因等待远端索引而整页显示「正在加载插件索引…」屏蔽本地插件；切到「官方与社区仓库」秒读本地缓存并标注「上次同步时间」，后台静默刷新仅在右上角呈现轻态「刷新中…」，绝不清空已有目录。
- **克制提示**：无更新时界面保持完全安静；检出已装插件更新时仅在侧栏「插件中心」旁显示素净计数，在「插件中心」顶栏展示单行可折叠提示条；发现官方/订阅源新上架插件时仅在「官方与社区仓库」标签页内以素净文字标注 `新上架`（禁用彩色营销角标）。
- **原生更新确认对话框**：系统级模态、插件不可伪造；清晰列示版本变化、来源仓库、双 SHA-256 与逐条权限 Diff，无权限新增时素净注明「本次更新未请求新增权限」，有权限扩张或 `rust-dylib` 升格时琥珀色高亮逐条呈现，底部仅设 `取消` 与唯一主按钮 `确认并更新`。

---

## 7. 分期落地与验证标准

| 阶段 | 交付内容 | 验证标准 |
| --- | --- | --- |
| **M1（网关与官方索引闭环）** | 插件仓 `registry.json` 自动生成与校验脚本；`zenpie-host::discovery` 索引解析、`ETag` 缓存、新插件差集自发现、兼容预筛与 `UpdateDiff`；CLI `discover`/`check-updates`/`update`/`rollback` | 单元测试覆盖跨源劫持拦截、权限扩张强制拦截、压缩炸弹/路径穿越拒绝、失败自动回滚与离线缓存回退 |
| **M2（桌面端 + 双宿主协同）** | 桌面端「插件中心」对接索引自发现与原生权限 Diff 审批弹窗；`zenpied` 与 `zenpie-agent` 双宿主统一更新检查与热重载 | 实机验证官方 `registry.json` 新增插件后客户端自发现展示、已装插件热更新不断流及一键回滚 |
| **M3（多社区源生态）** | 多社区 `registry.json` 订阅管理、版本锁定 `pin`、单仓库无索引回退探测与可选只读 GitHub Token | 新增任意社区多插件集合仓后自动同步新插件列表与版本更新，官方与社区零特权差异 |
