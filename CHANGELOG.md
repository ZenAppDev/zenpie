# Changelog

## [Unreleased]

## [0.0.4-rc.3] - 2026-12-11

### Added

- **CI/CD 分支 `-rc.N` 预发布流水线**：支持在任意本仓开发分支不合入 `main` 的前提下，通过给同仓 PR 贴 `release:rc` 标签（需维护者写权限，发版结束后自动移除标签并评论下载链接）或手动触发 `workflow_dispatch`（`release_mode=rc`）发布 `vX.Y.Z-rc.N` 预发布候选版；正式版仍严格锁定在 `main` 触发，预发布不回写分支版本与 `CHANGELOG.md`，也不改写 `:latest` 镜像指针。
- **OTA SemVer 2.0 预发布比较与更新通道**：`zenpie-x::ota` 支持纯 Rust SemVer 2.0 预发布解析与排序（`0.0.4-rc.1 < 0.0.4-rc.2 < 0.0.4`）及按通道隔离的 `ota-latest.json` 缓存；桌面端「设置 → 通用 → 软件更新」新增「接收预发布测试版」开关，CLI `zenpie update check|apply` 新增 `--channel` / `--prerelease` 选项。

### Changed

- **OTA 默认通道统一收敛为稳定版**：取消 `0.x` 阶段隐式自动探测预发布的行为，无论 `0.x` 还是 `1.x` 均默认仅接收正式版本，需用户主动开启预发布通道才推送 `-rc.N` 候选版。
- **插件管理页与安装确认弹窗体验重构**：点击插件市场「查看并安装」立即同帧弹出含骨架屏的安装确认弹窗并异步拉取权限说明（支持随时取消丢弃迟到回调与失败内联重试）；弹窗新增插件简介展示、同类型权限合并收敛、来源仓库下默认折叠校验值、右上角关闭按钮及「仅安装 / 安装并启用」双操作；插件管理主分段精简为「已安装 / 插件市场」，移除核心组件状态栏，已安装列表改为整行点击打开详情并将状态标签右置，刷新入口上移至主标题旁，「管理插件源」改为分段右侧文字入口并重构为标准 `520px` 滑出抽屉，「自动更新常规插件」与「隐藏已安装」统一对齐至分类筛选栏右侧，官方插件源与标签分别更新为 `ZenPie Official Plugins @ ZenAppDev` 与 `ZenAppDev社区`。

### Fixed

- **macOS 磨砂主题启动白屏与透明背板层级遮挡**：修复 macOS 下启用 Vibrancy 主题时的启动白屏及透明背板遮挡问题（#111）。

## [0.0.3] - 2026-12-11

### Added

- **纯 Rust CPUI 桌面端迁移**：彻底移除 `gpui-kit` 与 `tray-icon`，迁移至纯 Rust CPU 即时模式渲染框架 `cpui` / `cpui-desktop` / `cpui-icons`（`harfrust` + `skrifa` + `zeno` + `winit` + `softbuffer` + `accesskit`），1:1 复刻全部 16 个工作台页面、14 套主题（含 Win11 Mica/Acrylic 与 macOS Vibrancy 透底支持）、3 秒悬浮气泡提示、自绘托盘浮层/右键菜单及基于 `cpui::Offscreen` 的无头预览渲染，消除 GPU 上下文开销。
- **`Slot::Tools` 动态反射至 `/mcp` 与零拷贝媒体代理**：启用 `Slot::Tools` 运行时与多槽位总线（`provider:<id>`），自动将激活的工具插件反射至 `/mcp` 与桌面端「MCP 服务」矩阵；新增 `<cache>/media/` 临时盘 LRU（`256 MiB` / `1h` TTL）与 `/v1/media/{id}` 鉴权下载、`/v1/videos/{id}/content` 零拷贝流式代理，并按 `output_modalities` 过滤纯媒体模型不进入对话路线。
- **全量跨设备配置同步与端到端加密远程密钥**：同步范围扩展至 `router` / `zone_profiles`、`policy.json`、`providers.json`（`model_visibility`）、`agent-active.json`、`agent-sync-policies.json` 与过滤窗口坐标的 `DesktopPrefs`；新增 15 分钟双向自动同步（`auto_sync`）、`latest_wins` 冲突裁决及经本机 `MasterKey` 加密备份在 `desktop-nodes.keys.json` 的远程管理密钥端到端加密同步。
- **远程服务器全工作区直管与配对自动推导**：支持一键粘贴 `zenpie://connect?...`、URL 或裸 IP / Tailscale 地址并自动推导 `:3626` / `:3625` 端口与网络范围，自动签发专用 `api_key`；支持直管远端供应商、模型、受管技能（`/api/v1/skills*`）、`AGENTS.md`（`/api/v1/agent-rules`）与同步策略（`/api/v1/agent-policies`），同时锁定本机配置文件写入。
- **插件生态与脱敏对比面板**：官方索引接入小米 MiMo、阶跃星辰 StepFun 等供应商及 `tools-web-search` / `tools-media-gen`；插件详情页新增 `middleware-redact` 脱敏前后对比预览卡片。

