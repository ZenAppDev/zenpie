# 本地数据与缓存

## 这篇讲什么

ZenPie 把用户数据、运行状态和缓存分开放进同一个目录，并在需要联网的地方外面加一层缓存。这篇说明每个目录的分工和缓存的刷新方式，写给要判断「某个文件删了会不会出事」或者要改存储、缓存代码的人。

## 五条规则

**1. 打开页面先显示本地内容，网络请求都在后台做。** 桌面端冷启动，或者切到「插件管理」「总览」「MCPs」「技能库」「AI 工具」时，先用本地磁盘和缓存里已有的内容把画面画出来。插件市场目录、更新检查、远程服务器探活都在画面出来之后才发。任何一次网络请求都不能挡住本地已装列表的显示。

**2. 已安装的插件和远端插件市场目录是两份数据，互不阻塞。** 前者是本机磁盘上的插件，后者是订阅源上的目录缓存。它们在管理接口、内存状态和 SSE 事件里各自独立，一边慢或者一边失败，另一边照常可用。

**3. 缓存在新鲜期内不发请求，过期后同一个来源只发一次请求，并用 ETag 做条件请求。** 缓存还在新鲜期内就直接用，不碰网络。过期后同一个订阅源的并发刷新合并成一次请求，带上 `If-None-Match`。服务端返回 `304` 时只更新拉取时间；请求失败或被限流时退回本地缓存。插件索引缓存的处理在 [`crates/zenpie-host/src/discovery/cache.rs`](../../crates/zenpie-host/src/discovery/cache.rs)。

**4. 写文件先写临时文件再原子改名。** 内容先写进同目录的临时文件，刷盘后 `rename` 覆盖目标文件，进程在任何一步被杀，旧文件都保持完整。敏感文件用 `atomic_write_restricted` 写入：它在改名之前把临时文件权限收紧为 `0600`。不是所有文件都收紧权限，只有函数名带 `_restricted` 的那条路径会。实现见 [`crates/zenpie-x/src/lib.rs`](../../crates/zenpie-x/src/lib.rs) 的 `atomic_write` 与 `atomic_write_restricted`。

**5. 用户数据、运行状态和缓存分开放，每个文件同一时刻只有一个进程写。** `config/` 和 `data/` 是用户数据，删了会丢东西；`state/` 是可以恢复的运行状态；`cache/` 随时可以删，删掉后重新计算。两个进程要交换数据时走管理接口，不互相改写对方的文件。

## 目录分工

默认根目录是 `~/.zenpie`，Windows 上是 `%USERPROFILE%\.zenpie`。设置 `ZENPIE_HOME` 可以把整个根目录换到别处，六个子目录都会跟着走，测试、便携模式和容器都靠这个隔离真实用户目录。目录定义在 [`crates/zenpie-x/src/dirs.rs`](../../crates/zenpie-x/src/dirs.rs)。

六个子目录各自负责一件事：

- `config/`：用户偏好和外部源清单，明文保存。
- `data/`：持久数据，包括核心业务配置、加密凭据（含 `desktop-agent-keys.json` 中按工具复用的自动接入密钥）、信任账本和插件目录。
- `state/`：可以恢复的运行状态，例如崩溃探针、已读基线、同步基线和密钥冷却状态。
- `cache/`：随时可以删的加速缓存，例如索引快照、扫描快检索引和插件安装包归档。磁盘占用拆分与一键清理缓存在「设置 → 日志与存储」。
- `logs/`：按日滚动的脱敏日志（网关统一写入 `zenpie-YYYY-MM-DD.jsonl`，支持在「设置 → 日志与存储」一键清理）。
- `run/`：临时运行文件，例如 IPC 套接字、单实例锁和同步锁。

权限收紧只作用于根目录和其中三个子目录：根目录的名字是 `.zenpie` 时收紧为 `0700`，`data/`、`logs/`、`run/` 也收紧为 `0700`。其余子目录不单独收紧权限。这些都在 [`crates/zenpie-x/src/dirs.rs`](../../crates/zenpie-x/src/dirs.rs) 的 `Dirs::ensure` 里。

## 缓存怎么刷新

每一种缓存有自己的上限和过期时间，都由各自的源文件决定：

