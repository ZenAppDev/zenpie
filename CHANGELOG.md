# Changelog

## [Unreleased]

## [0.4.4-rc.1] - 2027-01-02

## [0.4.3] - 2027-01-01

### Changed

- 统一全站列表与表格行高（`Agent`、`供应商` 与模型路由主列表 `80px`，达到 6 项自动紧凑为 `64px`；`实时` 与 `用量` 两行明细为 `52px`；`工具` 矩阵为 `44px`），并移除侧栏顶部多余的 Logo 边框（#310、#345）。
- 实体详情抽屉从全屏遮罩切换为非模态侧边抽屉，支持单次点击直接切换其他条目，并在存在未保存修改时提示确认，同时保留供应商保存后自动关闭的行为（#307、#345）。
- 重组设置页与抽屉信息层级：「设置 → 本机应用」将「减弱动态」归回「外观与交互」、「隐私保护」归回「系统」，并将 4 项更新策略开关收纳至「软件更新」卡片底部；「设置 → 网络」直连例外地址改为可内联编辑的胶囊标签（直连模式下自动隐藏）；优化 Agent 抽屉间距，并将供应商抽屉固定的模型与连接设置锚定在可扩展的 API Key 区域上方（#345）。
- `Agent` 页主列表只显示已添加的 Agent，已发现、尚未添加的收进列表下方的一条「本机可用」胶囊栏，点击即可添加；在添加抽屉中可隐藏已发现的 Agent。紧凑排版只按已添加数量触发（#340）。
- 为 Antigravity、Kiro、Trae、Zed、Roo Code、Oh My Pi、Freehand 补绘像素角色，主窗口与菜单栏一致（#340）。
- 全局隐藏系统原生滚动条，长列表统一使用不占宽度的悬浮细滑块，仅在滚动或指针靠近右边缘时显示（#340）。
- 额度重置时间改为本地时间，例如「13:00 重置」「明日 02:15 重置」「1月3日 09:00 重置」；桌面端悬停可查看剩余时长，菜单栏同步（#340）。
- 未安装本机网关时改用中性提示（安装失败时用错误提示），并停用依赖网关的操作、写明原因；`zh-CN` 桌面界面统一用「本机网关」（#340）。

### Fixed

- 修复远程网关部署在 Cloudflare / Caddy / Nginx 等反向代理后，入站反代与 CDN 请求头（如 `CDN-Loop`、`CF-*`、`X-Forwarded-*`、`Forwarded`、`Via`、`X-Real-IP`、`True-Client-IP` 等）及额外鉴权头被透传给上游供应商或对等节点，触发上游 Cloudflare 防环路或 WAF 拦截返回 HTML `403` 的问题；同时避免将 HTML `403` WAF 拦截页误判为 Key 额度耗尽而冷却 KeyPool 60 秒导致后续请求级联报 `429`（#347）。
- 修复 Agent 接管同步时界面已选择推理强度但写入配置文件仍为旧值/默认值的问题：`LocalHost::apply` 持久化 `applied_fields` 并在空变更同步时记录、停止接管时清理，同时对齐桌面端有效推理强度计算与受控选择器状态，消除未显式设置推理强度时界面假选中默认档位且点击无响应的问题（#346）。
- 修复保存供应商设置后抽屉未自动关闭的问题：保存供应商配置（含无密钥添加流程）后自动关闭抽屉并通过宿主提示反馈结果，保留等待接管 Agent 的衔接与焦点恢复（#324）。
- 修复桌面端或网关正在下载、正在重启更新时，另一端的更新、检查更新与更新通道仍可点击的问题（#340）。
- 修复深色模式下额度卡重置时间与远程节点名对比度不足、长节点名撑破卡片的问题（#340）。
- 修复窄窗口下套件较多时，工具页侧栏挤走工具表的问题（#340）。

## [0.4.2] - 2026-12-31

### Added

