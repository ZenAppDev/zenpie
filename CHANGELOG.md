# Changelog

## [Unreleased]

### Added

- **统一单二进制架构 `zenpie`（ADR-0020）**：将原 `zenpie-desktop` 与 `zenpied` 收敛为唯一可执行入口 `zenpie`（工作区按 `zenpie`、`zenpie-gateway`、`zenpie-desktop` 三 crate 分层）；默认运行 CLI 与无头网关（`zenpie serve`、`status`、`stop`、`mcp`、`plugins`、`peers`、`sync`、`update`、`safe-mode`），传入 `--gui` 或通过 macOS `ZenPie.app` / Windows 快捷方式 / 资源管理器双击启动原生 Material 3 桌面工作台并自动拉起同份二进制的本地网关。
- **零 C 纯 Rust 微内核与多协议网关**：核心、宿主与网关库（`zenpie-core`、`zenpie-host`、`zenpie-gateway`）全栈零 C 编译并支持 `--no-default-features` 无头构建与多架构 Docker 镜像（`ghcr.io/zenappdev/zenpie/zenpie`）；内置加密 `KeyPool`、OpenAI Chat / Responses / Anthropic / Gemini 四协议（12 组）兜底转换、同协议透传（`embeddings`/`rerank`/`systemone`）、混合 WebSearch、多例 `middleware.*`/`observer.*` 管线、对等联邦与跨设备私有 Git 同步。
- **插件生态与本地 Agent 安全接入**：支持 `1.x` Core Wasm（`wasmi`）与声明式插件，提供独立独占插件 `mcp-hub`/`skills-hub`/`router-core`/`protocol-bridge` 接管、`registry.json` 来源绑定自发现与 Stage 0 权限 Diff 确认，以及内嵌 `zenpie-agent` 的 `Plan-Only` Diff 预览、保格式落盘与一键回滚。
- **单二进制纯 Rust OTA 与三平台分发**：全平台收敛为单一 `zenpie` 产物家族（macOS / Windows 提供 GUI + CLI 单二进制与 macOS `.dmg`，Linux 与 Docker 提供零图形依赖的无头 `zenpie`），具备四重流式 SHA-256 校验、IPC 进程退出等待、`--gui` 自动重拉起与三振熔断对账。

[Unreleased]: https://github.com/ZenAppDev/zenpie/commits/HEAD
