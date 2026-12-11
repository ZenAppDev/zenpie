---
sources: [PRODUCT.md, crates/zenpie-core/src/router.rs, crates/zenpie-gateway/src/gateway/mcp_servers.rs, crates/zenpie-gateway/src/gateway/protocol_codec.rs, crates/zenpie-agent/src/skills_library.rs, crates/zenpie-decl/src/schema.rs, crates/zenpie-desktop/src/win_install.rs, docs/architecture/01-architecture.md, docs/architecture/04-cicd-ota.md]
recheck-when: "third-party hubs routinely replace core routing or MCP/Skills, or Windows adopts MSI/MSIX signing"
created: 2026-12-09
---

# Ship built-in core hubs with zenpie-decl 1.1 and Windows self-install

## 背景

早期路线要求用户先安装外部 `router-core`、`mcp-hub`、`skills-hub` 与 `protocol-hub` 插件，基础工作台才能运转。这导致全新安装缺少开箱能力，`skills-hub` 经通用设置内联存储正文引起 `agent-settings.json` 膨胀，且 Windows 便携包原方案落盘到 `%LOCALAPPDATA%\ZenPie\bin\` 与 `~/.zenpie/` 分裂。

## 结论

采用 Route B 架构演进，将高频核心中枢内置进宿主，同时保留插件覆写通道与 `1.x` 契约兼容：

1. **内置四大核心中枢与四协议兜底**：网关内置纯 Rust 路由（`crates/zenpie-core/src/router.rs`）、MCP 与 5 种搜索源（`crates/zenpie-gateway/src/gateway/mcp_servers.rs`）及四协议 12 组兜底转换（`crates/zenpie-gateway/src/gateway/protocol_codec.rs`）。本机 `zenpie-agent` 内置 Skills Hub（`crates/zenpie-agent/src/host.rs`、`skills_library.rs`）。外部独占插件显式激活时仍优先接管；全新安装默认关闭内置 MCP 与 Skills（保留旧数据迁移、安装外部独占插件或在「插件管理 / 设置」中一键开启的启用路径），未启用时经 `Status.mcp_enabled` / `skills_enabled` 严格收起侧栏与托盘入口。
2. **Skills 相对路径与防膨胀隔离**：`agent-settings.json` 严禁内联 `skills[].files`，启动时自动压缩迁移旧数据；路径统一为 POSIX 相对路径，隔离 `origin: "remote"`（`<id>`，`skills-lock.json` 追踪）与自建 `origin: "local"`（`local/<id>`）。
3. **第三方插件收敛与 `zenpie-decl 1.1`**：日常插件扩展聚焦 `provider`、`agent`、`middleware`、`observer` 多例槽位；`crates/zenpie-decl/src/schema.rs` 以加法形式新增 `1.1` 类型化 `ConfigSchema`、`ActionSpec` 与 `StatusView`，兼容 `1.0` JSON 并替代 `invoke-action` 绕路。
4. **Windows `~/.zenpie/bin/` 自安装**：`crates/zenpie-desktop/src/win_install.rs` 在发布版首次启动时原子安装到 `~/.zenpie/bin/` 并嵌入 PE 图标。桌面与开始菜单快捷方式经纯 Rust Win32 COM 创建，登录自启默认带 `--minimized`，支持 `ZENPIE_NO_INSTALL=1` 便携豁免。

## 否决的方案

- **继续强制外置全部核心 Hub**：首次启动即为空壳，离线与升级脆弱，且被迫绕道通用 JSON 存取。
- **彻底移除独占插件槽位**：阻断社区整块替换默认实现的路径，并破坏既有加载器与 E2E 契约。
- **沿用 `%LOCALAPPDATA%\ZenPie\bin\` 与脚本建快捷方式**：程序与数据根目录分裂，并引入 PowerShell 调用风险。

## 重查条件

当社区高频替换核心 Hub 成为主流，或 Windows 发布切换至正式签名的 MSI/MSIX 安装包时，重新评估本决策。
