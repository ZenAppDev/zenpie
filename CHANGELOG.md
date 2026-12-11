# Changelog

## [Unreleased]

### Added

- **纯 Rust CPUI 桌面端迁移**：彻底移除 `gpui-kit` 与 `tray-icon`，迁移至纯 Rust CPU 即时模式渲染框架 `cpui` / `cpui-desktop` / `cpui-icons`（`harfrust` + `skrifa` + `zeno` + `winit` + `softbuffer` + `accesskit`），1:1 复刻全部 16 个工作台页面、14 套主题（含 Win11 Mica/Acrylic 与 macOS Vibrancy 透底支持）、3 秒悬浮气泡提示、自绘托盘浮层/右键菜单及基于 `cpui::Offscreen` 的无头预览渲染，消除 GPU 上下文开销。

- **全量跨设备配置同步与端到端加密远程密钥**：同步范围扩展至 `router` / `zone_profiles`、`policy.json`（`model_policy` 与 `web_search_mode`）、`providers.json`（`model_visibility`）、`agent-active.json`、`agent-sync-policies.json` 与白名单过滤非窗口坐标的 `DesktopPrefs`；新增默认 15 分钟双向自动同步（`auto_sync`）与 `latest_wins` 较新优先冲突裁决，并在开启 `sync_secrets` 与 `sync_peers_template` 时支持将转发 `api_key` 及经本机 `MasterKey` 备份在 `desktop-nodes.keys.json` 的远程管理密钥端到端加密同步至私有 Git 仓库。
- **WebSearch 三模式混合路由与多源混排**：推理面支持模型原生直通厂商差异适配（DeepSeek、OpenRouter、xAI、Volcengine/Ark 等）、`mcp-hub` 内置搜索源（注入 `ctx.now_unix_secs` 与 `ctx.from_inference` 并支持 `SearchSourceDraft.mix` 多源混排）与通过 `search.mcp_tool` 委派至第三方 MCP 工具的三路径路由。
- **插件市场新供应商生态接入**：官方插件索引新增小米 MiMo（`provider-mimo`）、阶跃星辰 StepFun（`provider-stepfun`）及 Kimi、Qwen、Volcengine、SiliconFlow、xAI、Vercel、Groq、Mistral 等供应商插件（含配额查询与思考强度适配），同步更新 `mcp-hub`、`skills-hub` 与 `middleware-redact`。
- **远程服务器全工作区直管与配对自动推导**：连接面板支持一键粘贴 `zenpie://connect?...` 配对串、URL 或裸 IP / Tailscale 地址并自动推导 `:3626` / `:3625` 端口与网络范围，勾选转发时自动签发专用 `api_key`；切入远程服务器后可直管供应商与模型、受管技能（`/api/v1/skills*`）、全局 `AGENTS.md` 规则及 Agent 同步策略（`/api/v1/agent-rules`、`/api/v1/agent-policies`），同时锁定本机工具原生配置文件写入。
- **脱敏对比预览面板与 3 秒气泡提示**：插件详情页新增 `middleware-redact` `test_redact` 脱敏前后对比预览卡片（展示原文、脱敏、还原结果、占位符映射与未还原校验）；顶栏状态提示升级为顶栏下方 3 秒自动收起的悬浮气泡提示（Bubble Toast）。

### Changed

- **全工作区零 C 守门收紧与依赖/代码清理（ADR-0021）**：随着 CPUI 迁移彻底移除全平台 `freetype-sys` 例外与 Linux 图形 `-dev` 编译依赖；推进工作区 crate 与第三方依赖收敛，统一跨 crate 重复公共原语（递归清理、进程终止、推理强度阶梯、MCP 标识归一化、网络区域判定与百分比编码），将 `docstrata` 锁定至 `v3.0.0`，并同步刷新架构文档、架构图与 CI 配置。

- **本机操作系统时区日志与统计对齐**：新增纯 Rust 零 C 零 `unsafe` 本机时区转换（`zenpie-x::local_time`），统一网关 JSONL 审计日志、运行日志按日切分与 7 天清理、`LocalRfc3339Timer` 时间戳及桌面端用量/请求记录/托盘统计至本地 OS 时区。
- **技能库目录整合与全端 UI 对齐校准**：技能库「发现黄页」合并精选目录、关键词搜索与 `owner/repo` 仓库直查并支持一键清理无效本机空目录；系统校准二维矩阵表头与行内缩进、日志流、请求列表、路由别名、4×4 协议矩阵与脱敏对比面板的列宽及基线对齐。
- **`zenpie-x` 公共原语收敛与零 C 清理**：移除已归档的 `spikes/` 探针目录与冗余锁文件，将 `SingleFlight`、`root_store` / TLS 客户端配置与 `enc:v1:` 主密钥原语统一收敛至 `zenpie-x`，移除 `zenpie-core` 冗余 `rustls` 直接依赖并保持核心链路零 C 编译。

### Fixed

- **插件更新检查冷缓存误报修复**：修复未同步启用订阅源本地索引前，插件更新检查将「冷缓存缺失」误判为「来源订阅源不可用」并持久化错误摘要的问题。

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

- **全工作区零 C 守门收紧与依赖/代码清理（ADR-0021）**：随着 CPUI 迁移彻底移除全平台 `freetype-sys` 例外与 Linux 图形 `-dev` 编译依赖；推进工作区 crate 与第三方依赖收敛，统一跨 crate 重复公共原语（递归清理、进程终止、推理强度阶梯、MCP 标识归一化、网络区域判定与百分比编码），将 `docstrata` 锁定至 `v3.0.0`，并同步刷新架构文档、架构图与 CI 配置。

- **全栈密码学与日志依赖瘦身**：核心、宿主与网关全栈保持零 C 编译（ADR-0012）；密码学原语统一收敛至 `graviola`（`zenpie-x::crypto`），以纯 `std` 按日滚动后台写盘器与 `tracing_subscriber::filter::Targets` 替代 `tracing-appender` 与正则过滤，桥接运行时日志至桌面实时流，并移除 `serde-saphyr`、`anyhow` 等单点依赖。
- **模块化拆分与永久质量门禁**：全仓代码按职责拆分为内聚子模块，并在 `[workspace.lints]` 与 `zenpie-deps-guard` 启用永久门禁：`dead_code = "deny"`、`mod_module_files = "deny"`、`unused_dependencies = "warn"`、零 `mod.rs`、零 `allow(...)` 属性以及单文本文件 `<= 1100` 行硬上限。

[Unreleased]: https://github.com/ZenAppDev/zenpie/compare/v0.0.2...HEAD
[0.0.2]: https://github.com/ZenAppDev/zenpie/compare/v0.0.1...v0.0.2
[0.0.1]: https://github.com/ZenAppDev/zenpie/releases/tag/v0.0.1
