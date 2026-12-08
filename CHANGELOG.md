# Changelog

## [Unreleased]

## [0.1.1] - 2026-12-08

- 联网搜索不再是单独的插件：搜索工具 `web_search` / `fetch` 改由 MCP 插件提供，在桌面端 MCP 页面里配置搜索源、Key 和可以使用它的 Agent。新加的搜索工具默认对所有 Agent 隐藏，需要手动分配。`fetch` 通过搜索服务商的正文抽取接口获取网页内容，不允许抓取本机或内网地址。
- 插件接口变更：取消独立的 `websearch` 槽位，按旧接口编写的联网搜索插件不能再加载。
- 升级提示：已安装 `websearch-hub` 0.1.0 的用户，升级后该插件会因槽位不受支持而停止加载，原有搜索源设置和 Key 不会自动迁移。请把 `mcp-hub` 更新到 0.2.0 或更高版本，在 MCP 页面重新添加搜索源和 Key，并把 `web_search` / `fetch` 分配给需要的 Agent。

## [0.1.0] - 2026-12-08

### Added

- **纯 Rust 微内核插件加载器（Zero-C）**：基于 `wasmi` 的 Core Wasm 插件沙箱与 7 阶段生命周期（Stage 0 清单与联合 SHA-256 → Stage 2 信任账本与独占槽位守门 → Stage 4 静态校验 → Stage 6 无中断热重载 → Stage 7 崩溃探针隔离与安全模式），零 C/C++ 编译依赖（`CC=/usr/bin/false` 验证通过）。
- **双端口网关守护进程 `zenpied`**：独立推理面（`127.0.0.1:3625`，OpenAI `/v1/chat/completions`、Anthropic `/v1/messages` 与聚合 `/mcp`）与管理面（`127.0.0.1:3626`，`X-Zenpie-Admin-Key` + SSE 事件流）；内置加密 KeyPool（随机 / 轮询 / 故障转移与 429/401 冷却隔离）、本机安全 IPC、`zenpied mcp` stdio 桥接、`zenpied plugins install --dev` / `remove` 与多架构零 C `Dockerfile`。
- **本地 Agent 接入宿主 `zenpie-agent`**：`Plan-Only` 声明式配置变更计划、原生 LCS 逐行 Diff 预览、SHA-256 确认原子落盘、自动快照与一键回滚，兼容 `claude` / `codex` / `opencode` / `pi` / `zed` / `dsh` 及 `skills-hub`。
- **原生跨平台桌面端 `zenpie-desktop`（gpui）**：三区侧栏与四套标准页面模板、总览 / 模型与 KeyPool / Agent 接入 / 能力中心矩阵 / 插件中心 / 用量与日志 / 通用设置全实景接入、`⌘K / Ctrl+K` 命令面板、三平台单实例锁与用户级开机自启。
- **插件自发现、热更新与纯 Rust 双进程 OTA**：官方/社区多源 `registry.json`（ETag / 304 / 离线缓存）、Stage 0 权限 Diff 原生审批、热重载失败自动回滚（保留 `data/`）；以及四重校验、持久化暂存、三振熔断与三平台原子替换的桌面端和无头 `zenpied` 自更新闭环。

[Unreleased]: https://github.com/ZenAppDev/zenpie/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/ZenAppDev/zenpie/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/ZenAppDev/zenpie/releases/tag/v0.1.0
