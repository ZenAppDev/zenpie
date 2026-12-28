# Changelog

## [Unreleased]

### Added

- Windows 标准安装与卸载程序（NSIS）：支持 x64 与 ARM64 当前用户安装（`%LOCALAPPDATA%\Programs\ZenPie`）、开始菜单与桌面快捷方式、可选加入用户 `PATH`、标准「已安装的应用」卸载入口（`Uninstall.exe`）及卸载时可选清理用户数据，并新增 `zenpie stop --all` 优雅关闭主窗口、托盘与本地服务。
- 技能安全自动更新与 Git 同名关联：支持按仓库聚合检查已锁定技能新提交、对本机/已纳管技能关联 GitHub 来源，并在静态安全审计无新增风险时原子更新。

### Changed

- 移除 Windows 启动时自动复制到 `~/.zenpie/bin` 的自安装机制，直接运行即原地启动；设置页保留按当前程序路径重新创建桌面与开始菜单快捷方式入口。
- Windows 卸载版本同步、开机自启与用户 `PATH` 读写统一改为原生 Win32 Registry API（`advapi32` / `user32`），不再拉起 `reg.exe`。
- 全仓移除 `serde`、`serde_json`、`reqwest` 与 `tokio-tungstenite`，迁移至 `deser`、`hyper` + `tokio-rustls` 原生 HTTP/WebSocket 客户端。
- 客户端与托盘点击「检查更新」自动串行检查、下载并重启应用；默认开启 `auto_download`，解耦自动检查、自动下载与空闲自动应用偏好。
- 精简全仓死代码、重复封装与泛型单态化膨胀（`zenpie-core`、`zenpie-x`、`zenpie-host`、`zenpie-agent`、`zenpie-gateway`、`desktop-model`、`zenpie-desktop`），优化流式遥测锁竞争、SVG 样式解析、模型/路由目录索引与桌面界面每帧内存克隆。

### Fixed

- 修复外部技能扫描、纳管、清理与私密技能巡检误报按需路由目录 `zenpie-skills` 的问题，统一将其作为保留目录名排除并回收空目录骨架。
- 修复托盘右键快捷菜单底部出现多余空白的问题，按实际行高、分割线与内外同心圆角精确计算菜单高度。
- 修复外部技能扫描因孤立 `.zenpie-managed.json` 跳过未登记技能、下载更新缺少进度条及 `auto_update_plugins` 关闭后仍轮询插件索引的问题。
- 修复网关本地导入路径校验、流式响应模式探测与租约生命周期、MCP OAuth 令牌失效判定、管理密钥轮换原子性及推理超时预算透传问题。
- 修复桌面端 GitHub 同步配置表单漏读 `owner`、全局规则延迟覆盖草稿、弹窗提交期间取消/关闭与异步流状态串扰、用量统计漏计 1 小时缓存写入及工作区切换状态残留问题。

## [0.2.8] - 2026-12-27

### Changed

- 拆分无头网关、客户端模型层与桌面渲染壳：配置、OTA、AI 工具同步、Skills/MCP 管理与系统接口统一收口至 `zenpie-gateway`，管理通道切换为纯 `/api/v1/ws` WebSocket；`desktop-model` 精简为纯客户端模型库，`zenpie-desktop` 精简为薄 `cpui` 渲染壳。
- 发版说明新增按平台与 Docker 分类的下载徽章表，清理无调用死代码与过期资源。

### Fixed

- 修复远程节点更新与新增缺少 `.await`、SVG 切片越界、`toml_edit` 接管基线解析、外部技能符号链接收纳与列表悬停圆角裁切问题。

## [0.2.7] - 2026-12-25

### Fixed

- 托盘面板底部与右键菜单随主窗口状态切换「打开主窗口 / 关闭主窗口」，关闭主窗口不影响托盘与本地服务。
- 修复桌面版 AI 工具（OpenCode Desktop、Freehand Desktop 等）探测遗漏问题，接入插件 `probe_paths` 与自定义安装路径识别。

## [0.2.6] - 2026-12-25

### Added

- 新增单供应商按需刷新额度接口与卡片刷新按钮、任意供应商手动补充自定义模型及 `models.dev` 种子目录回退。
- 路由配置新增跨供应商同名模型自动组网 `auto/<model>`（`auto_group_models`）。

