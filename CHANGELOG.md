# Changelog

## [Unreleased]

## [0.0.1] - 2026-12-10

### Added

- **统一单二进制架构 `zenpie`（ADR-0020）**：将桌面工作台与本地服务收敛为唯一可执行文件 `zenpie`（按 `zenpie`、`zenpie-gateway`、`zenpie-desktop` 三 crate 分层）。Windows 与 macOS 原生发行包默认运行 CLI，传入 `--gui` 或通过 `ZenPie.app` / 快捷方式 / 双击启动桌面界面并自动拉起本地服务；Linux 统一通过多架构 Docker 镜像 `ghcr.io/zenappdev/zenpie` 交付（`--no-default-features` 无头构建，零图形依赖）。
- **远程服务器一键配对与 `zenpie key` 密钥管理**：无头或 Docker 首次启动自动生成主密钥、初始管理密钥（`zpa_...`）与 AI 调用密钥（`zpk_...`），并在终端输出 `zenpie://connect?...` 配对链接；新增 `zenpie key list|add|pair|remove|rotate` 命令，桌面端顶栏切换器与 `Ctrl+K` 支持粘贴配对链接一键连接远程服务器并实时切换管理视图。
- **9 槽位插件体系与 7 分类双轴插件管理**：插件宿主扩展至 9 个槽位（`router`、`mcp`、`skills`、`protocol`、`provider`、`agent`、`tools`、`middleware`、`observer`），桌面端「插件管理」重构为「已安装的插件 / 插件市场」双轴视图与 7 类分类胶囊（全部、核心组件、模型供应商、AI 工具、实用工具、请求处理、用量统计），支持核心组件状态栏、实时安装状态关联与桌面本地仓库插件预览安装。
- **石墨原生桌面工作台、2D 工具分配矩阵与发现黄页**：默认启用纯净石墨主题（`GraphiteLight` / `GraphiteDark`，ADR-0008）与 `gpui-kit` `Presence` 动效（空闲帧零 CPU/GPU 占用）；重构双栏「模型供应商」、顶部切换「路由与转发」（含内联 `4×4` 接口格式兼容矩阵），在「MCP 服务」与「技能库」内置按 AI 工具逐列开关的 2D 分配矩阵、分类发现黄页与自动脱敏粘贴导入面板，并将全端界面文案统一为直白中文。
- **单二进制纯 Rust 自更新与跨设备同步**：内置基于四重流式 SHA-256 校验、进程退出等待与三振熔断对账的桌面/本地服务自更新，支持基于系统 `git` 的私有仓库多设备配置同步与本机 AI 工具配置差异预览、保格式写入与回滚。

### Changed

- **全栈密码学与日志依赖瘦身**：核心、宿主与网关全栈保持零 C 编译（ADR-0012）；密码学原语统一收敛至 `graviola`（`zenpie-x::crypto`），以纯 `std` 按日滚动后台写盘器与 `tracing_subscriber::filter::Targets` 替代 `tracing-appender` 与正则过滤，桥接运行时日志至桌面实时流，并移除 `serde-saphyr`、`anyhow` 等单点依赖。
- **模块化拆分与永久质量门禁**：全仓代码按职责拆分为内聚子模块，并在 `[workspace.lints]` 与 `zenpie-deps-guard` 启用永久门禁：`dead_code = "deny"`、`mod_module_files = "deny"`、`unused_dependencies = "warn"`、零 `mod.rs`、零 `allow(...)` 属性以及单文本文件 `<= 1100` 行硬上限。

[Unreleased]: https://github.com/ZenAppDev/zenpie/compare/v0.0.1...HEAD
[0.0.1]: https://github.com/ZenAppDev/zenpie/releases/tag/v0.0.1
