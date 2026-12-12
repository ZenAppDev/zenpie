---
sources: [PRODUCT.md, crates/zenpie-core/src/router.rs, crates/zenpie-gateway/src/gateway/mcp_servers.rs, crates/zenpie-gateway/src/gateway/mcp_registry.rs, crates/zenpie-gateway/src/gateway/tools_reflect.rs, crates/zenpie-gateway/src/gateway/protocol_codec.rs, crates/zenpie-agent/src/skills_library.rs, crates/zenpie-decl/src/schema.rs, crates/zenpie-desktop/src/win_install.rs, docs/architecture/01-architecture.md, docs/architecture/04-cicd-ota.md]
recheck-when: "local stdio MCP subprocess pool requires new host RPC primitives, protocol_codec.rs is retired once protocol-bridge ships by default, or Windows adopts MSI/MSIX signing"
created: 2026-12-09
---

# Ship built-in core hubs with zenpie-decl 1.1 and Windows self-install

## 背景

早期路线要求用户安装外部 `router-core`、`protocol-hub` 等插件后网关才能运转；同时曾尝试在宿主内置 MCP/WebSearch 与 Skills 运行时和黄页抓取，但导致主仓与 `ZenAppDev/zenpie-plugins` 双份维护。此外，`skills-hub` 曾内联正文导致 `agent-settings.json` 膨胀，Windows 旧便携路径也与 `~/.zenpie/` 分裂。

## 结论

保留高稳定的内置路由与协议兜底底座，并将 MCP、Skills、联网搜索与黄页发现彻底下沉至独立插件（2026-12-12 随上游 `v0.0.4` 后端同步修订本条）：

1. **内置路由与四协议兜底**：网关内置纯 Rust 路由（`crates/zenpie-core/src/router.rs`）与四协议 12 组兜底转换（`crates/zenpie-gateway/src/gateway/protocol_codec.rs`）。外部独占 `router` / `protocol` 插件激活时仍优先接管。
2. **移除宿主内置 MCP/Skills 运行时与黄页抓取**：MCP（`mcp-hub`）、Skills（`skills-hub`）与联网搜索（`tools-web-search`）均以独立插件运行；网关通过 `crates/zenpie-gateway/src/gateway/tools_reflect.rs` 动态反射活跃 `Slot::Tools` 插件工具，并在推理层提供原生搜索透传/互转与插件模拟回退。宿主侧 `mcp_servers.rs`、`mcp_registry.rs` 与 `skills_library.rs` 仅保留受控管理原语、凭据加密存储、安全复核与防膨胀 POSIX 相对路径锁入。
3. **声明契约 `zenpie-decl 1.1`**：`crates/zenpie-decl/src/schema.rs` 以加法形式提供 `1.1` 类型化 `ConfigSchema`、`ActionSpec` 与 `StatusView`，兼容 `1.0` JSON。
4. **Windows `~/.zenpie/bin/` 自安装**：`crates/zenpie-desktop/src/win_install.rs` 在发布版首次启动时原子安装到 `~/.zenpie/bin/` 并嵌入 PE 图标。快捷方式经纯 Rust Win32 COM 创建，登录自启带 `--minimized`，支持 `ZENPIE_NO_INSTALL=1` 便携豁免。

## 否决的方案

- **继续在宿主维护内置 MCP/Skills 运行时与黄页抓取器**：与 `ZenAppDev/zenpie-plugins` 形成双份实现，每次增减搜索源或目录源都要重发主二进制。
- **为联网搜索新增独占槽位 `Slot::WebSearch`**：需要升格 ABI 并复制一套权限与界面入口；复用 `Slot::Tools` 动态反射与推理模拟回退更克制。
- **彻底移除独占插件槽位或沿用旧 `%LOCALAPPDATA%\ZenPie\bin\` 路径**：前者阻断社区整块替换路径，后者使程序与数据目录分裂。

## 重查条件

当本机 `stdio` MCP 子进程池需要新宿主 RPC 原语、`protocol_codec.rs` 随默认插件退役，或 Windows 发布切换至正式签名 MSI/MSIX 时，重新评估本决策。
