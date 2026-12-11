# Changelog

## [Unreleased]

## [0.0.2] - 2026-12-11

### Added

- **全局外部技能发现与一键挪入共管**：`zenpie-agent` 与桌面端技能库新增本机多工具全局技能扫描（`~/.agents/skills`、`~/.pi/agent/skills`、`~/.claude/skills`、`~/.codex/skills`、`~/.config/opencode/skills`、DSH 等）、去重合并、失效符号链接清理与一键「挪入共管 / 仅复制」（自动快照备份与跨设备逻辑路径规约）；同步新增 `local/skills-manifest.json` 与受管 `local/skills/<id>/**` Git 同步。
- **四协议模型工具调用追踪与托盘请求记录**：网关与桌面端完整记录并展示 OpenAI Chat / Responses、Anthropic、Gemini 的声明工具数与触发工具调用明细，并将请求记录「工具调用」筛选扩展至模型工具调用；托盘小窗以固定高度分页的「请求记录」页签替换「本地服务」。

### Fixed

- **全部退出与自动 OTA 停服全链路加固**：修复「全部退出」未能彻底停止本地 `zenpie serve` 且在待更新状态下误取消已装弹后台 OTA 替换器的问题；停服流程调整为先断开 SSE 连接再依次执行 IPC `stop` → HTTP `/admin/shutdown` 兜底 → 超时核验非自身 PID 安全终结，并为 `zenpie serve` 退出加上有界 `shutdown_timeout(2s)`，避免 Windows 映像锁阻塞自动 OTA 替换。
- **全供应商思考强度系统性富化与上下文自动同步**：`models_dev` 补全取消硬编码厂商限制，支持任意 `<vendor>/<model>` 动态查询、计划/区域后缀剥离、跨目录回退、Meta Muse 全族规则与旧兜底缓存升级；桌面端与托盘修改上下文上限后自动重同步已接入 AI 工具配置并提醒已开会话重载生效。
- **缓存命中与写入统计修复**：统一兼容 `cache_write_tokens` / `cache_creation_tokens` / `cache_creation.ephemeral_*` 等缓存字段别名，采用非零优先与流式单调取大合并防尾包 `0` 覆盖，修正总输入归一化与无缓存数据时的展示口径。
- **技能库隔离、路由清晰化、实时流图与托盘计数**：按 `Capability` 严格隔离技能库与 MCP 粘贴/手动导入表单；将路由「请求处理顺序」按钮改为明确分段选中态并补充模拟试跑计数说明；请求动态流向画布改为严格实时并在空闲后自动退场；修复托盘技能计数误计空 `local/` 目录问题，并精准静默无害的 `gpui-kit-font-that-is-not-installed` 探针日志告警。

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

[Unreleased]: https://github.com/ZenAppDev/zenpie/compare/v0.0.2...HEAD
[0.0.2]: https://github.com/ZenAppDev/zenpie/compare/v0.0.1...v0.0.2
[0.0.1]: https://github.com/ZenAppDev/zenpie/releases/tag/v0.0.1