- Desktop UI and gateway routing: support route IDs, optional display names, and inline route editing (#318); add a direct models section, remote peer model catalog sync, and candidate ID display in the model picker (#319).

### Changed

- Build and serialization stack: unify the entire workspace on `serde` and `serde_json`, removing `deser` and `deser-json`, collapsing `zenpie-abi::json` onto `serde_json`, removing `zenpie-gui::json_bridge`, and migrating TOML/request metadata/gateway extractors and `zenpie-client` to non-generic cores (#326, #329, PR #330).
- Networking and TLS stack: converge outbound HTTP/TLS/proxy transport on shared `zenpie-x` primitives, remove `hyper`/`h2`/`axum` from `zenpie-gui`, gate `resvg` to macOS only, and pin `rustls-graviola` cipher suites/key exchange to exclude `mlkem768` from release binaries (#327, #328, #329, PR #332).
- Codegen and binary size: erase closure and single-flight generics, collapse Tauri desktop IPC into a single `dispatch` command, replace the WS-only admin `axum::Router` with a flat dispatch table, and migrate runtime-only `BTreeMap`/`BTreeSet` collections to `HashMap`/`HashSet`, reducing release binary size and LLVM IR lines by 17.1% (#329, PR #331, PR #335).
- Build and release CI: enable `sccache` caching, `cargo-nextest`, and Windows `dev.cmd` tooling (#321); parallelize Windows/Linux desktop release builds with Windows gateway reuse (#322).

### Fixed

- Skills sync: ignore Python `__pycache__` directories during skill sync and heal legacy manifest drift (#316).
- Desktop UI and routing: unify control heights, model route copy, settings alignment, and plugin update loading (#317); normalize route candidates and unify model picker route grouping (#320); localize the macOS native menu bar (#323).

## [0.4.1] - 2026-12-30

### Added

- 桌面端界面、macOS/Windows 原生托盘及 Rust 宿主文案全面支持简体中文（`zh-CN`）与英文（`en-US`）双语国际化：在「设置 → 常规」新增语言切换（跟随系统 / 简体中文 / English），支持自动探测系统语言及 `--lang` / `ZENPIE_LANG` 覆盖，并接入 `scripts/check-i18n.py` 与 `scripts/check-words.py` 文案校验门禁。

### Changed

- 重新设计「设置 → 本机应用」软件更新区块：拆分为独立的「桌面端」与「本地/远程网关」双行状态列表与进度条，提供一键更新全部、更新通道切换（正式版 / 测试版）以及自动更新、空闲自动安装、插件与技能自动更新开关，并接入桌面端启动后台自动检查与下载。
- 重新设计 Windows 系统托盘右键菜单：展示版本号与网关运行状态，新增实时流量、检查更新、本机设置直达、重启/启动后台网关、打开日志目录以及「仅关闭主窗口 / 完全退出 ZenPie」分离操作。

### Fixed

- 修复本地已安装插件的图标被市场目录刷新覆盖或无法正确渲染的问题：拆分本地与目录图标缓存并优先使用本地图标，补齐 Agent 规范化 ID 匹配、精确匹配优先的图标查找及内联样式单色 SVG 识别。
- 修复磁盘上已更新新版网关二进制但后台仍运行旧版网关时未自动重启升级的问题：桌面端与托盘启动时改为先校验版本并在磁盘二进制更新时自动重启对齐（含防降级与循环重启保护）。
- 修复 Agent 列表与添加抽屉中检测状态及权限确认按钮文案歧义：统一区分「已发现，待加入」状态提示，并按安装/添加/准备场景区分权限抽屉操作文案。
- 修复 Wasm 流式插件后台续传任务的截止时间 `stream_deadline` 被单次调用超时 `deadline` 错误钳制，导致启用 `middleware-redact`（默认 2 秒）或 `protocol-bridge`（默认 15 秒）时流式推理响应中途超时中断并返回 `502` 的问题。
- 补齐 Wasm 后台流式任务异常终止、流式响应中断及推理 `5xx` 失败时的网关 `tracing::warn!` 运行日志，并将脱敏后的流式中断原因写入请求追踪 `error_summary`。
- 修复发版流水线（`release.yml`）在按改动自动跳过部分模块构建时导致 `release-publish` 未执行、GitHub Release 未自动发布的问题。

## [0.4.0] - 2026-12-30

### Added

- 桌面端左侧栏顶部显示应用名称 `ZenPie` 与当前版本号（同步更新 Windows 托盘悬浮提示），并在 Agent 列表与配置抽屉中支持隐藏/恢复未接管或待添加的 Agent（持久化至 `desktop.json` 的 `hidden_agents`）。
- 在双二进制分离架构上集成 v0.4 桌面端 UI/UX（`apps/desktop-ui` + Tauri 2 C2 三层混合宿主 `zenpie-gui`）：支持 macOS 原生 AppKit 菜单栏浮窗（`ZenPieTray.app`）与 Windows 原生托盘回退、网关/桌面独立双通道 OTA、本机网关自动定位（`local_gateway`）及远程节点供应商额度展示与刷新。

### Changed

- 恢复 `crates/{shared,gateway,gui}` 双二进制分离工作区架构（无头网关与 CLI `zenpie` 独立于桌面宿主与托盘 `zenpie-gui`），将 `desktop-model` 重命名为 `zenpie-gui-model`，共享构建脚本迁移至 `scripts/build`，并记录架构决策 ADR-0004。
- 恢复分模块 CI、发版与 Docker 流水线（`ci.yml`、`release.yml`、`gateway.yml`、`desktop.yml`、`docker.yml`、`Dockerfile`），并同步更新 `scripts/dev.sh` 与 `tests/scenes` 至双二进制与 `4625/4626` 隔离沙箱验收夹具。

### Security & Fixed

- 统一 `zenpie` 与 `zenpie-gui` 的 11 档高分屏 Windows `.ico` 资源并补充 `build.rs` 变更监听，修复 Windows 托盘与窗口进程缺失 Per-Monitor V2 DPI 感知导致的托盘图标模糊与双端图标尺寸不一致问题。
- 修复 macOS 代理环境自托管 Runner 上 `codesign --timestamp` 与 `notarytool` 忽略 `http_proxy`/`https_proxy` 导致的签名超时失败，补充系统代理同步、本地 RFC 3161 时间戳转发与签名重试机制。
- 将 v0.4 安全加固完整移植至纯 `deser` 与原生网络栈：更新 `THREAT-MODEL.md`，落地 B1 会话态本机导入授权、I8 Wasm 沙箱持久化与流式配额、`PeerLocality` 节点归属校验、有界 HTTP 读取及 SVG / 危险环境变量加固。
- 将 `tests/verify` 验证套件（`arch_guard` 架构与双向 IPC 守卫、`upgrade_compat` 离线数据升级测试、`z1`–`z4` 边界测试）全面适配双二进制分离架构。

## [0.4.0-rc.1] - 2026-12-28

### Added

- 全新 **C2 三层混合桌面端**：无头后台网关（`zenpie serve`）+ macOS 原生 AppKit 菜单栏浮窗（`zenpie --tray`，待机 ~21 MiB，零 WebView，支持 3 层图标生态含纯 Rust `resvg` 插件 SVG 渲染与多窗口订阅额度）+ Tauri 2 + React + PanelUI 主管理窗口（`zenpie --gui`，关窗自动释放全部 WebKit 辅助进程）。
- 全新 6 页面管理界面与 9 组右侧滑出抽屉：Agent 接管与配置 diff 预览、工具能力矩阵（规则 / 技能 / MCP / 套件，支持本地 MCP 手动测连与 OAuth 登录）、供应商与回退路由编排、实时请求流转与回退跳数瀑布图、24 小时固定时间槽用量统计与多窗口额度、4 分区系统设置。
- 侧栏常驻实例切换器（支持按实例独立记忆工作页签与一键切回本机）及「设置 → 节点与同步」远程节点配对表单（支持 `zenpie://connect?...` 配对串解析、手动参数填写与连通性探测）。
- 「设置 → 本机应用」接入应用自更新（OTA 检查、下载进度、一键重启应用）、隐私保护脱敏、深浅主题与收藏模型 `desktop.json` 持久化。
- 建立完整工程与质量防线：`tests/verify`（Z1–Z4 边界测试、17 条 `arch_guard` 架构与 IPC 双向闭合守卫、`0.2.x/0.3.x` 离线数据升级兼容性测试）、`oxlint --deny-warnings` + `jsx-a11y` + TypeScript `strict: true`、`gallery.py` 浅/深色 36 组真机 DOM 巡检硬门禁与 8 场景隔离沙箱端到端验收。

### Changed

- 明确三层状态作用域边界：外观主题、减弱动态、隐私保护、关窗保活、自启、CLI、OTA 与多机同步归属本机全局，切换远程节点时绝不被远端覆盖；工作页签按节点独立记忆；抽屉、搜索与二次确认态切节点自动清空。
- 统一全站视觉规范与无障碍对比度：新增 `--destructive-solid` / `--info-solid` 暗色高对比色值（WCAG AA ≥ 4.5:1），全站字号不低于 12px，重构多行有序点阵吐司动效消除换行跳动。
- 移除 7,709 行无调用旧版 `crates/desktop-model/src/viewmodels/` 死代码，并补全 GitHub Actions PR 与发版流水线的前端检查与静态资源构建。

### Security & Fixed

- 完成全量 P0/P1 安全加固：公网 DNS/SSRF 阻断（`PublicOnlyDns`）、Wasm 持久存储配额与有界缓存、归档解压体积上限与 Windows 命名管道所有者 ACL、前端消除 `dangerouslySetInnerHTML` 并收紧 SVG 校验、子进程与 `.mcpb` 危险环境变量拦截、后台自动同步剥离钥匙串写入。
- 修复外部技能扫描误报保留目录 `zenpie-skills`（移植上游 `#283`），修复关闭主窗未尊重 `closeToTray = false`、代理测试未使用当前表单值及多处交互与文案不一致问题。

## [0.2.8] - 2026-12-27

### Changed

- 彻底拆分无头网关、客户端模型层与桌面渲染壳：配置、OTA 自动更新循环、本机凭据导入、OAuth 本地回调、AI 工具同步、Skills/MCP 管理、节点与系统信息接口统一收口至 `zenpie-gateway`（`--headless` 模式下本机专用接口返回 `400 local_only`）；`desktop-model` 精简为不依赖 `cpui`/`zenpie-agent`/`zenpie-gateway` 的纯客户端 SDK、状态与视图模型库；`zenpie-desktop` 精简为仅依赖 6 个 crate 的薄 `cpui` 渲染壳；单二进制 `zenpie` 继续按 Cargo feature 切换无头（`--no-default-features`）或内置桌面（默认 `gui`）构建，保留全部现有启动与打包模式。
- 发版说明新增按操作系统与 Docker 分类的下载徽章表，并清理全仓无调用死代码与过期静态资源。

### Fixed

- 修复 `workspace_nodes` 更新与新增远端节点时缺少 `.await` 的问题，以及 SVG 解析 UTF-8 切片越界、`toml_edit` 接管基线解析、`BodyTable` 句柄下溢、`DirStorage` CAS 竞态、外部技能符号链接收纳与列表悬停圆角裁切问题。

## [0.2.7] - 2026-12-25

### Fixed

- 托盘面板底部和右键菜单会根据主窗口状态切换「打开主窗口」和「关闭主窗口」；关闭主窗口不影响托盘和本地服务。
- 修复桌面版 AI 工具（如 OpenCode Desktop / OpenCode Rune、Freehand Desktop）未被检测导致提示「本机未安装」的问题：宿主探测接入插件声明的 `probe_paths`，支持 Windows / macOS / Linux 桌面端安装目录与 Windows 卸载注册表自定义安装路径，并在重新检测时刷新本地缓存。

## [0.2.6] - 2026-12-25

### Added

- 新增单供应商按需刷新额度接口 `POST /api/v1/providers/quota/refresh`（`ProviderQuotaCache::refresh_single`，独立 `SingleFlight` 并清退限流退避），桌面端每个供应商额度卡片均支持独立刷新。
- 新增通用每供应商手动补充模型接口 `PUT /api/v1/providers/models/custom`（`GatewayConfig.provider_custom_models`）与桌面端「添加自定义模型」入口，支持任意供应商手动补充新模型 ID 并自动执行目录元数据补全；当上游 `/v1/models` 失败或为空时自动回退至 `tools-model-catalog` 的 `models.dev` 供应商模型种子目录，并在自定义供应商模板选择器中合并搜索全部 `models.dev` 供应商。
- 路由配置新增 `auto_group_models`（`同名模型自动组网 (auto/)`），由网关按 `ProviderModelsStore` 实时合成跨供应商同名聊天模型的 `auto/<model>` 容灾路由，替代独立 `router-auto` 插件。

### Changed

- 重构「用量与额度」页面：改为顶栏分段切换「用量统计 / 供应商额度」，统一 4 列分割 KPI 指标条、12 列趋势与 Token 组成网格，移除页面底部冗余的「用量统计插件」手动同步卡片与卡片底部无意义标签，进入页面自动拉取额度且不再因未启用 `observer-usage` 隐藏供应商额度。
- 更新 OOBE 首次引导：将 `protocol-bridge`、`router-core`、`observer-usage`、`tools-model-catalog`、`mcp-hub`、`skills-hub` 设为开箱默认包含的核心能力，`tools-git-sync` 保持可选扩展。
- Wasm 插件宿主支持按 `(plugin.wasm SHA-256, memory_limit_mb)` 通过 `WeakModule` 跨插件共享同一 `WasmModule` / `wasmi::Engine` 并在冷驱逐后归零释放（消除重复编译与全局 Engine 泄漏），同时允许易失内存键 `mem.*` 免声明持久化 `capabilities.storage`。
- 优化推理热路径：`InboundRequestMeta` 原生流式解析常见推理强度参数；仅需上下文/预览分析时异步执行 `inspect-inbound` 移出 TTFT 关键路径；简单同协议场景原生字节级拼接字段跳过 Wasm 往返；`tap_upstream_served_model` 改为内联首块窥视加 `Body::push_front`，移除常驻流中继任务。
- 发布构建配置（`[profile.release]`）切换为 `lto = "thin"` 与 `codegen-units = 16`，提升发布构建速度。

### Fixed

- 修复从 v0.2.4 升级后桌面插件信任记录与 AI 工具同步状态丢失的问题：启动时自动将旧版 `data/agent-trust-ledger.toml` 合并迁移至 `data/trust-ledger.toml`（覆盖桌面端 `LocalHost`、网关启动与同步快照路径，含同路径保护与容错删除），并将旧版 `state/agent-sync-state.json` 合并迁移至 `state/sync-state.json`（保留既有记录与 Git 同步元数据，落盘后移除旧文件且异常不阻塞启动）。
- 修复 macOS `.app` 包在 OTA 更新与 CLI `zenpie update` 中的一致性问题：统一探测 `.app` 所在父目录可写性（替代探测 `Contents/MacOS`），并让 CLI 在位于 `.app` 包内时同样优先选择官方签名公证的 `.dmg` 整包更新。
- 修复 macOS 托盘辅助进程出现在 Dock 栏或启动抢占焦点的问题：在 `ZenPieTray.app` 运行时锁定 `NSApplication` 为 `Accessory` 策略并仅在启动阶段门控隐式激活、仅对托盘弹窗的 `WinitWindow` 设置 `CanJoinAllSpaces | Transient | IgnoresCycle | FullScreenAuxiliary`、重定向 `--tray` 启动路径至 `ZenPieTray.app`（后台守护进程保持使用主应用包路径以维持 OTA 一致性），并在打包脚本中为 `ZenPieTray.app` 写入 `icon.icns` 与 `CFBundleIconFile`。
- 修复托盘面板点击「仅退出界面」时连带退出托盘进程的问题：改为仅关闭独立主界面进程并收起托盘弹窗，保留系统托盘图标与后台本地服务继续运行。

## [0.2.5] - 2026-12-24

### Changed

- 插件宿主与 SDK 移除 ABI 1.0 兼容层（`zenpie:plugin/host@1.0.0`），统一仅支持最新 ABI 1.1（`zenpie:plugin/host@1.1.0`）。
- 简化 CLI `zenpie plugins install` / `update`：移除两步 `--sha256` 确认流程与 `--dev <目录>` 本地安装入口，改为一步直接安装与更新。
- 精简本机状态与锁文件：合并 `data/agent-trust-ledger.toml` 至 `data/trust-ledger.toml`，合并 `state/agent-sync-state.json` 至 `state/sync-state.json`，并将 OTA 三把锁（`stage.lock` / `apply.lock` / `owner.lock`）合并为单一 `data/update/update.lock`。

### Fixed

- 修复 Wasm 插件运行时共享全局 `wasmi::Engine` 叠加 `CompilationMode::Eager` 导致 `CodeMap` 只增不减引发的 GB 级内存泄漏：恢复按 `WasmModule` 独立持有 `Engine`/`Linker`、启用 `CompilationMode::LazyTranslation`、收紧空闲实例池与大内存实例缓存上限（`MAX_POOLED_INSTANCE_MEMORY_BYTES = 8 MiB`、`MAX_IDLE_INSTANCES = 2`、`DEFAULT_IDLE_RECLAIM = 30s`、`DEFAULT_LAZY_MODULE_EVICT_AFTER = 120s`）。
- 修复清理缓存（`clear_cache`）直接清空内存模型索引及后台模型刷新偶发失败将状态置为 `Error` 导致「供应商/模型」直连短暂报 `404` 的问题：改为原地标旧并保留内存可用模型服务，并区分直连格式未命中时的 404 提示文案。
- 修复 macOS 桌面端冷启动因未安装字体名触发 `cpui-render` 全盘扫描系统/用户字体集合导致启动卡顿 10–16 秒与约 800 MB 内存峰值的问题：新增基于 CoreText 的零依赖字体预检（`zenpie_x::system_font`），在加载与探测精选字体前过滤缺失字体族。
- 修复 macOS 全高内容视图窗口红黄绿交通灯偏上、与 52pt 顶栏控件不对齐的问题：在 `macos_backdrop` 挂载无底部分隔线的统一风格 `NSToolbar`（`NSWindowToolbarStyleUnified` / `IconOnly`）并同步刷新标题栏内边距，使交通灯与顶栏导航、搜索框垂直居中对齐。
- 修复未安装目录增强插件或缺少 `recommended` / `is_latest` 元数据的小规模直连聊天供应商（如 DeepSeek）首次添加密钥后初始白名单为空、启用模型数为 `0` 的问题：区分显式不推荐与元数据缺失，对 ≤8 个非日期快照聊天模型的小目录默认预启用，并在首次发现为空目录时跳过写入空 Allowlist。
- 修复 macOS 主应用与托盘面板分离后 Dock 栏出现双图标，以及关闭主窗口后点击 Dock 图标先消失再滑出的轮转闪烁问题：将托盘隔离为内嵌辅助包 `ZenPie.app/Contents/Helpers/ZenPieTray.app`（独立 `CFBundleIdentifier` 与 `LSUIElement = true`，先内后外签名），主应用 `ZenPie.app` 恢复原生 `Regular` 行为，统一托盘、主界面、开机自启与网关的可执行文件路径解析，并保留运行时 `Accessory` 策略守卫兼容开发态与旧包。
- 修复 macOS 已签名 `.app` 包执行 OTA 自动更新后因更新助手被拷贝出包外遭 AMFI `SIGKILL` 及单二进制覆盖破坏 `_CodeSignature` 遭 Gatekeeper 拦截导致无法启动的问题：Unix/macOS 下改为原路径运行更新助手并增加启动存活校验；位于 `.app` 包内时自动改用官方签名公证的 `.dmg` 整包原子替换与 `codesign --verify --deep --strict` 验签，同步更新 `Info.plist` 与内嵌辅助包并在健康检查失败时自动回滚。

## [0.2.4] - 2026-12-24

### Added

- 插件宿主新增 `host::asset-read` 只读资产读取导入（ABI 1.0 / 1.1，`assets/` 目录白名单校验与 2 MiB 上限），支持多个声明式插件共享同一套 Core Wasm 运行时。
- 插件市场索引升级至 v2 拆分结构（`schema_version = 2`）：默认官方源迁移至 GitHub Pages（`https://zenappdev.github.io/zenpie-plugins/index.json`），支持按插件拆分的独立多版本详情（`plugins/<id>.json`）与 ETag 缓存、按宿主版本自动选择最高兼容发布版本，以及独立图标路径解析。

### Changed

- 桌面端全量覆盖层与表单交互（含密钥编辑、自定义供应商、OAuth 登录与 MCP 授权等）从居中对话框卡片恢复为右侧全高滑出抽屉。
- 概览页「实时流转」拓扑节点与底部流转条接入真实 AI 工具与供应商矢量 SVG 图标（含圆角图标徽章与角落实时状态指示点）。

### Fixed

- 修复 Wasm 插件首次编译加载时的互斥锁自死锁（`Shared::build` 在 `match` 表达式中持有 `modules` 锁并再次加锁写入），导致含 `eager` 插件的网关启动卡死、端口未监听与桌面端持续提示本地服务未就绪的问题；同步收紧全仓 `match`/`if let` 条件表达式中的锁守卫作用域，启用 `clippy::significant_drop_in_scrutinee = "deny"`，并将 `WORKER_THREAD_STACK_SIZE` 提高至 2 MiB。

## [0.2.3] - 2026-12-24

### Changed

- 全仓精简 30%+ 代码量（`cargo fmt` 后总行数 `292,137 -> 204,200`，`-30.10%`；非空非纯括号实质 Rust 行 `220,459 -> 153,838`，`-30.22%`），并将 `desktop-widgets` 与 `desktop-pages` 合并回 `crates/zenpie-desktop/src/ui/`。
- 热路径性能优化：Windows 下以 Win32 `GetTimeZoneInformation` / `RegGetValueW` / `OpenProcess` 替换 `reg.exe` 与 `tasklist.exe` 子进程探测（基准分别提升 `155,762x` 与 `94,126x`）；`MasterKey` 预派生 HKDF 密钥（`seal+open` 提升 `1.68x`）；`zenpie-x::json` 保持单态化防膨胀并在热路径接入 `from_value_direct`/`to_value_direct`（`2.48x`）；`WasmRuntime` 共享 `Engine`/`Linker` 并启用实例池、内联非流式快路径与 `O(1)` `BodyTable`（真实插件重复调用提升 `85.8x`）；`Shared::network` 改用 `ArcSwap<NetworkConfig>`，补充零拷贝 `InboundRequestMeta`、批处理 `EditStructured`、元信息防抖落盘、目录索引缓存与桌面端视口行上限。
- 精简第三方依赖与工具链：`Cargo.toml` 直接外部依赖 `41 -> 25`（移除 `thiserror`、`wasmparser`、`jsonc-parser`、`tempfile`、`dunce`、`base64`、`subtle`、`zip`、`tar`、`tracing-subscriber`、`clap`、`embed-resource`、`wat`、`wit-parser`、`cargo-deny`，关闭 `rustls/logging`），`Cargo.lock` `471 -> 429`，无头版依赖树 `234 -> 207`，桌面版 `304 -> 273`；升级 `mimalloc` 至 `3.7.3`；保留 `opt-level = "s"` 于桌面/CLI 冷路径包，Windows x64 发布包较 `v0.2.2` 缩小 `15.66%`（zip `14.11 -> 11.90 MiB`，GUI 裸体积 `26.70 MiB`，无头裸体积 `14.71 MiB`）。
- 移除 `rust-toolchain.toml`、`deny.toml`、旧测试与依赖守卫门禁及 `.github/workflows/harness.yml`；`scripts/release/` 14 个脚本合并为单一 `scripts/release.py`（全仓唯一 `.py`）；CI `checks` 精简为 `cargo fmt --all --check`、`cargo check --workspace` 与 macOS 交叉检查；清理全仓 `#[allow(...)]` 属性与代码注释。
- 控制通道切换为同端口（`:3626`）WebSocket 多路复用（`GET /api/v1/ws`），二进制帧支持 1 字节原始/gzip 封包，并移除 0.2.2 之前的旧版回退路径；`AdminClient` 启用 HTTP/1.1 ALPN 升级与 `WsMux` 复用事件流，修复托管节点 `workspace_monitor` 旁路。
- 优化推理单条消息热路径：新增 `InboundRequestMeta` 单遍元数据解析与字节级 `splice_top_level_model`，按需延迟解析完整 JSON；`zenpie-host` 增加快路径字节拼接与 `invoke_value` / `parse_raw_slot` 减少重复编解码；成功路径 `report_outcome` 改为异步上报，流中断上报合并入完成收尾，无活跃观察者时跳过计价与事件负载构建。
- 优化 MCP 与 Skills 性能及内存：实例级 `McpCatalogCache` 以 `Arc<Vec<CatalogEntry>>` 缓存目录并按 `mcp`/`provider_models`/`peers`/`Slot::Tools` 代次精确失效，`progressive_resolve` 在宿主侧优先精确匹配 `name`/`id`；`tool_schema` 优先复用已填充 schema 并通过 `join_all` 并发拉取未缓存 schema；`mcp_stdio` 改用所有权 `StdioRequest` 与缓冲区收缩；`remote_agent` 阻塞文件 IO 迁入 `spawn_blocking` + `RwLock` 并限制目录遍历深度/条目数；`skills_external` 改用 48 KiB 有界头部读取、规范路径提前去重与单遍扫描；`skills_library` 按 `(mtime, len)` 缓存 `Arc<Library>`；桌面端 `agent_sync` 在 `FullTakeover` 下复用单次巡检结果并以 `Arc<SkillRefTable>` 共享引用表。
- 优化网关与桌面端常驻内存：`zenpie` 主进程配置 `mimalloc` 主动回收（`purge_decommits=1`、`purge_delay=50`、`arena_purge_mult=2`）；`wasmi` 收紧 `DEFAULT_IDLE_RECLAIM`（30s）、`DEFAULT_LAZY_MODULE_EVICT_AFTER`（120s）、`MAX_IDLE_INSTANCES`（2）、缓存栈（1）与最大栈高（256 KiB），并支持对包括 `Activation::Eager` 在内的全部空闲 Wasm 插件执行冷驱逐与按需懒唤醒；`ProviderModelsStore` 改为 `Arc<ProviderModelsEntry>` 共享并写出紧凑 JSON，`media` 复用统一解析入口；`protocol.capabilities` 优先走元数据缓存，启动时按需跳过无任务目录刷新；HTTP 客户端收紧空闲连接池并接入空闲回收循环；`DirStorage` 易失缓冲按需收缩，`scan.rs` 改为 64 KiB 流式摘要；OTA、`proxy/client.rs` 与 `daemon.rs` 统一复用 `FULL_ROOTS`；桌面端离开日志页时释放 `LogsWorkspaceState` 与尾部内容缓冲。

### Fixed

- 修复预发布 / 测试版（RC）更新日志缺失：`OtaStatus` 新增 `installed_release_notes` 在升级对账清理 `offer` 时保留已安装版本的远程发布说明；更新弹窗在 `Downloading`/`Ready` 状态回退读取 `offer.release_notes`，关于页在内置 `CHANGELOG.md` 命中回退提示时展示已保存的远程发布说明；CI 工作流 `release-build` 改为依赖 `[release-plan, release-tag]`，确保构建与上传资产前已附着 `release-notes.md`。

## [0.2.2] - 2026-12-23

### Changed

- 重构计费模式、费用归因与多维用量明细：扩展 `BillingMode::parse` 并新增 `BillingMode::from_provider_descriptor`，将 `coding` / `agent_plan` / `step_plan` / `builder` / `personal` / `nexus` 等套餐归类为 `subscription`，将 `local` / 回环地址 / `ollama` 归类为 `local`，并支持按 KeyPool `sk-cp-` 前缀识别订阅套餐；推理请求默认归类为 `Chat`，仅在实际发生工具调用或联网搜索后升级为 `ToolUse` / `WebSearch`，同时在携带工具定义时保留压缩、标题、摘要、自动检查与建议等辅助用途识别；`RequestTrace` 新增可选字段 `cache_saved_usd`、`purpose`、`purpose_tag`、`billing_mode`、`route_name`、`provider`、`key_label`、`cache_write_1h_tokens`、`first_text_ms`、`generation_ms`；`UsageSummaryDto` 新增 `avg_thinking_ms`，`UsageTracesQuery` 新增 `range` / `now_ms` / `day_start_ms` / `tz_offset_mins` 筛选；同步升级 `observer-usage`（0.2.2，含账本 v2→v3 自动迁移）与 `observer-budget`（0.1.1），修复桌面端 KPI 卡片、明细表阈值与展开/收起、费用趋势图图例、请求行标签及下钻筛选。
- 升级远程控制传输与实例切换且保持与 v0.2.1 双向兼容：网关管理 API 新增纯 Rust `flate2` gzip 中间件（`>= 1024 B`，跳过 SSE），`AdminClient` 启用 `Accept-Encoding: gzip` 解压；新增 `GET /api/v1/workspace/bootstrap` 与 `GET /api/v1/workspace/monitor` 单往返聚合接口，客户端遇到 `404`/`405`/`501` 自动回退旧接口；桌面端启用系统根证书、代理路由（开启代理时）、TCP keepalive（15s）、连接池空闲保活（90s）、HTTP/2 keepalive（20s/10s）、15s GET / 60s 写超时与 45s SSE chunk 超时；`peer.state_changed` 仅在 `(health, last_error, instance_id)` 变化时发送并路由至轻量 `SseAction::Peers`；`storage_stats` 增加 30s 异步外缓存；工作区切换与服务列表刷新改为非阻塞后台任务，配合 `workspace_gen` 代次围栏、并发 `tokio::join!` 拉取、80ms SSE 防抖、`hello`/revision 去重、1.5s 监控节流，并支持对已断开的当前远程实例直接点击重连。
- 优化网关、宿主与桌面端热路径性能并减少重复代码：`zenpie-host` 在 `body-read-chunk` 增加同步 `try_next_chunk()` 快路径并使用零堆分配单写端 `ActiveWriters` 追踪；修复 `TelemetrySpec::post_ttft_signal_keys`（移除 `"type"` 通配键、纳入 `reasoning_observed_rules`、解除 `reasoning_observed` 快路径阻塞）；`Shared` 增加按 `(revision, discovery_generation, candidates)` 键控的 `usage_plugin_cache`；`flow_canvas` 缓存 `FlowSnapshot` 并用栈数组替代贝塞尔曲线 `Vec<Vec2>` 分配；消除 `logs` 与 `about` 每帧 `ui.local()` 深拷贝以及 `chrome`/`about` 的 `Bitmap` 克隆；移除 `ShellView::render_ui()` 中重复的 `poll_updates()`；抽取 `overview` 与 `usage/requests` 共用的 `render_selected_trace_modal`；托盘快照复用 `format_timestamp_hms`。

## [0.2.1] - 2026-12-23

### Added

- 模型费用精确统计与未计价提示：网关按用户覆盖价、本供应商价目、跨供应商模型表、models.dev 目录刊例（`tools-model-catalog` 新增 `model-catalog-pricing` 批量查价）逐级解析单价并优先采用上游自报 `usage.cost`，统一缓存分档与 1h 缓存写计价口径；用量插件支持 `model_prices` 自定义单价规则与价格瀑布兜底，新增 `has_pricing` / `unpriced_requests` 统计，请求列表、总览 KPI 与详情抽屉展示单次实付/刊例折算及未计价状态。
- 桌面端 Google 风格视觉体系与小窗口交互：主题收敛为 4 套 Google 配色（`GoogleBlue` / `GoogleGreen` / `GoogleIndigo` / `GoogleNeutral`）搭配浅色/深色/跟随系统，移除旧玻璃/渐变皮肤与独立强调色矩阵；引入 `surface_card`、`tonal_card`、`filter_chip`、`banner_card`、居中模态小窗口（`ModalSize` / `modal_window*` / `modal_header_bar` / `modal_footer_bar`）与纯 `cpui::Painter` 图表原语（`render_time_series_bar_chart`、`render_attribution_bar_rows`）；全部抽屉、可折叠导航组及双栏列表迁移为扁平 Google 导航 + 全宽卡片网格 / 居中对话框。
- 智能无感同步：`local/desktop-prefs.json` 纳入 `schema_version` 同步字段；默认 `LatestWins` 策略下按 JSON `schema_version` 优先覆盖旧版本并在时间相同时优先保留本机版本，`sync_status` 与 `sync_fetch` 遵守配置策略而非强制暂停冲突；「备份与同步」页精简为「检查更新 / 仅拉取 / 立即同步」并统一双向同步后的本地配置热重载。
- 全新「用量与额度」与「用量用途」分析页：新增 `UsagePurpose`（14 类用途归因）、`BillingMode`（`payg` / `subscription` / `free` / `local`）、时间范围（`24h` / `今日` / `7天` / `30天` / `全部`）与计费模式筛选条、4 卡片 KPI 摘要（实付 vs 标价折算、缓存节省金额、日/月预算进度条、P95 延迟与输出速度）、7:5 用量趋势柱状图与用量用途归因条、9 维拆解表（按用途 / Agent / 模型 / 供应商 / 路由 / API Key / 计费模式 / 上下文构成 / 工具，支持点击穿透筛选请求列表）及预算规则卡片；请求详情小窗口展示用途标签、计费模式、路由命中、请求 vs 生效思考强度、1h 缓存写入与费用明细。
- 统一 OTA 状态机与插件自动更新体系：新增 `zenpie_x::ota::{OtaDriver, OtaStatus, OtaLock, BlockedVersions, PendingHealth}` 持久化状态与原子锁（支持断点续传、20 秒启动健康检查、启动失败自动回滚并拉黑故障版本、Homebrew/Scoop 外部包管理器检测）；桌面顶栏统一软件与插件更新状态胶囊并新增紧凑型「软件与插件更新」小窗口，支持实时下载字节进度条、版本亮点预览与安全插件一键升级；插件自动更新新增官方源校验、退避抑制状态（`auto-update-state.json`）、`DELETE /api/v1/plugins/{id}/update/staged` 清理与 `POST /api/v1/plugins/{id}/rebind-source` 切回官方源。
- `zenpie-api` v2 用量与预算协议及 `GET /api/v1/usage/budget`、过滤版 `usage/summary` / `usage/traces` 接口，配套 `zenpie-host` 持久化 `DirStorage` CAS 原子更新；`zenpie-plugins` 同步升级 `observer-usage`（0.2.1，`usage-v2.json` 分小时聚合与全维筛选、自定义单价与未计价统计）、`observer-budget`（0.1.0，统一消费规范计费字段与 `budget-status` 动作）、`observer-otel`（0.0.6，上报完整用途/计费/缓存属性）与 `tools-model-catalog`（0.0.8，新增 `model-catalog-pricing` 批量查价并保留 1h 缓存与分层定价、IMF-fixdate 解析及聚合器目录补全）。
- AI 工具声明式能力矩阵（`AgentCapabilities`：`model_support` / `supports_mcp` / `supports_reasoning_effort` / `rules_paths` / `launch` / `auth_delivery`）：`agent-agy` 声明 `ModelSupport::None`、`agent-cursor` / `agent-trae` 声明 `Manual`、`agent-aider` 声明 `supports_mcp: false`；桌面端 AI 工具详情、全局默认策略与托盘浮窗按能力动态显隐模型配置、思考强度、终端启动卡片与动态规则文件名（如 `GEMINI.md`、`CLAUDE.md`、`AGENTS.md`），并在页首以横幅展示 `auth_delivery.notice`。

### Changed

- 设置导航改为可展开/收起菜单分组，远程服务器收纳进设置二级菜单并重构为服务器列表 / 部署与运维双视图，统一 8 套表面色板与卡片式布局；总览流转图在无模型/agent 节点时不再显示待机说明文字与引导标签。
- 桌面端顶部栏与侧边栏改版：顶栏搜索框、工作区切换器与更新状态提示升级为胶囊形态；侧边栏导航采用 MD3 胶囊激活态与折叠居中 `52×32` 胶囊指示器，移除纵向树状连接线；托盘浮窗面板与更新提示统一对齐 Google 表面层级与色调。
- 网关推理与插件边界加固：无密钥本地/自建供应商（`allows_anonymous_auth`）保留可见与可路由；按请求追踪 KeyPool 租约并支持 401/402/403/429 池内密钥轮换与 60 秒限额冷却；执行 `HttpPolicy::allow_plain_http` 策略；网关插件变更统一经 `Shared::on_plugin_mutated` 递增 revision 并清理路由、目录、额度与协议缓存，同时在桌面端 `Update::LocalPlugins` / `Update::Snapshot` 变化时清理前端插件 UI 与精选目录缓存；本地插件变更写入单调 `data/plugins/.local-rev` 供桌面会话与托盘感知。
- 全部 20 款 AI 工具插件（`zenpie-plugins` `kit/src/agent*` 与 `agents/*`）无条件启用清理钩子、UTF-8 BOM 剥离、所有权守卫 `plan-unsync` 与显式清空 `reasoning_effort`，并支持 Windows OneDrive 路径下的 PowerShell Profile 发现、NTFS Junction 校验与 JSONC/TOML/YAML 基线恢复。
- 构建工具链切回 Rust `stable`（移除 `.cargo/config.toml` nightly 并行前端参数），CI 与 Docker 镜像同步切换以复用标准稳定版编译缓存；发布配置恢复最高性能 `opt-level = 3` + `lto = "fat"` + `codegen-units = 1` + `panic = "abort"` + `strip = "symbols"`，Windows MSVC 发布构建开启 `/OPT:REF` 与 `/OPT:ICF`。
- 消除桌面端 `cpui::Container::children`（1,900+ 处调用）、高频泛型 UI 辅助函数、管理端 HTTP 客户端及 `wasmi` 宿主调用的泛型单态化膨胀；全仓 JSON 编解码统一收敛到 `zenpie_x::json` 单一 `SliceRead` + `Vec` 后端并移除 `axum` 的 `json` 特性，桌面端发布体积从约 52.7 MB 降至约 24.5 MB（压缩包约 10.1 MB），发布链接耗时大幅缩短。
- 清理全仓死代码、冗余依赖及臃肿的 E2E 与离线视觉探测测试；合并脱控进程拉起、阻塞 IPC、ISO-8601/RFC-3339 时间解析、耗时格式化、弹窗窗口控制、JSONC 去注释、十六进制解码、本地守护进程辅助、网关请求头解码、声明式表单字段辅助、Windows 窗口枚举与 macOS Objective-C FFI 重复实现。

### Fixed

- 修复请求回滚同步后桌面端 `Update::Agents` 重新复活已删除 `last_snapshot` 的问题；修复桌面端手动触发下载与后台更新进度不同步的问题。
- 修复供应商额度缓存后台刷新误清冷却/重置状态或丢失原生币种/积分单位的问题；修复无档位思考模型被错误补齐 `["low","medium","high"]` 与聚合器目录名称丢失前缀的问题；修复路由别名状态分裂、`select_cas` 复活已清除故障与 `router-auto` 默认路由回退问题。
- 修复 Windows Stdio MCP 命令解析与环境变量白名单缺失，新增带空闲回收的 `init_steps` 会话池与脱敏 stderr 截断；修复 MCP OAuth 2.1 401 响应式单次刷新、`tools/call` N+1 扇出、`Bearer Bearer` 重复拼接与 `claude mcp add` 参数解析；统一 Skills YAML frontmatter 解析、允许带 `.` 的技能 ID 与受限二进制资源安装。
- 修复 `zenpie-plugins` 生态全量审计问题：`core/protocol-bridge`（0.0.12）修复 Anthropic 思考预算输出余量、多块 `ThinkingSignatureDelta` 签名损坏、无头流式 JSON 误判与 `ws_emulate` 错误吞没；34 款模型供应商插件修复流式管线死锁、配额耗尽识别、OAuth 刷新锁与分页拉取；`middleware-redact`（0.0.10）修复嵌套 JSON 工具参数脱敏、占位符边界与主密钥并发竞态；`servers/zenpie-browser` 修复 Host/Origin 严格校验、`--upload-root` 路径校验与弹窗等待泄漏；`tools-web-search`（0.0.10）、`tools-media-gen`（0.0.7）、`tools-git-sync`（0.0.7）及网关对应模块修复 KeyPool 轮换、视频路径校验与签名绑定、首次同步冲突保护与远端删除同步。
- 修复 macOS CI 与发布流程：GitHub Actions 切换至 `macos-15` 运行器并增加 `aarch64-apple-darwin` 交叉 `clippy` 检查；修复 `macos_activation` 两处 Objective-C ABI 返回值类型不匹配及 `x86_64` / `clippy` 编译问题；DMG 打包与 Apple `notarytool` 公证增加重试与强制卸载兜底。
- 修复桌面端托盘与单实例 IPC 收到外部唤醒时未触发 `cpui` 界面唤醒的问题。

## [0.2.0] - 2026-12-22

### Changed

- 桌面端拆分为三个独立进程模式：`zenpie serve` 保持纯无头后台网关；新增 `zenpie --tray` 常驻托盘进程，只挂系统托盘图标与按需浮窗、不创建主界面视图，macOS 下设为 Accessory 仅驻留菜单栏；开机自启默认开启并统一指向 `--tray`（首次运行自动注册，托盘启动时自动拉起本地网关；macOS 改用带 `--tray` 参数的 LaunchAgent，并兼容旧登录项 AppleEvent 自动路由到托盘，用户显式关闭后不再强开）。
- `zenpie --gui` 改为独立主界面进程：点托盘或图标启动，macOS 下为 Regular 显示 Dock 图标；关闭主窗口即同步保存当前页与窗口位置/最大化状态并直接退出主界面进程，操作系统回收界面内存与显存，托盘与本地服务继续后台常驻，下次冷启动直接连接本地网关并恢复上次页面。

- `cpui`、`cpui-desktop`、`cpui-icons` 升至 0.4.3：Windows 移除 D3D11/DXGI 交换链并恢复 GDI 呈现，修复浅色背景文字偏细、深色偏粗、非整数 DPI 发虚及 Windows 11 MPO 悬停抖动，同时修复 X11 输入法 `COMPOUND_TEXT` 崩溃。
- `wasmparser` 对齐 `wasmi 2.0.6` 内部使用的 0.228（`wat` 精确固定 1.228.0、`wit-parser` 对齐 0.228），消除构建图中两份 `wasmparser` 并存；Windows 下 `zenpie` 的 `windows` crate 统一到与 `cpui` 一致的 0.62，移除整套重复的 `windows 0.101` 依赖。
- 编译优化参数（`opt-level`、LTO、`codegen-units`、`panic` 等）保持不变；桌面模型层 `desktop-model` 的唤醒槽改为通用闭包回调，不再依赖 `cpui`。
- 清理无调用方的公开接口与死代码（`AdminClient` 的 `discover`/`discover_with_mode`/`check_updates`/`check_updates_with_mode`/`healthz`、`verify_secret`、`KeyReport` 别名等），收窄 `probe` 内部类型可见性，`scan_dir` 不再冗余克隆 `Manifest`；协议列表推导、IPC `{ok}/{err}` 响应解码、KeyPool 结果映射与配置写盘等重复实现合并复用。

## [0.1.9] - 2026-12-21

### Changed

- 构建工具链切换到 Rust `nightly` 渠道并启用并行前端（`-Zunstable-options --jobs-frontend=8`），CI 与 Docker 镜像同步开启；`wasmparser` 升至 0.264、`cpui` 升至 0.4.2、`windows` 升至 0.101。
- AI 工具思考强度只在用户在 ZenPie 中改动时下发并写入配置（`agent-claude` ≥ 0.0.13），同步不再覆盖 Claude Code 内 `/effort` 的手动选择；未显式配置强度时不再默认下发 `high`。

### Fixed

- 托盘浮窗顶部 4 个标签页按文字宽度自适应，文字放大放不下图标时隐藏图标，不再截断标签文字。

## [0.1.8] - 2026-12-19

### Added

- 界面动效：应用启动与切换页面时内容淡入上浮，侧边栏导航分组展开/收起带高度与透明度过渡，全部右侧抽屉（追踪详情、协议引擎、Agent 模型选择与模型列表、插件与技能面板等）统一滑入淡入，确认/审批/密钥录入弹窗与托盘弹窗打开时淡入上浮，并遵循「减少动画」偏好。
- 「总览 → 最近请求速览」改为卡片式列表：逐条展示输入 / 缓存读取 / 思考 / 输出 Token 组成、思考耗时、首字延迟、总耗时与生成速度，并显示思考强度徽章。
- 「用量与额度」页新增「Token 组成与思考」卡片：以堆叠占比条拆分非缓存输入、缓存读取、思考与输出 Token，并展示平均思考耗时、平均首字延迟、平均总耗时与输出速度；KPI 卡片与供应商额度卡片视觉升级。
- 首次启动新增 OOBE 引导弹窗：默认勾选预装 `tools-git-sync`、`observer-usage`、`tools-model-catalog` 三个核心插件，并可一并开启「自动更新（含测试版）」与「开机自动启动」，确认后自动安装所选插件并保存偏好；「自动更新」开关同时作用于应用与插件。
- 「路由与转发」导航项与命令面板入口改为仅在启用路由插件时显示，未安装路由插件时不可访问该页。
- 模型供应商：聚合供应商（如 ZenMux）的模型按基础模型合并分组并排序，点击基础模型展开 / 收起各供应商变体（`:provider_slug`）；AI 工具的模型选择器同样按组展示并按名称排序（需 `provider-zenmux` ≥ 0.0.9）。
- AI 工具详情（Claude Code）：新增「档位模型」可分别为 Opus / Sonnet / Haiku 与子代理指定模型（未指定时跟随主模型），并新增「Git 提交署名」可关闭或自定义 Claude Code 的 `Co-Authored-By` 署名；同步策略持久化并随网关配置下发（需 `agent-claude` ≥ 0.0.11）。
- 多设备同步：新增同步自动更新偏好（`local/update-prefs.json`）与各 AI 工具插件设置（`local/agent-settings.json`），桌面偏好白名单补齐插件页分类、列表筛选与选择状态、供应商额度卡片排序与隐藏；拉取到本机后立即应用到界面。

### Changed

- 插件自动更新默认开启：`update-prefs.json` 没写这一项时按开启处理，新安装与 OOBE 确认后都会自动更新插件；已经明确保存为关闭的保持不变，可在「设置 → 关于」里调整。
- 常规插件批量自动 / 一键更新后自动触发 Harness 同步：供应商或工具类插件更新先刷新模型与路由再写入，其余插件更新直接全量重同步；自动同步只针对已打开接管开关的 Harness：没打开开关（含从未设置过）的 Harness 一律不写入，插件更新后也不会自动接管。
- 合并重复实现：插件仓统一上游路径路由表（`kit::provider::match_upstream_url` / `resolve_aggregator_url`）与种子模型目录构造（`kit::catalog::seed_catalog_models`），复用 `form_encode_component`、`bare_model_id`、`is_safe_gateway_path`、`is_bidi_or_invisible`、`valid_media_operation_id` 与 YAML 嵌套键读取、OpenAI 解码文本提取；主仓合并技能快速路径解析、品牌名清理、PowerShell 单引号转义、启用槽位插件查询、托盘 MCP 查找、本地插件宿主查找与元数据请求发送辅助。
- 合并重复实现：`WebSearchMode` 枚举只保留 `zenpie-api` 里的一份（`zenpie-core` 改为直接转出），并删掉网关的 `api_web_search_mode` / `core_web_search_mode` 互转函数；密钥池「有 Key 就更新、没有就新增」的写入合并为 `upsert_pool_secret`；网关不再整份复制用完即弃的大对象——协议能力缓存命中后共享同一份 `CachedCapabilities`，远程服务器目录改为共享引用（`PeerRuntime.catalog` 用 `Arc`），MCP 插件返回的目录数组直接取走使用而不深拷贝，反射工具索引借用 `ReflectedTool` 而不逐个克隆。
- 流转图请求脉冲改为全阶段往返动画：Routing / Thinking / ToolCalling / Answering 期间持续沿「Harness → 中转 → 模型供应商」去程与回程循环（去程用阶段色、回程绿色），思考阶段不再停止流转；流转图底部最近请求三行的模型名上限由 22 字符放宽到 64 字符。
- 清除全库 Rust 代码注释；合并重复实现：抽屉滑入进度统一由 `slide_over_progress` + 进度化 `floating_page_drawer` 计算，弹窗遮罩统一为 `modal_scrim`，条件挂载组件的入场动画统一为 `entrance`。
- Claude Code 接入（需 `agent-claude` ≥ 0.0.11）：清理旧版 `CLAUDE_CODE_AUTO_MODE_SERVER`；同步时默认开启 YOLO 免确认模式（写入 `permissions.defaultMode = "bypassPermissions"`、`permissions.disableAutoMode = "disable"` 与 `skipDangerousModePermissionPrompt: true`），可在 AI 工具详情关闭，关闭、解绑或关闭「同步模型配置」时清掉 0.0.9 版或当前版本写下的整组，用户自己设置的权限项不动。
- 网关在连续空闲 10 秒后主动回收插件空闲实例并触发分配器内存回收，释放请求高峰后仍被分配器保留的已释放内存。
- 发版工作流统一使用 `dist` 构建 profile 与 `release-<target>` 的 rust-cache 键，让 RC 与正式版共用编译缓存；PR 检查、Core/Host/Gateway 构建与 RC 发版构建在同仓库的 PR 和手动触发时也保存缓存（fork 的 PR 只恢复不保存，构建失败也照样保存），下一次推送接着上一次已下载、已编译的依赖继续，不再每次从头构建；`main` 每次合并后都会刷新 PR 检查用的缓存，新开的 PR 第一次就能接上。
- 升级 `cpui`、`cpui-desktop`、`cpui-icons` 至 0.4.0 并改为从 crates.io 获取依赖：新增 2D 缩放与平移变换、逐效果动效偏好、只读描述列表与一批新图标；修复 Windows 输入法组合窗口位置、候选窗口裁剪与输入状态切换问题，修复 Windows 单实例命名管道重叠问题；空闲时跳过无变化帧并释放闲置渲染器内存。
- 「Harness」相关文案与页面标题恢复为「AI 工具」与「工具配置」，导航、托盘、设置页与 README 同步调整。
- 托盘浮窗与快捷菜单收窄至 400px / 224px，用量与请求列表只显示模型名不再显示供应商前缀；AI 工具行不展示供应商前缀，模型展示前移并修复插件图标。
- Windows MSVC 构建增加 `/DEBUG:NONE` 链接参数，关闭调试目录与符号输出。

### Fixed

- 修复侧边栏导航分组展开后子项不显示、「设置」分组点开为空：展开动画的裁剪容器在没有尺寸时高度为 0，子项被整体裁掉；现在只在动画进行中裁剪，高度取内层内容的真实高度。
- 修复首次连接同步仓库的设备把本机默认配置推上去覆盖仓库：从没同步过的设备现在以仓库为准，两端都有的文件一律采用仓库版本并拉到本机，只发布仅本机才有的文件；仓库为空时仍由本机首次推送。
- 修复桌面端导航布局测试未显式启用路由可见性导致的失败。
- 请求详情日志的「模型对话 / 工具调用 / 异常」筛选改为持久化状态且条件互斥：工具调用只归入工具调用，模型对话不再包含工具调用，异常同时覆盖跨区回退与失败/被拦截的跳转。
- 修复请求页筛选「全部 / 模型对话 / 工具调用 / 异常」失效：带 `:provider_slug` 后缀的正常请求不再被误判为模型不一致或异常；总览「最近请求」与请求详情共用同一套模型不一致规则并直接在列表显示警告。
- 修复 Claude Code 恢复会话时模型被改回默认：未显式指定档位模型时不再写入 `ANTHROPIC_DEFAULT_*_MODEL` 与 `ANTHROPIC_SMALL_FAST_MODEL` 并清理旧值，同步保留 `/model` 选择的有效模型与已配置的档位名，自动同步不再覆盖用户选择（需 `agent-claude` ≥ 0.0.11）。
- 修复 AI 工具与供应商图标显示为黑色或缺失：按插件品牌色着色，AI 工具列表读取插件自带图标（Claude Code 等）。
- 请求详情支持 499 取消说明：网关记录客户端取消时所处阶段（等待首字 / 思考中 / 调用工具 / 输出中 / 等待响应），请求详情直接显示具体原因。
- 修复同步拉取外观偏好后未立即生效的问题：主题、强调色、字体与缩放等偏好在导入后即时刷新界面。

## [0.1.7] - 2026-12-18

### Added

- 界面动效：应用启动与切换页面时内容淡入上浮，侧边栏导航分组展开/收起带高度与透明度过渡，全部右侧抽屉（追踪详情、协议引擎、Agent 模型选择与模型列表、插件与技能面板等）统一滑入淡入，确认/审批/密钥录入弹窗与托盘弹窗打开时淡入上浮，并遵循「减少动画」偏好。
- 「总览 → 最近请求速览」改为卡片式列表：逐条展示输入 / 缓存读取 / 思考 / 输出 Token 组成、思考耗时、首字延迟、总耗时与生成速度，并显示思考强度徽章。
- 「用量与额度」页新增「Token 组成与思考」卡片：以堆叠占比条拆分非缓存输入、缓存读取、思考与输出 Token，并展示平均思考耗时、平均首字延迟、平均总耗时与输出速度；KPI 卡片与供应商额度卡片视觉升级。
- 首次启动新增 OOBE 引导弹窗：默认勾选预装 `tools-git-sync`、`observer-usage`、`tools-model-catalog` 三个核心插件，并可一并开启「自动更新（含测试版）」与「开机自动启动」，确认后自动安装所选插件并保存偏好；「自动更新」开关同时作用于应用与插件。
- 「路由与转发」导航项与命令面板入口改为仅在启用路由插件时显示，未安装路由插件时不可访问该页。
- 模型供应商：聚合供应商（如 ZenMux）的模型按基础模型合并分组并排序，点击基础模型展开 / 收起各供应商变体（`:provider_slug`）；AI 工具的模型选择器同样按组展示并按名称排序（需 `provider-zenmux` ≥ 0.0.9）。
- AI 工具详情（Claude Code）：新增「档位模型」可分别为 Opus / Sonnet / Haiku 与子代理指定模型（未指定时跟随主模型），并新增「Git 提交署名」可关闭或自定义 Claude Code 的 `Co-Authored-By` 署名；同步策略持久化并随网关配置下发（需 `agent-claude` ≥ 0.0.11）。
- 多设备同步：新增同步自动更新偏好（`local/update-prefs.json`）与各 AI 工具插件设置（`local/agent-settings.json`），桌面偏好白名单补齐插件页分类、列表筛选与选择状态、供应商额度卡片排序与隐藏；拉取到本机后立即应用到界面。

### Changed

- 插件自动更新默认开启：`update-prefs.json` 没写这一项时按开启处理，新安装与 OOBE 确认后都会自动更新插件；已经明确保存为关闭的保持不变，可在「设置 → 关于」里调整。
- 常规插件批量自动 / 一键更新后自动触发 Harness 同步：供应商或工具类插件更新先刷新模型与路由再写入，其余插件更新直接全量重同步；自动同步只针对已打开接管开关的 Harness：没打开开关（含从未设置过）的 Harness 一律不写入，插件更新后也不会自动接管。
- 合并重复实现：插件仓统一上游路径路由表（`kit::provider::match_upstream_url` / `resolve_aggregator_url`）与种子模型目录构造（`kit::catalog::seed_catalog_models`），复用 `form_encode_component`、`bare_model_id`、`is_safe_gateway_path`、`is_bidi_or_invisible`、`valid_media_operation_id` 与 YAML 嵌套键读取、OpenAI 解码文本提取；主仓合并技能快速路径解析、品牌名清理、PowerShell 单引号转义、启用槽位插件查询、托盘 MCP 查找、本地插件宿主查找与元数据请求发送辅助。
- 合并重复实现：`WebSearchMode` 枚举只保留 `zenpie-api` 里的一份（`zenpie-core` 改为直接转出），并删掉网关的 `api_web_search_mode` / `core_web_search_mode` 互转函数；密钥池「有 Key 就更新、没有就新增」的写入合并为 `upsert_pool_secret`；网关不再整份复制用完即弃的大对象——协议能力缓存命中后共享同一份 `CachedCapabilities`，远程服务器目录改为共享引用（`PeerRuntime.catalog` 用 `Arc`），MCP 插件返回的目录数组直接取走使用而不深拷贝，反射工具索引借用 `ReflectedTool` 而不逐个克隆。
- 流转图请求脉冲改为全阶段往返动画：Routing / Thinking / ToolCalling / Answering 期间持续沿「Harness → 中转 → 模型供应商」去程与回程循环（去程用阶段色、回程绿色），思考阶段不再停止流转；流转图底部最近请求三行的模型名上限由 22 字符放宽到 64 字符。
- 清除全库 Rust 代码注释；合并重复实现：抽屉滑入进度统一由 `slide_over_progress` + 进度化 `floating_page_drawer` 计算，弹窗遮罩统一为 `modal_scrim`，条件挂载组件的入场动画统一为 `entrance`。
- Claude Code 接入（需 `agent-claude` ≥ 0.0.11）：清理旧版 `CLAUDE_CODE_AUTO_MODE_SERVER`；同步时默认开启 YOLO 免确认模式（写入 `permissions.defaultMode = "bypassPermissions"`、`permissions.disableAutoMode = "disable"` 与 `skipDangerousModePermissionPrompt: true`），可在 AI 工具详情关闭，关闭、解绑或关闭「同步模型配置」时清掉 0.0.9 版或当前版本写下的整组，用户自己设置的权限项不动。
- 网关在连续空闲 10 秒后主动回收插件空闲实例并触发分配器内存回收，释放请求高峰后仍被分配器保留的已释放内存。
- 发版工作流统一使用 `dist` 构建 profile 与 `release-<target>` 的 rust-cache 键，让 RC 与正式版共用编译缓存；PR 检查、Core/Host/Gateway 构建与 RC 发版构建在同仓库的 PR 和手动触发时也保存缓存（fork 的 PR 只恢复不保存，构建失败也照样保存），下一次推送接着上一次已下载、已编译的依赖继续，不再每次从头构建；`main` 每次合并后都会刷新 PR 检查用的缓存，新开的 PR 第一次就能接上。
- 升级 `cpui`、`cpui-desktop`、`cpui-icons` 至 0.4.0 并改为从 crates.io 获取依赖：新增 2D 缩放与平移变换、逐效果动效偏好、只读描述列表与一批新图标；修复 Windows 输入法组合窗口位置、候选窗口裁剪与输入状态切换问题，修复 Windows 单实例命名管道重叠问题；空闲时跳过无变化帧并释放闲置渲染器内存。
- 「Harness」相关文案与页面标题恢复为「AI 工具」与「工具配置」，导航、托盘、设置页与 README 同步调整。
- 托盘浮窗与快捷菜单收窄至 400px / 224px，用量与请求列表只显示模型名不再显示供应商前缀；AI 工具行不展示供应商前缀，模型展示前移并修复插件图标。
- Windows MSVC 构建增加 `/DEBUG:NONE` 链接参数，关闭调试目录与符号输出。

### Fixed

- 修复侧边栏导航分组展开后子项不显示、「设置」分组点开为空：展开动画的裁剪容器在没有尺寸时高度为 0，子项被整体裁掉；现在只在动画进行中裁剪，高度取内层内容的真实高度。
- 修复首次连接同步仓库的设备把本机默认配置推上去覆盖仓库：从没同步过的设备现在以仓库为准，两端都有的文件一律采用仓库版本并拉到本机，只发布仅本机才有的文件；仓库为空时仍由本机首次推送。
- 修复桌面端导航布局测试未显式启用路由可见性导致的失败。
- 请求详情日志的「模型对话 / 工具调用 / 异常」筛选改为持久化状态且条件互斥：工具调用只归入工具调用，模型对话不再包含工具调用，异常同时覆盖跨区回退与失败/被拦截的跳转。
- 修复请求页筛选「全部 / 模型对话 / 工具调用 / 异常」失效：带 `:provider_slug` 后缀的正常请求不再被误判为模型不一致或异常；总览「最近请求」与请求详情共用同一套模型不一致规则并直接在列表显示警告。
- 修复 Claude Code 恢复会话时模型被改回默认：未显式指定档位模型时不再写入 `ANTHROPIC_DEFAULT_*_MODEL` 与 `ANTHROPIC_SMALL_FAST_MODEL` 并清理旧值，同步保留 `/model` 选择的有效模型与已配置的档位名，自动同步不再覆盖用户选择（需 `agent-claude` ≥ 0.0.11）。
- 修复 AI 工具与供应商图标显示为黑色或缺失：按插件品牌色着色，AI 工具列表读取插件自带图标（Claude Code 等）。
- 请求详情支持 499 取消说明：网关记录客户端取消时所处阶段（等待首字 / 思考中 / 调用工具 / 输出中 / 等待响应），请求详情直接显示具体原因。
- 修复同步拉取外观偏好后未立即生效的问题：主题、强调色、字体与缩放等偏好在导入后即时刷新界面。

## [0.1.6] - 2026-12-18

### Added

- 「设置 → 备份与同步 → 连接设置」的仓库输入合并为一个框：直接粘贴 `owner/repo`、`github.com/owner/repo` 或完整链接即可自动识别（配合 `tools-git-sync` ≥ 0.0.6），不再分开填用户名和仓库名。

### Changed

- 「AI 工具」更名为「Harness」：接管改为 Harness 详情页的「接管」开关，打开即按当前方式立即接管并持续自动同步，关闭立即恢复接管前的本机配置；移除「预览变更」抽屉与确认步骤，同步方式改为「合并本地 / 覆盖本地」直接切换。
- Agent 插件通过 `list-agents` 的 `progressive_skills` 声明是否支持按需技能；声明不支持的 Harness（如 Pi）按需技能按常驻方式写入，不再生成路由技能。
- 同步拉取到新的 AGENTS.md、技能或 MCP 配置后自动写入已接管的 Harness，不再要求手动确认；移除「待确认写入」提示。
- 检测到已安装但从未接管的 Harness 时自动接管（默认「覆盖本地」，接管前照常做基线备份，钥匙串与本机 Key 一样不少），并弹出提示；不想接管的在「Harness」里关闭「接管」开关，本机配置立即恢复。
- Harness 接管默认改为「覆盖本地」。
- 备份与同步、Harness 页面的文案改为口语化表达。
- 供应商额度快照缓存统一为 5 分钟，手动刷新最短间隔 15 秒；额度接口返回限流（429 / 422）的供应商按 60 秒起指数退避（上限 15 分钟），退避期内不再请求，恢复后自动复位。

### Fixed

- 日志分片测试改用当天日期，不再因写死日期过期而失败；Unix 专属测试补上平台门禁；`zenpie-preview` 页面键断言对齐默认设置页；更新器共享状态测试加锁串行，消除并行竞争。

### Removed

- 清理零引用代码：`desktop-model` 的 `resolve_agent_short_label` / `probe_paths_for` / `resolve_agent_short_label_with_fallback` / `register_agent_entry` / `DesktopUpdater::for_current_process` / `clear_applied_notice`，`zenpie-core` 的 `KeyPool::with_keys`，`zenpie-x` 的 `has_env_proxy` / `find_real_binary`，`zenpie-deps-guard` 的 `targets_of`。
- 合并桌面端重复实现（`format_bytes` / `format_token_count` / `matches_context_cap_preset` / 退避截止时间 / POSIX 单引号转义）与测试辅助函数（desktop-pages `test_support`、desktop-model `plugins::test_support`、zenpie-desktop / zenpie-agent 集成测试 `tests/common`）。

### Added

- 新增模型供应商 OAuth 凭据主动刷新与后台保活机制：在推理请求、额度查询与模型列表刷新前，对临近过期（5 分钟内）的 OAuth 令牌发起单飞且免疫调用方取消的独立刷新，防止客户端断连或短超时中断旋转 `refresh_token` 写回；后台定时对闲置账号每 8 天错峰保活一次（每小时最多 1 个、瞬时失败指数退避，仅在 `oauth-keepalive.json` 中持久化不可逆指纹与时间戳而不落盘明文凭据）；刷新后的凭据经源凭据原子比对校验后再写回 `gateway.json` 与内存密钥池，`NeedsReauth` 失效标记同样先校验源凭据以避免误伤新登录账号，并将轮换下来的旧令牌保留在脱敏快照中防止日志泄露。
- 多设备同步拉取与离线快照导入新增缺失插件自动安装能力：网关在导入快照后自动从已启用插件源安装并启用缺失的网关插件（自动确认待确认权限并切换独占槽位），桌面端同步后自动补装剩余的本机或目录插件，并在安装完成后自动刷新供应商模型与 AI 工具配置；未能自动安装的插件会在同步状态卡片与通知中列出以便手动处理。
- 接入声明式终端自动启动同步与「AI 工具」详情页「终端自动启动」卡片：支持插件 `shell_wrapper` 安装前权限确认、Shell 配置文件受管区块 Diff 预览、备份、回滚与卸载清理；启动卡片在标题行紧凑展示「已写入配置」文件标签，并提供一键复制无明文密钥的 `zenpie agent run` 启动命令（自动读取最新配置与生效模型，避免密钥进入剪贴板与 Shell 历史，同步生效前禁用复制）。
- Harness「模型配置」新增「模型列表」入口：按 Harness 勾选要出现在其模型选择器里的模型（支持搜索、全选/全不选、「只显示我勾选的模型」，Claude Code 还可隐藏 `/model` 的档位行），设置随同步策略持久化，同步时只下发勾选的模型（需 `agent-claude` ≥ 0.0.7）。

### Changed

- AI 工具未显式指定思考强度时的默认推理强度由最高支持档位调整为 `high`（模型不支持 `high` 时自动就近回退至支持的档位）。
- 「网关服务与密钥」页面为删除 AI 调用密钥与管理密钥增加行内二次确认：点击「删除」后切换为「确认删除」与「取消」按钮（支持 `Esc` 键及切页自动取消），并在确认态自动拓宽操作列宽以防误删与按钮遮挡。
- 重构「技能库」布局与「未纳入 ZenPie 的技能」交互：移除底部双层嵌套列表，改为已纳管矩阵上方的单行轻提示横幅，点击后展开右侧页内抽屉集中审阅；抽屉内自动拆分为「可一键纳管」与「需单独处理」两组，支持多选与吸底批量挪入/仅复制、同名冲突按需展开（改名挪入/覆盖本地/改名复制）、失效软链与无效目录一键清理以及二次确认删除；同时精简技能库正常行冗余的「已就绪」状态胶囊，提升主界面视觉纯净度。
- 清理中英文 `README.md` / `README-ZH.md`，移除已删除文档与 ADR 的失效引用及过期 CI 校验项。

### Fixed

- 修复历史遗留的裸名自动发现路由无法被真正清理的问题：这些路由的候选指向已卸载的供应商插件时，清理结果现在会同步写回路由插件的持久化设置，不再因内存路由配置清空而回退到旧设置；「供应商/模型」直连请求遇到这类候选时，推理网关会先剔除供应商插件未安装或已停用的节点再回退到直连解析，不再以「没有可用路由」失败。
- Claude Code 接入：同步时写入 `CLAUDE_CODE_AUTO_MODE_SERVER=0`，auto mode 改用本地分类器，修复经本地网关时服务端安全检查无法返回、每步操作都要手动放行的问题（需 `agent-claude` ≥ 0.0.7）。
- Claude Code 接入：同步时写入顶层 `skipWebFetchPreflight: true`，跳过需直连 `api.anthropic.com` 的 WebFetch 域名安全检查，修复走本地网关时 WebFetch 报 `Unable to verify if domain ... is safe to fetch`（需 `agent-claude` ≥ 0.0.8）。
- ZenMux 模型目录：`provider-zenmux` 持久化最近一次成功的前端详情响应，详情接口偶发失败时沿用上次结果，避免 `:provider_slug` 模型变体与 `web_search` 能力消失、已选模型不可用（需 `provider-zenmux` ≥ 0.0.8）。
- 请求状态文案：模型处理中（等待首个响应到达）的阶段由「连接中」改为「等待响应」。
- Windows 图标：托盘图标先裁剪透明边距再缩放，程序 `.ico` 各帧改用铺满画布的紧凑图标重新生成，修复桌面与托盘图标显示偏小的问题。

## [0.1.5] - 2026-12-17

### Added

- 新增声明式启动包装契约、`shell_wrapper` 权限与 `zenpie agent run` / `zenpie agent env` 命令行入口：支持受管 Shell 启动区块、环境变量与模型参数注入、SHA-256 漂移检测，并在配置缺失或条目移除时透明回退原生二进制。

### Fixed

- 修复 Windows 程序图标缺少 48×48 尺寸导致显示偏小的问题，重新生成包含 48×48 帧的 `.ico` 图标资源。

## [0.1.4] - 2026-12-17

### Added

- AI 工具接管流程升级为「开始接管 ↔ 停止接管」两态预览确认，并新增「覆盖本地」接管前基线备份与停止接管合并还原能力，预览抽屉支持在底部切换「合并本地 / 覆盖本地」并实时重算 Diff。

### Changed

- 「AI 工具 · 工具配置」精简默认模型选择与模型同步交互：删除独立的「模型同步」配置行，将其合并为默认模型列表顶部的「保持 {工具名} 的原有模型配置」选项（选中后不同步模型配置并禁用「思考强度」与「上下文上限」，选择模型后自动同步并恢复可用）。
- 简化默认模型选择器展示与筛选：每项仅展示模型展示名、ID 与来源（自定义路由统一标注为「自定义路由」，不再拼接节点链条）；删除「自动」兜底选项，筛选栏收敛为「全部」「自定义路由」「直连模型」三项，严格限定为已启用的自定义路由与已启用的直连模型范围。
- 优化「工具配置」细节视觉：左侧工具列表项图标升级为跨两行 `38×38` 徽章布局（与「模型供应商」列表对齐），移除「开始接管」按钮前的图标。

### Fixed

- 修复「覆盖本地」写入纯正文规则后误报私有规则黄灯、状态圆点样式不一致及预览抽屉超长无空格 Diff 串溢出卡片边界的问题。

## [0.1.3] - 2026-12-17

### Added

- 「路由与转发 · 直连模型」合并为统一分组列表并新增「勾选建组」批量创建模式：移除本地/远程实例双标签切换，工具栏左侧保留搜索框、右侧提供「勾选建组」按钮；进入勾选模式后列表行切换为多选框，点击「创建路线」自动以首个选中模型预填新建表单并默认启用所选候选节点。

### Changed

- 路由候选节点升级为来源图标、选中态高亮并限制模型下拉触发器最大宽度：供应商节点与下拉选项优先展示供应商图标、远程服务器节点展示服务器图标，展开选择器时高亮并勾选当前选中的来源与模型，长模型名在触发器内自动截断。
- 统一「路由与转发」界面及插件卸载提示中的“线路”表述为“路由”；左侧栏「直连模型」入口移至「自定义路由」上方，右侧数量徽章调整为 `启用数/总数`。

## [0.1.2] - 2026-12-17

### Added

- 「路由与转发」新增独立的「直连模型」页面及线路级启停开关：直连模型按「本地实例 / 远程实例」分标签展示，右侧提供搜索筛选，并以 `{provider_id}/{model_id}` 与 `{peer_id}/{model_id}` 前缀直接暴露已启用供应商与远程服务器的模型及线路；列表与详情页支持单条启停（持久化至 `disabled_direct_models`），详情页对齐自定义线路只读布局（含只读模型 ID 输入框、5 行属性行、只读节点顺序容器与「复制线路」按钮）；自定义线路详情与新建路线顶栏模型 ID 输入框前同步新增启停开关（停用线路不参与运行时选路、`/v1/models` 暴露与 AI 工具同步）。
- 技能库补齐本机受管与未纳管技能的删除能力：详情抽屉现为所有本机及远程技能提供带二次确认的删除入口（同时清理托管目录、`skills-lock.json` 与技能分配记录，并自动触发 AI 工具技能重同步）；「未纳入ZenPie的技能」列表为未纳管技能及外部无效目录补充带二次确认的删除按钮，仅清理已知外部根目录下的未受管目录与软链，不触碰受管同步副本或根目录外目标。
- AI 工具同步升级为引用式技能同步与增量引擎：技能正文不再经由插件 JSON 全量搬运，改为在宿主侧基于受管技能库目录按需校验复制（完整兼容现有 1.0 工具插件、静态技能、按需动态技能与二进制资源），同步快照改为轻量摘要加内容寻址备份并兼容还原旧版快照；多工具后台同步复用单次元数据与网关上下文，大幅降低多技能同步耗时与内存占用。
- 「AI 工具 · 预览变更」抽屉升级为分层预览与按需差异加载：核心配置文件与动态技能路由索引默认内联展开并缓存差异结果，受管技能默认按技能聚合折叠为摘要卡片（展示文件数、体积变化与新建/更新/删除标记），展开单个技能文件时再按需异步加载逐行差异，打开与滚动保持流畅。
- 远程服务器与远程 MCP 服务新增「探测中」初始状态，避免首轮连接检查完成前误报离线或异常。

### Changed

- 统一「新建模型路线」为与自定义线路详情一致的无边框单态交互布局：移除老式卡片表单，复用 `显示名称 / 别名 / 推理范围 / 上下文长度 / 路由策略` 属性行与统一 `节点顺序` 容器，补齐新建时的显示名称、别名与上下文长度保存支持。
- 取消路由同步中的跨供应商裸名聚合逻辑：停止向路由配置写入裸名 `auto_discovered` 路由并自动清理历史遗留条目（原指向它的默认线路与别名迁移为带前缀直连 ID，不触碰用户自定义线路），网关 `/v1/models` 与 AI 工具同步统一以带前缀直连 ID 暴露供应商与远程服务器模型。
- 重构自定义路由线路为单态配置，补充推理思考档位范围配置并移除跨区备用开关。
- 移除技能详情抽屉标题行中重复的技能名称标签，优化单行标题与顶部开关对齐。

## [0.1.1] - 2026-12-16

### Added

- 本机「MCPs」列表按具体服务维度拉平展示远程服务器可用的 MCP 服务：网关通过 `GET /v1/federation/catalog` 与 `PeerInfo.mcp_services` 按服务聚合远程可用 MCP（含脱敏端点、工具数与接口摘要，兼容旧版服务端），支持在本地按单条远程服务独立开关、分配给不同 AI 工具与控制加载方式，同步更新详情抽屉、系统托盘与 AI 工具同步配置，且不再展示无可用 MCP 的远程服务器。
- 「模型供应商」远程服务器详情页新增可搜索「可用模型」列表与一键复制 `<peer_id>/<model_id>` 按钮（网关在 `PeerInfo.models` 返回已镜像模型，兼容旧版服务端降级读取）；「路由与转发」编辑器同步为远程服务器节点提供可搜索模型选择器。
- 「设置 → 远程服务器」新增右侧浮动编辑抽屉与常用运维指令卡片：抽屉顶部展示在线状态、权限模式、版本、延迟、模型/工具数与完整错误信息，支持切换「允许本机直接调用这台服务器的 AI 模型」（首次开启自动签发转发密钥）、更新管理密钥与二次确认移除；列表行、编辑抽屉与详情页的「测试连接」按钮均补齐加载状态；运维指令卡片支持 Docker 与直接运行模式切换及一键复制。
- 「设置 → 系统与常规」新增 `zenpie` 命令行工具安装与只读状态检测入口：macOS 创建软链至 `/usr/local/bin/zenpie`（权限不足时唤起系统管理员授权）、Linux 写入 `/usr/local/bin/zenpie` 或 `~/.local/bin/zenpie`、Windows 维护用户级 `PATH`，目标路径存在同名非软链文件时拒绝覆盖。

### Changed

- 精简远程服务器工作区管理界面：远程「MCPs」列表仅保留「服务名称与接口地址」与「启用开关」两列，隐藏不适用的 AI 工具分配与加载方式控件（启用时自动面向全局导出），详情抽屉、筛选栏、市场引导与导入抽屉同步收敛；移除全局及页面顶部远程提示横幅中重复的「切回本机」按钮（保留顶栏工作区切换器、命令面板与设置页入口）。
- 统一桌面端导航、卡片样式与多页面双栏布局：「设置」下原「常规与托盘」移至首位并更名为「系统与常规」（默认子页），「使用情况」下原「请求记录」更名为「请求与详情」；「网关服务与密钥」顶部网关实例条统一为描边卡片并三列展示版本、网关地址与管理地址；「路由与转发」与「AI 工具 → 工具配置」移除顶部标题栏并统一为全高双栏布局；同步优化「全局规则」「请求与详情」「外观与字体」「网络与代理」与「远程服务器」的标题栏、筛选栏、卡片分区与添加节点抽屉。
- 优化路由选型与故障转移体验：路由编辑器移除候选行模型协议标签，远程节点保存时不再写死协议，交由网关按实时目录动态选择；网关将上游返回 `HTTP 404` 纳入多候选故障转移与会话亲和切换条件；全面清理界面与网关中的「主用 / 备用 / 主备」文案与节点序号后缀。
- 插件更新预览与应用期间，对应插件的更新按钮展示加载状态并禁用同卡片操作，防止重复触发。

### Fixed

- 修复活跃 AI 工具均配置单工具上下文上限时，远程服务器模型列表缺失的问题（优先复用未设限缓存密钥或通过 `/v1/models` 补齐 `peer:*` 远程模型，并去重合并在线 `PeerInfo.models`）。
- 修复远程服务器工作区未安装或未启用技能库插件时侧栏仍展示「技能库」入口的问题，切换工作区时同步重置能力标记。

## [0.1.0] - 2026-12-15

### Added

- 远程服务器工作区现已端到端支持「MCPs」与「技能库」管理：解锁侧栏与命令面板的远程「MCPs」和「技能库」入口（保持「AI 工具」与本机「全局规则」锁定隔离），网关新增只读 `GET /api/v1/skills/{id}/markdown` 端点（旧版服务器返回 404 时平滑降级），桌面端在远程工作区展示醒目顶部横幅，MCP 拦截本机命令行 `stdio` 并完整开放 HTTP / SSE / OAuth 与工具分配，技能库在本地完成检索与安全审阅后直接安装、预览 `SKILL.md`、调整分配与删除远程技能，绝不触碰本机 AI 工具配置。
- 「服务与密钥」三标签页中的「请求处理与统计」现统一承接全部请求处理顺序、适用请求范围、出错处理策略与用量统计插件管理。

### Changed

- 基础模型直连与 AI 工具同步彻底与可选「模型路由」插件解耦：未安装路由插件时，仍可在「模型供应商 → 模型管理」启用或停用模型、按 `供应商/模型` 直接调用并同步本机 AI 工具；网关更新模型勾选时不再向空路由配置写入冗余规则，未命中路由规则的未知模型返回 404，需跨协议转换但缺少协议插件时返回 503。
- 重构「设置 → 备份与同步」与同步插件界面（与独立拆分的「设置 → 远程服务器」彻底分离）：未安装同步插件时展示简洁安装引导并保留独立「离线备份与迁移」卡片；同步配置收口为单一入口，配置抽屉动态读取插件下发的文案（消除桌面端硬编码 GitHub 文案），插件详情页精简为只读状态并直达同步设置。
- 将请求处理插件排序与策略配置从「路由与转发」彻底迁出并统一收口至「服务与密钥 → 请求处理与统计」，新增可折叠「高级设置」面板与通俗选项文案，消除双入口与窄窗文字裁切。
- 全量完成桌面端、CLI 与核心插件界面的通俗化文案改写，消除「刷盘 / 落盘 / 短路 / 旁路 / 试跑 / 遥测 / 装弹 / 无头 / 反射 / 签发 / 吊销 / 兜底 / 回退 / 透传」等底层黑话。

### Fixed

- 修复桌面端 AI 工具自动接入密钥（`Desktop Sync`）在重复同步、预览后取消、启动自愈、托盘自动同步、macOS 无人值守钥匙串工具（如 Zed）与多进程并发场景下产生冗余或孤儿密钥的问题：新增跨进程文件锁、延迟签发（仅确认应用时创建）、启动安全自愈清理旧副本以及全自动同步链路闭环刷新。
- 恢复 `zenpie-host::wasm::CallOutput::live_handles()` 供跨仓插件测试夹具做零句柄泄漏断言，修复无密钥手动路由被错误过滤及 `tests/layout.rs` 未覆盖 `SettingsSection::RemoteServers` 的问题。

## [0.0.9] - 2026-12-15

### Added

- 新增网关空闲自动重启更新机制（Windows 与 macOS 默认开启，Linux Docker 镜像自动禁用）：网关通过无锁活跃度追踪器覆盖推理请求、流式响应体、`/mcp`、媒体流及管理写操作（排除健康探针与只读轮询）并在 `/api/v1/status` 与 IPC `status` 暴露 `active_requests` 与 `idle_secs`；发现新版本后自动后台下载并四重校验，待网关连续空闲 60 秒且桌面端无弹窗或未保存编辑时静默重启生效（支持主窗口 `--gui`、托盘 `--gui --minimized` 与独立 `zenpie serve` 三种运行形态，内置 `5m → 15m → 60m` 退避与单版本 3 次熔断）。可在「设置 → 关于」开关「网关空闲时自动重启更新」或运行 `zenpie update auto [--on | --off]` 控制。
- 「AI 工具」升级为侧栏二级菜单，拆分为「工具配置」（全高主从双栏管理单个工具的默认模型、思考强度、上下文上限、接入方式与差异预览）与「默认策略」（集中管理全局上下文限制、默认联网搜索方式与批量默认接入策略）；侧栏折叠时在页头自动提供分段切换条。
- 供应商连接设置与诊断页新增单供应商启停开关，支持快速停用或恢复某个供应商而不丢失已保存的密钥与配置；供应商可用模型列表支持批量启用或停用，路由列表栏新增模型名一键复制图标。
- 模型展示全面切换为可读显示名称（路由匹配、别名解析与上游请求继续使用原始模型 ID），顶栏工作区切换器与网关节点条同步展示当前实例版本与真实连接状态。
- 「设置 → 关于」新增在线发版说明预览、内置离线当前版本变更日志、项目链接与贡献者信息；本地存储空间占用拆分、一键清理缓存与一键清理日志（`POST /api/v1/logs/clear`，Windows 上对活动日志就地截断不冲突）统一归入「设置 → 日志与存储」。
- AI 工具手动同步支持在 macOS 上通过系统 `security` 工具将对应网关 API Key 写入登录钥匙串（如 Zed，限定在本次网关地址下、带 60 秒超时；无人值守自动同步不写钥匙串），省去手动粘贴密钥。
- 新增根目录 `docker-compose.yml` 部署模板，内置注释状态的 Caddy 自动 HTTPS 反向代理参考配置（单域名按 `/api/v1/*` 与推理路径分流反代 `3626` 与 `3625` 端口，并关闭流式缓冲）。

### Changed

- 重构「路由与转发」为任务分层双栏工作台，并将原「协议兼容」工作区整合进「服务与密钥 → 快速接入代码」，在同一页面提供统一端点、curl/SDK 示例、4×4 协议兼容矩阵与兼容策略；「服务与密钥」重构为「密钥与访问规则 / 快速接入代码 / 请求处理与统计」三标签布局并优化窄窗响应式排版。
- 重构「用量与额度」为紧凑 KPI 指标条与响应式小卡片布局，统一 K/M/B 数量级格式；MCP 服务与反射工具的接口列表默认折叠展示，点击或键盘展开按需查看；同步优化插件已安装列表的更新与权限确认交互。
- 移除「设置 → 常规与托盘」中重复的默认联网搜索配置卡片，统一收口至「AI 工具 → 默认策略」（保留未启用 MCPs 核心组件时的引导提示）。
- 统一「AI 工具」与系统托盘中的上下文上限预设为十进制（`128K` / `200K` / `256K` / `512K`（`512000`）/ `1M`），与 Pi 等工具的十进制上下文显示保持一致，同时向后兼容并可一键升级旧版二进制预设值（`131072` / `262144` / `524288` / `1048576`）。
- 全面重写纯英文 `README.md` 与纯中文 `README-ZH.md`（严格消除中英文混写），并同步修正 `docs/architecture/` 与开发指南中多设备同步（全量配置与 `SyncKey` 端到端加密凭据信封）、远程服务器与插件 HTTP 策略、协议基线端点及界面导航等漂移内容。
- 插件市场索引新鲜期与桌面端后台定时同步周期统一由 30 分钟缩短为 15 分钟（900 秒）。
- 移除「模型供应商 → 密钥与接入」中重复的供应商额度卡片（统一在「用量与额度」页与系统托盘展示），并取消「模型供应商 → 连接设置与诊断」详情面板的过窄宽度上限，消除宽屏右侧留白。
- 预发布（`-rc.N`）与正式版 CI 构建统一采用最高性能 `[profile.dist]`（`opt-level = 3`、`fat` LTO、`codegen-units = 1`），消除 Windows RC 包相比正式版多出约 10 MB 的体积差距并保持峰值运行性能。
- 全面清理网关与桌面端多余的定时轮询：日志刷盘、观察者队列、模型目录刷新、远程节点探活、Wasm 实例回收、空闲自动更新、OAuth 回环监听与界面状态刷新改为事件通知或精确单次截止时间驱动，静置零空转。
- 优化远程实例工作区导航边界：管理远程实例时锁定仅限本地的 AI 工具、MCP/技能与客户端设置入口并隐藏本机启停控制；将「多设备同步」更名为「备份与同步」，拆出独立的「设置 → 远程服务器」页；桌面端启动及切换远程实例时默认进入总览页。

### Fixed

- 精准区分流式响应正常结束与客户端主动取消：客户端在模型交付协议级终态完成信号（`finish_reason` / `stop_reason` / `[DONE]` / `message_stop` / `response.completed`）前断开或按 `Esc` 才记为取消（HTTP 499、`RequestPhase::Cancelled`）并立即中止上游与 Wasm 流；交付完成信号后客户端 SDK 立即断开仍按正常完成（HTTP 200）收尾，彻底解决总览流向图与请求记录滞留或误报取消的问题。
- 修复「用量与额度」今日请求 KPI 卡片附注在窄屏与高数值下将 `异常 N` 跨行拆断及全角括号后间距过宽的问题，改为按完整指标短语原子分块流式换行。
- 修复从旧版（`<= v0.0.6`）升级时 `zenpied` 守护进程排空与端口冲突、顶栏工作区连接状态与实例版本显示不一致，以及手动停服后后台 SSE 重连异常的问题。
- 修复网关思考强度钳制在距离平局时的回退逻辑，平局优先取高档且不再以 `off` / `none` 替代已开启的思考档位；同步修正模型可读展示名判定逻辑以对齐 Magpie 并保留上游名称。
- 修复上下文预览缓存残缺、技能切回常驻加载后 `zenpie-skills` 误报无效技能、Zed 提示词数据库目录被误判为私有技能，以及声明式表格长标识溢出与列错位问题。
- 修复顶栏右上角「重启以更新」按钮点击只跳转关于页而不触发重启替换的问题，现点击直接校验并重启生效（含防重复点击与辅助进程清理），并移除该按钮上与自定义提示气泡重复的悬浮提示。
- 修复网关日志重复写入 `zenpie-gateway.*.log`、`zenpie-boot.log` 与 `zenpie-*.jsonl` 三份文件的问题，统一收口为单一脱敏结构化日志 `zenpie-YYYY-MM-DD.jsonl`（终端或 Docker 直接运行时保留 stderr 输出），并修正日志分片按数字序号排序。
- 修复 macOS 发行构建在 `-D warnings` 下的 Windows 专用导入告警，以及多处核心网关、宿主与桌面端缺陷（跨设备同步路径校验与仅凭据更新落盘、UTF-8 切片边界、切换工作区残留状态、加载状态卡死、Wasm 返回长度校验与 Windows 子进程树清理等）。

## [0.0.8] - 2026-12-14

### Added

- MCP 服务新增 OAuth 2.1 浏览器 PKCE 登录与加密令牌自动续期：支持 RFC 9728 / RFC 8414 自动发现、动态客户端注册（DCR）与静态 OAuth App、一键外部域名授权、本地回环回调自动接收与手动粘贴降级；令牌与密钥全程以 `enc:v1:` 加密存放于 KeyPool，并在 401 时单飞自动刷新重试。
- 请求记录与详情抽屉新增「请求模型 vs 供应商实际返回模型」不一致黄色警告：在协议转换前零拷贝捕获上游实际返回模型，排除路由别名与日期/版本等价项后高亮提示可能存在的模型替换或降级。

### Changed

- 供应商模型与模型目录支持按需 SWR 自动保鲜与后台定时检查：网关启动 3 秒初扫并每 5 分钟轮询，拉取发现新模型或目录未命中时按冷却与 ETag 触发条件刷新；桌面端在冷启动、切换工作区及进入供应商/路由/AI 工具页或插件抽屉时自动保鲜，并在后台每 30 分钟同步插件目录、每 1 小时检查软件更新（受 6 小时本地缓存保护）。

### Fixed

- 修复停用或卸载供应商插件后残留模型与路由导致 502 及 AI 工具同步脏条目的问题：网关立即驱逐缓存并清理失活供应商路由候选与失效默认路由，`/v1/models` 与桌面端同步层同步过滤失活路由；同时保护安全模式、待确认、临时失败、异常隔离及跨设备同步尚未安装的已启用插件配置不被误删。
- 修复非流式请求错误计入首字延迟导致模型吞吐（`tok/s`）失真的问题，统一网关、桌面端用量/流向图与用量插件的有效生成耗时口径。
- 修复思考强度（`reasoning_effort`）标签与策略一致性：统一规范化 Agent 策略键、保存全局模型策略时同步已变更 Agent 的本地与远程配置、补齐网关兜底入站思考参数解析，未显式指定时展示柔和的「思考: 自动」。
- 修复实时请求流转图偶发卡死与 MCP 控制噪音展示：客户端断连立即取消上游与 Wasm 调用、追踪表按单调序号与 15 分钟超时防滞留，前端消除已结束请求回魂及空/握手 MCP 节点。

## [0.0.7] - 2026-12-14

### Added

- 实时请求阶段流画布与上下文构成卡片：总览页流向图改由网关 `/api/v1/requests/inflight` 与 `request.phase` SSE 实时驱动，按 `Routing`（蓝）/ `Thinking`（紫呼吸光）/ `ToolCalling`（琥珀工具徽标）/ `Answering`（绿回传脉冲）逐阶段动态渲染，请求结束后 0.8s 顺滑淡出、空闲严格 0% CPU。
- 请求详情抽屉新增上下文窗口构成分析卡片：支持「面积图（Treemap）」与满宽「20×10 华夫格」（更大单元格与悬浮分区摘要）双视图、8 分区语义图例筛选、提示词缓存命中条，以及点击单条明细按需加载脱敏后的提示词预览；未安装用量观察者插件时在「用量」「请求记录」与托盘浮窗优雅降级并引导一键前往插件市场安装。
- 托盘浮窗「请求记录」支持顶部实时展示进行中请求与阶段徽标，点击任意历史请求可直接拉起主窗口并定位打开该条请求详情抽屉。
- 桌面端 OAuth PKCE 登录面板支持自动监听本地回环回调端口（如 `http://localhost:<port>/auth/callback`），浏览器完成授权后无需手动粘贴即可自动完成登录，端口冲突时自动降级回手动粘贴。
- AI 工具从「完全接管」切回「仅保留本地（取消接管）」时自动触发快照回滚还原原配置文件，并在详情页提供手动「恢复原配置」入口。
- 供应商额度卡片新增「管理显示 / 排序」：支持隐藏不需要展示的供应商卡片、上移/下移调整位置与一键恢复默认，并实时同步至系统托盘小窗的「用量」标签页。
- 「设置 → 网络与代理」升级为多代理网关表与全作用域分流面板：支持登记多个不同地址/端口的命名代理网关（单行测速连通）、配置全局默认策略，以及按应用更新（OTA）、Git 同步、插件市场、MCP/工具、模型供应商与 AI 工具独立分流。
- 「模型供应商」顶部支持多协议供应商一键指定优先上游协议（`自动匹配` / `OpenAI Chat` / `OpenAI Responses` / `Anthropic Messages` / `Gemini`）。
- 「插件管理 → 已安装」对处于异常停用（`Quarantined`）状态的插件提供一键「重新启用」恢复按钮。

### Changed

- 全面深化核心与插件边界解耦：桌面端与本机插件宿主移除硬编码插件 ID、厂商短名表、登录方式表、单工具兼容标签与 `skills.sh` 专属分支，全部改由插件 `list-providers` / `list-agents` / `reflected-tools` / `protocol-catalog` 与 `SourceInfo` 元数据动态驱动。
- 全面放开用户配置端点的 `http://` 与内网/本机地址支持：手动添加/编辑 MCP、自定义供应商、远程 ZenPie 服务器与自定义插件来源均支持明文 `http://` 与内网/回环域名。
- 新配置或新启用供应商不再强制把全部模型设为开启，改为尊重网关默认策略与用户手动勾选。
- 统一收拢桌面端声明式动作表单（`DeclActionFormState`）、单 Key 密钥池弹窗（`PoolKeyModalState`）、品牌图标解码以及 URL / 上下文 Token / 字节格式化辅助函数，删除无人调用的原型页面与冗余代码。
- 优化桌面端渲染与后台性能：SVG 图标先查 `RwLock` 缓存再校验；技能元数据、SKILL.md 预览与删除全部移出 UI 渲染线程；日志文件解析与流拓扑布局增加缓存；会话运行时视图改用 `tokio::join!` 并发拉取；`LocalHost::plugins()` 缓存 `pinned` / `can_rollback` / `ui_label` 消除重复读盘；托盘关停改用阻塞等待替代 25ms 忙等；CLI 复用单例单线程 Tokio 运行时。
- 目录反推统一复用 `zenpie_x::dirs::Dirs::from_data_dir`，多设备同步仓库解析改用通用 `parse_repo_slug` / `format_repo_slug`。
- 请求详情抽屉加宽至 `580px`，并完成全界面防裁切与自适应换行改造：适配 100%–125% 字号缩放，覆盖协议转换记录行、4×4 协议兼容矩阵、插件详情面板及各类配置表单。
- 重构「设置 → 网络与代理」分流策略面板：按「系统功能 / 模型供应商 / AI 工具」三标签页分组，采用右对齐策略选择器，支持搜索与「仅看已自定义」筛选，并隐藏内部插件 ID。
- 供应商额度与余额移入「模型供应商 → 密钥与接入」展示，未安装用量插件时「用量与额度」仅保留简洁安装引导。
- 插件管理将 `tools-model-catalog`（模型目录）归入「核心组件」分类，「已安装」与「插件市场」保持一致。

### Fixed

- 修正远程服务器配对串与脱敏前缀识别，统一使用 `zpa_` / `zpk_`（清理旧版 `zp_adm_` / `zp_sk_` 残留）。
- 修复 Windows 托盘小窗失焦后偶发不关闭以及双击托盘图标时小窗与主窗口同时出现的问题：双击时清除队列中待处理的单击事件并抑制 400ms 内的尾随 `NIN_SELECT`，所有打开/聚焦主窗口路径统一收起托盘浮窗，并用 `AttachThreadInput` 激活小窗配合轻量失焦监听（聚焦时零重绘、失焦后立即关闭）。
- 补全 `zenpie` GUI、桌面冒烟脚本与 `zenpie-preview` 的能力页标识为通用的 `mcp`，并清理过时的 `zenpied` 注释与文案。
- 修复托盘小窗底部按钮文字裁切，以及真机已接入运行或刚在主窗口启用/同步的 AI 工具在托盘显示未检测到的问题：保活并按磁盘状态与实时事件自动刷新 `LocalHost`，同时识别已同步与正通过网关发送流量的 AI 工具。
- 修复请求记录噪音与思考强度显示：网关过滤 MCP 握手与探活事件（消除 `MCPs · —` 空记录），正常请求记录实际生效的思考强度，并在请求详情抽屉中文化协议转换与安全降级提示。
- 更正用量插件面板中易误解的「立即导出」文案为「立即同步」，并显示插件中文名、数据去向及插件详情入口。

## [0.0.6] - 2026-12-13

### Added

- 远程备份传输和合并规划改由 `tools-git-sync` 插件做。
- 桌面端「设置 → 多设备同步」填 GitHub 用户名、仓库名和 Token。
- `zenpie sync init` 用 `--owner`、`--repo`、`--token` 指定仓库，`zenpie sync test` 检查连通。
- 网关提供 `POST /api/v1/sync/test`，桌面端的「测试连接」按钮也走它。
- 界面按插件声明找同步插件，同步锁和密钥加密仍由宿主负责。
- 模型目录改由 `tools-model-catalog` 插件加载，网关不再自带解析。
- 没装插件时不发外网请求，直接用供应商上报的字段。
- 协议插件声明从响应哪个字段读用量，网关按声明读。
- 协议插件解析一次请求就给出会话键和图片标记，网关不必每种协议各解析。
- 「总览」恢复实时请求流向图，点一条流向直接打开那条请求详情。
- 流向图分三段：实时指标、请求流向和最近 3 条记录，跑完后再留 10 秒。
- 「用量」和「请求记录」能看到上游调用链、实际模型和 token 用量。
- 这两处还支持 `OpenAI Images`、`OpenAI Videos`、`MCP` 等协议与 token 汇总。
- 工具太多时先只给 AI 工具名和简介，用到时再给完整定义。
- 精选 MCP 目录归 `mcp-hub`，精选技能目录和主题元数据归 `skills-hub`。
- MCP 说明按工具过滤并截断，`zenpie-skills` 路由技能用完自动回收。

### Changed

- 「外观与字体」页改成三段满宽布局，字体分界面和等宽两栏。
- 字体精简到 6 套跨平台方案，「系统默认」排第一。
- 后台会探测本机已装字体和 `~/.zenpie/data/fonts/` 里的字体。
- 切字体立刻生效，只有新下载或超出槽位的字体才提示「重启应用后生效」。
- 供应商插件统一按同一份格式返回配额，网关不再从提示词里猜。
- `provider-std` 能声明支持自定义接口，并把接口预设列给桌面端。
- 插件动作结果改用插件声明的界面描述来画，AI 工具插件会报告私有 MCP 服务。
- 桌面端不再内置协议文案表、精选清单和模型能力正则。
- 新增检查：除界面外的核心 crate 不许出现官方插件 ID 和 `models.dev` 字样。
- 依赖升级并去掉 6 个多余的间接依赖，无人调用的函数和重复逻辑都删了。

### Fixed

- 多设备同步不再调用系统的 `git.exe` 和 `ssh.exe`，Windows 上不再报缺 `msys-2.0.dll`。
- 同步改由纯 Rust 插件走宿主自带的 HTTPS 客户端访问 GitHub。
- 矩阵格子不再显示旧单工具标题，刷新时也不会一闪显示「插件未启用」。
- 已卸载的条目会标警告，并给「移除旧条目」按钮。
- 没装 `router-core` 时，写给 AI 工具的模型名只有 `{provider}/{model}` 这种直连写法，不再出现单独的路线名。
- 同时「路由与转发」「模型目录」「AI 工具默认模型」变只读，并提示一键安装 `router-core`。
- 旧版 `desktop-agent-keys.json` 缺字段也能读，保存时会清掉没有密钥的历史条目。

## [0.0.5] - 2026-12-12

### Added

- 网关不再内置选路引擎和协议转换，联网搜索的特判也删了（ADR-0023）。
- 格式和上游一致时原样转发；写 `{provider}/{model}` 或 `{peer}/{model}` 就能直连。
- 选路线和跨协议转换交给 `router-core` 与 `protocol-bridge`，缺插件时返回 503。
- 首次安装 `router`、`protocol`、`mcp` 三个独占槽位插件时自动启用。
- 支持生图和生视频的模型也登记成工具，没有可用密钥的供应商会被跳过。
- 配合 `tools-media-gen`，可以用 Gemini 接口生成图片，也能走对话接口出图。
- 桌面端模型列表新增「图片 / 视频」筛选。
- 「能力与工具」下新增「全局规则（`AGENTS.md`）」编辑页。

### Changed

- 凭据不再依赖系统钥匙串，都以 0600 权限存成 `.zenpie/data/` 下的文件（ADR-0022）。
- 无头服务器和 CI 环境中也能用，本地敏感凭据不会被同步出去。
- 额度接口加了 60 秒缓存，可强制刷新，密钥或插件一变就失效。
- `zenpie serve` 内存从约 80 MiB 降到约 26 MiB，Windows 上加载 14 个插件实测。
- 降占用靠少开线程、归还空闲内存和共享证书库，不常用的插件空闲一段时间后会被卸载。
- 默认窗口更大，长页面不显示滚动条，卡片改成等高对齐。
- 所有插件能回填已保存的配置和密钥，底部有固定保存栏。
- 卸载插件会清掉残留设置，但保留路由配置。
- Windows 托盘改用纯 Rust，右键菜单跟随主题，「请求记录」固定 5 行。
- 重复的加密、压缩和协议定义改用已有模块，macOS 之外不引入桌面依赖。
- 清理了全仓文档和 ADR 里过时冗长的说法，`docstrata check` 与 `context-lint` 通过。

### Fixed

- 「路由与转发」卡片不再限宽，窗口拉宽后右侧不留空白。
- 卸载 `router-core` 后不会再留下它的残留设置。
- 插件读请求体出错时不再泄漏句柄。
- 自更新测试没隔离宿主目录导致误判，已修正。

## [0.0.4] - 2026-12-11

### Added

- 任意开发分支都能发预发布候选版，贴 `release:rc` 标签或手动触发即可。
- 预发布不回写版本号和 `CHANGELOG.md`，也不动 `:latest` 镜像。
- 正式版仍然只能从 `main` 发。
- 更新检查能比较预发布版本，`0.0.4-rc.1` 小于 `0.0.4-rc.2`，都小于 `0.0.4`。
- 「设置 → 通用 → 软件更新」新增「接收预发布测试版」开关。
- `zenpie update check` 和 `apply` 加了 `--channel` 与 `--prerelease`。

### Changed

- 取消 0.x 阶段自动探测预发布，0.x 和 1.x 都默认只收正式版。
- 点「查看并安装」立刻弹出确认弹窗，权限说明随后加载，可取消、可重试。
- 弹窗显示插件简介，校验值默认折叠，有「仅安装」和「安装并启用」两个按钮。
- 插件管理精简为「已安装」和「插件市场」，去掉核心组件状态栏。
- 状态标签右置，刷新按钮挪到标题旁，「管理插件源」改成滑出抽屉。
- 官方插件源和标签改名为「ZenPie Official Plugins @ ZenAppDev」与「ZenAppDev社区」。

### Fixed

- 修好 macOS 开毛玻璃主题后启动白屏、透明背板挡内容的问题（#111）。

## [0.0.3] - 2026-12-11

### Added

- 桌面端换成纯 Rust 即时模式界面框架，不再依赖原来的界面库和托盘库。
- 16 个页面和 14 套主题照原样重做，Mica/Acrylic 与透底背景照旧。
- 悬浮提示、托盘浮层和右键菜单都改成自绘，还能不开窗口直接渲染预览图。
- 工具插件启用后自动登记到 `/mcp`，AI 可以像 MCP 工具一样调用。
- 生成的图片和视频暂存在本机缓存里，超量或过期自动清理。
- 下载图片和播放视频要走带签名的链接，视频数据不改动内容直接转发。
- 只产出媒体的模型不会出现在对话可选的模型里。
- 同步范围扩大到路线、策略、供应商可见性和窗口位置。
- 新增每 15 分钟双向自动同步，两边都改过的项以较新的一边为准。
- 远程管理密钥先用本机主密钥加密再同步，跨设备也能带着走。
- 可以粘 `zenpie://connect?...` 配对链接或 IP 地址，端口和网络范围自动推断。
- 连上后能管远端的供应商、模型、技能和同步策略，同时锁掉本机配置写入。
- 官方索引接入小米 MiMo、阶跃星辰 StepFun 等供应商，以及 `tools-web-search`、`tools-media-gen`。
- 插件详情页新增脱敏前后对比预览。

### Changed

- 三个小 crate 并进相近模块，工作区从 14 个减到 11 个。
- 精简日志、HTTP 等依赖并升级 `serde`，依赖包从 940 个减到 483 个。
- 删掉联网搜索写死的厂商表和按模型名猜生图能力，改成插件自己声明。
- 首次安装供应商或工具插件会自动启用，并把默认模型同步给已接入的工具。
- 输出的 token 数不超过上下文上限，思考强度按真实支持裁剪。
- 各平台都不再需要字体图形库的 C 依赖，Linux 也不用装图形开发包。
- 新增本地时间模块，日志、日切归档和桌面统计统一用本机时区。
- 列表和矩阵的列对齐到像素级，冷缓存提示也修好了。

### Fixed

- 上游瞬时 502 到 504 最多重试 2 次，还能用的密钥不会被停用。
- 只有 429 响应体明确说配额用完，才进入冷却并换密钥。
- 删掉 macOS 下没用到的死代码，`-D dead-code` 构建才能过。
- 给 git 依赖的绘图库补版本号，`cargo-deny` 通配符校验才能过。

## [0.0.2] - 2026-12-11

### Added

- 技能库会扫描本机各款 AI 工具的技能目录，去重合并并清掉失效的软链接。
- 找到的技能可以「挪入共管」或「仅复制」，挪入前自动备份。
- 新增 `local/skills-manifest.json`，受管技能随 Git 同步。
- 网关和桌面端会记录四类协议下模型声明了多少工具、实际调用了哪些。
- 请求记录的「工具调用」筛选也覆盖模型工具调用。
- 托盘小窗用「请求记录」页签替掉「本地服务」。

### Fixed

- 「全部退出」能彻底停掉本机 `zenpie serve`，也不会误取消已装好的更新程序。
- 停服顺序改成先断开实时连接，再让服务自己停，超时后只结束自己的进程。
- `zenpie serve` 退出加了 2 秒超时，免得 Windows 文件被占用挡住自动更新。
- 模型信息查询不再限制厂商，任意 `供应商/模型` 都能查。
- 改上下文上限后会自动重写已接入 AI 工具的配置，并提醒重开会话。
- 各家缓存字段的叫法不同，现在都能认，后到的 0 也不会覆盖已有的值。
- 总输入和没有缓存数据时的统计口径也修正了。
- 技能库按插件声明的能力隔离，粘贴和手动导入表单不会串类。
- 路由「请求处理顺序」按钮改成明确的分段选中态，并说明模拟试跑次数。
- 请求流向图严格按实时数据画，空闲后自动退场。
- 托盘技能数不再把空的 `local/` 算进去，无关告警也不再刷日志。

## [0.0.1] - 2026-12-10

### Added

- 桌面工作台和本地服务合成一个 `zenpie` 可执行文件（ADR-0020）。
- Windows 和 macOS 发行包默认跑命令行，加 `--gui` 或双击 `ZenPie.app` 就打桌面界面。
- Linux 只通过多架构 Docker 镜像 `ghcr.io/zenappdev/zenpie` 发布，无头构建。
- 无头或 Docker 首次启动会生成密钥，并打印 `zenpie://connect?...` 配对链接。
- 新增 `zenpie key list|add|pair|remove|rotate` 管理这些密钥。
- 桌面端顶栏切换器和 `Ctrl+K` 可以粘配对链接一键连上远程服务器。
- 插件宿主分成 9 个槽位，每类插件占一个。
- 「插件管理」分成「已安装的插件」和「插件市场」，加了 7 个分类。
- 安装进度实时更新，也能装本地仓库里的插件。
- 默认启用纯净石墨主题（`GraphiteLight` / `GraphiteDark`，ADR-0008）。
- 「模型供应商」改成双栏，「路由与转发」里有一张接口格式兼容矩阵。
- 「MCP 服务」和「技能库」有一张按工具逐格开关的表格。
- 新增分类发现页和粘贴导入面板（密钥自动打码）。
- 内置自更新：各步校验 SHA-256，等旧进程退出才替换，连续失败 3 次就放弃。
- 多设备同步这时还靠系统 `git` 读写私有仓库，密钥端到端加密。
- 写本机 AI 工具配置前能先看差异，写入保留原有格式，出问题可以回滚。

### Changed

- 各平台都不再需要字体图形库的 C 依赖，Linux 也不用装图形开发包（ADR-0021）。
- 几个 crate 里重复的公共逻辑收成一份，架构文档和 CI 配置同步更新。
- 核心、宿主和网关仍然不编译任何 C 代码。
- 加密算法统一用 `graviola`，日志改成按天滚动写盘（ADR-0012（现 ADR-0021））。
- 桌面端能实时看到后台日志，顺带移除了几个只用一次的依赖。
- 全仓代码按职责拆成更内聚的子模块。
- 工作区加了常驻检查：不许死代码、不许 `mod.rs`、不许 `allow(...)`。

[Unreleased]: https://github.com/ZenAppDev/zenpie/compare/v0.4.3...HEAD
[0.4.3]: https://github.com/ZenAppDev/zenpie/compare/v0.4.2...v0.4.3
[0.4.1]: https://github.com/ZenAppDev/zenpie/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/ZenAppDev/zenpie/compare/v0.3.0...v0.4.0
[0.2.8]: https://github.com/ZenAppDev/zenpie/compare/v0.2.7...v0.2.8
[0.2.7]: https://github.com/ZenAppDev/zenpie/compare/v0.2.6...v0.2.7
[0.2.6]: https://github.com/ZenAppDev/zenpie/compare/v0.2.5...v0.2.6
[0.2.5]: https://github.com/ZenAppDev/zenpie/compare/v0.2.4...v0.2.5
[0.2.4]: https://github.com/ZenAppDev/zenpie/compare/v0.2.3...v0.2.4
[0.2.3]: https://github.com/ZenAppDev/zenpie/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/ZenAppDev/zenpie/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/ZenAppDev/zenpie/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/ZenAppDev/zenpie/compare/v0.1.9...v0.2.0
[0.1.9]: https://github.com/ZenAppDev/zenpie/compare/v0.1.8...v0.1.9
[0.1.7]: https://github.com/ZenAppDev/zenpie/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/ZenAppDev/zenpie/compare/v0.1.5...v0.1.6
[0.1.3]: https://github.com/ZenAppDev/zenpie/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/ZenAppDev/zenpie/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/ZenAppDev/zenpie/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/ZenAppDev/zenpie/compare/v0.0.9...v0.1.0
[0.0.9]: https://github.com/ZenAppDev/zenpie/compare/v0.0.8...v0.0.9
[0.0.8]: https://github.com/ZenAppDev/zenpie/compare/v0.0.7...v0.0.8
[0.0.7]: https://github.com/ZenAppDev/zenpie/compare/v0.0.6...v0.0.7
[0.0.6]: https://github.com/ZenAppDev/zenpie/compare/v0.0.5...v0.0.6
[0.0.5]: https://github.com/ZenAppDev/zenpie/compare/v0.0.4...v0.0.5
[0.0.4]: https://github.com/ZenAppDev/zenpie/compare/v0.0.3...v0.0.4
[0.0.3]: https://github.com/ZenAppDev/zenpie/compare/v0.0.2...v0.0.3
[0.0.2]: https://github.com/ZenAppDev/zenpie/compare/v0.0.1...v0.0.2
[0.0.1]: https://github.com/ZenAppDev/zenpie/releases/tag/v0.0.1
[0.1.4]: https://github.com/ZenAppDev/zenpie/compare/v0.1.3...v0.1.4
[0.1.5]: https://github.com/ZenAppDev/zenpie/compare/v0.1.4...v0.1.5
[0.1.8]: https://github.com/ZenAppDev/zenpie/compare/v0.1.7...v0.1.8
[0.4.2]: https://github.com/ZenAppDev/zenpie/compare/v0.4.1...v0.4.2