### Changed

- 重构「用量与额度」页为「用量统计 / 供应商额度」分段视图；OOBE 默认预选核心协议、路由、用量、模型目录、MCP 与技能插件。
- Wasm 宿主支持按模块摘要跨插件共享 `WasmModule`，优化推理热路径解析与零拷贝透传。

### Fixed

- 修复从 v0.2.4 升级后信任账本与同步状态迁移丢失、macOS `.app` 包 OTA 整包更新一致性、macOS 托盘辅助包 Dock/焦点问题，以及「仅退出界面」误退托盘进程的问题。

## [0.2.5] - 2026-12-24

### Changed

- 插件宿主与 SDK 移除 ABI 1.0 兼容层，统一至 ABI 1.1；简化 `zenpie plugins install/update` 为一步执行；合并本机账本、同步状态与 OTA 锁文件。

### Fixed

- 修复 Wasm 共享全局 `Engine` 引发的内存增长、清理缓存导致直连模型短暂 404、macOS 冷启动字体全盘扫描卡顿、macOS 顶栏交通灯对齐、小目录直连供应商默认启用模型为空，以及 macOS 签名应用包 OTA 更新被 Gatekeeper/AMFI 拦截的问题。

## [0.2.4] - 2026-12-24

### Added

- 插件宿主新增 `host::asset-read` 只读资产读取能力，插件市场索引升级至 v2 按插件拆分结构与 ETag 缓存。

### Changed

- 桌面端覆盖层与表单统一为右侧滑出抽屉；总览实时流转图接入真实 AI 工具与供应商 SVG 图标。

### Fixed

- 修复 Wasm 插件首次编译加载时的互斥锁自死锁问题。

## [0.2.3] - 2026-12-24

### Changed

- 控制通道切换为同端口（`:3626`）WebSocket 多路复用与 gzip 帧压缩；精简全仓代码量 30%+ 与外部依赖，打包脚本合并为 `scripts/release.py`。
- 优化推理热路径、MCP/Skills 缓存与网关/桌面常驻内存，支持空闲 Wasm 插件冷驱逐与按需唤醒。

### Fixed

- 修复预发布（RC）版本更新日志缺失与 CI 资产上传顺序问题。

## [0.2.2] - 2026-12-23

### Changed

- 重构计费模式、用途归因与多维用量明细；新增管理端 gzip 压缩与单往返工作区聚合接口，优化远程切换与热路径性能。

## [0.2.1] - 2026-12-23

### Added

- 新增模型费用精确计价与未计价提示、多维「用量与额度」分析页、统一 OTA 状态机（含健康检查、自动回滚与外部包管理器检测）及 AI 工具声明式能力矩阵。

### Changed

- 桌面端视觉收敛为 4 套主题与胶囊导航；全量 AI 工具插件统一清理钩子、BOM 剥离与基线恢复；工具链切回 Rust `stable` 并消除泛型单态化膨胀。

### Fixed

- 修复 Windows Stdio MCP、MCP OAuth 2.1、Skills frontmatter 解析、插件生态流式与配额问题及 macOS CI/公证流程。

## [0.2.0] - 2026-12-22

### Changed

- 桌面端拆分为 `zenpie serve`、`zenpie --tray` 与 `zenpie --gui` 三个独立进程模式；关闭主窗口释放界面与显存占用，托盘与本地服务保持常驻；`cpui` 升级至 0.4.3。

[Unreleased]: https://github.com/ZenAppDev/zenpie/compare/v0.2.8...HEAD
[0.2.8]: https://github.com/ZenAppDev/zenpie/compare/v0.2.7...v0.2.8
[0.2.7]: https://github.com/ZenAppDev/zenpie/compare/v0.2.6...v0.2.7
[0.2.6]: https://github.com/ZenAppDev/zenpie/compare/v0.2.5...v0.2.6
[0.2.5]: https://github.com/ZenAppDev/zenpie/compare/v0.2.4...v0.2.5
[0.2.4]: https://github.com/ZenAppDev/zenpie/compare/v0.2.3...v0.2.4
[0.2.3]: https://github.com/ZenAppDev/zenpie/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/ZenAppDev/zenpie/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/ZenAppDev/zenpie/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/ZenAppDev/zenpie/compare/v0.1.9...v0.2.0