- **插件索引与软件更新（OTA）**：插件索引的新鲜期（15 分钟）、后台同步超时、限流冷却都在 [`crates/zenpie-host/src/discovery.rs`](../../crates/zenpie-host/src/discovery.rs)，网关和桌面端共用同一份订阅源索引缓存。桌面端除冷启动延后同步外，还在后台主循环中按固定周期定时检查：每 15 分钟运行一次 SWR 插件索引同步（开启自动更新常规插件时自动应用无新增权限的更新），每 1 小时运行一次受 6 小时本地缓存保护的软件 OTA 检查（命中 6 小时缓存时零网络请求，禁用自动更新、关闭 `auto_check` 或已有更新包下载/就绪时自动跳过）；常量在 [`crates/zenpie-desktop/src/session/worker.rs`](../../crates/zenpie-desktop/src/session/worker.rs)。
- **插件安装包**：内容寻址归档，有容量上限和未访问淘汰窗口，超出上限时先淘汰最久没被访问的包。常量同样在 [`crates/zenpie-host/src/discovery.rs`](../../crates/zenpie-host/src/discovery.rs)。
- **待确认的安装预览**：暂存的包元数据有保留时间，过期后需要重新取一次，常量在 [`crates/zenpie-host/src/discovery.rs`](../../crates/zenpie-host/src/discovery.rs)。
- **供应商模型列表与模型能力目录**：缓存文件是 `cache/provider-models.json`。新鲜期（30 分钟）内直接用；网关后台在启动 3 秒后做一次非阻塞初扫，之后由 `keypool.changed` / `plugin.*` / `storage.changed` 事件触发或按最早到期条目的剩余新鲜期精确唤醒（失败条目按退避间隔重试，无已配置活跃供应商时完全挂起零空转），只对已经绑了 Key 且缓存缺失、超过新鲜期或对应 `provider` 插件版本号已变化的供应商发请求，未配置凭据时严格零网络请求。只要存在至少一个已绑 Key 的供应商，后台刷新与 `POST /api/v1/providers/models/refresh?force=false` 也会让活跃的 `model-catalog` 工具插件执行 ETag SWR 刷新；若新拉取的模型出现目录未精确命中（`has_catalog_misses`）或发现新模型 ID 且本轮尚未拉取目录，网关会额外触发一次受插件冷却与 ETag 保护的条件刷新，并在目录更新后立即重富化全部已缓存条目、发射 `provider.models_updated` 事件。当任意 `provider` 插件被显式停用、卸载或启动对账发现已从启用列表移除时，网关会立即从内存与 `provider-models.json` 驱逐其缓存条目、清理 `router` 路由中指向失活插件的候选（保留共享路由的其他活跃供应商及 `peer` 候选，候选清空时删除路由与对应别名并清空失效 `default_route`），并在 `/v1/models` 聚合层兜底过滤未上线插件候选，同时发射 `provider.models_updated` 与 `router.changed` 驱动桌面端界面与本机 AI 工具自动重同步；在安全模式（`safe_mode`）下以及对仍处于 `active_plugins` 中但暂未上线的已启用插件（`PendingConfirmation` / `Failed` / `Quarantined` / 热更新自动回滚中 / 跨设备同步尚未安装），磁盘缓存与路由配置一律受保护不被误删。桌面端在冷启动、切换工作区以及打开「模型供应商」「路由与转发」「AI 工具」、进入 `provider`/`tools` 插件页面或打开其详情抽屉时会发送带 30 秒本地防抖与单飞去重的 `EnsureProviderModelsFresh`（调用 `?force=false`，全量新鲜时零上游请求）；凭据变更与活跃 `provider`/`tools` 插件生命周期变更仍显式触发强制刷新。到期时间、启动延迟、退避间隔和单次请求预算在 [`crates/zenpie-gateway/src/gateway/provider_models/store.rs`](../../crates/zenpie-gateway/src/gateway/provider_models/store.rs)。
- **日志**：先写进内存环形缓冲，有待落盘条目时按条数阈值或短时合并窗口刷到 JSONL 文件（空闲时挂起等待通知，零空转）。单个文件有分片上限，日志按天保留，目录总量超过上限时删最旧的文件。常量在 [`crates/zenpie-gateway/src/gateway/logs.rs`](../../crates/zenpie-gateway/src/gateway/logs.rs)。
- **媒体文件**：临时签名媒体缓存在 `cache/media/`，有过期时间和磁盘占用上限，进程启动时清掉上一轮留下的文件。常量在 [`crates/zenpie-gateway/src/gateway/media.rs`](../../crates/zenpie-gateway/src/gateway/media.rs)。

覆盖这些行为的测试在 [`tests/e2e/tests/`](../../tests/e2e/tests/)。