### Changed

- **工作区 14→11 crate 收敛与统一 `0.0.3` 版本**：将 `zenpie-edit` 并入 `zenpie-agent::edit`、`zenpie-client` 并入 `zenpie-desktop::client`、`zenpie-plugin-test` 并入 `zenpie-plugin::testing`；全部 11 个工作区 crate（含 `zenpie-abi` / `zenpie-decl` / `zenpie-api` / `zenpie-plugin`）统一跟随 `[workspace.package].version = "0.0.3"`；精简 `tracing` / `reqwest` / `url` / `bytes` / `futures-util` 并更新 `serde` 至 `1.0.230`（`Cargo.lock` 依赖包由 940 降至 483）。
- **移除 WebSearch 硬编码与统一目录/上下文上限裁剪**：删除 `web_search` 9 厂商硬编码表、模型名猜图启发式与桌面端固定 5 引擎搜索卡片，全面改为插件能力声明与通用 `ui-decl`；首次安装 `Slot::Provider`/`Slot::Tools` 插件自动激活并向已接入 AI 工具同步默认模型，`models_dev`（v2）与路由/推理全程严格执行 `output <= min(context, effective_cap)` 与真实思考强度裁剪。
- **全工作区零 C 守门收紧与本机时区日志**：移除全平台 `freetype-sys` 例外与 Linux 图形 `-dev` 依赖；新增纯 Rust `zenpie-x::local_time`，统一网关日志、日切归档与桌面端统计至本地 OS 时区，并完成全端列表/矩阵像素级列对齐与冷缓存提示修复。

### Fixed

- **瞬时 `502..=504` 重试与仅确认配额耗尽才冷却 `429`**：网关对上游瞬时 `502..=504` 最多重试 2 次且不拉黑健康密钥，仅在 `429` 响应体确认配额耗尽时才触发冷却与密钥轮换。
- **macOS 编译与 `cargo-deny` 依赖校验修复**：移除 macOS 下未使用的 `mark_started_minimized` 死代码以通过 `-D dead-code` 构建门禁，并为工作区 `cpui` / `cpui-desktop` / `cpui-icons` git 依赖补全版本号以通过 `cargo-deny` 通配符校验。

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

[Unreleased]: https://github.com/ZenAppDev/zenpie/compare/v0.0.4-rc.3...HEAD
[0.0.4-rc.3]: https://github.com/ZenAppDev/zenpie/compare/v0.0.4-rc.2...v0.0.4-rc.3
[0.0.3]: https://github.com/ZenAppDev/zenpie/compare/v0.0.2...v0.0.3
[0.0.2]: https://github.com/ZenAppDev/zenpie/compare/v0.0.1...v0.0.2
[0.0.1]: https://github.com/ZenAppDev/zenpie/releases/tag/v0.0.1
