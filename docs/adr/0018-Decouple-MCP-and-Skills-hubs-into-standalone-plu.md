---
supersedes: [ADR-0014]
aliases: [ADR-0014]
sources: [PRODUCT.md, crates/zenpie-core/src/router.rs, crates/zenpie-core/src/config.rs, crates/zenpied/src/gateway/protocol_codec.rs, crates/zenpied/src/gateway/mcp_registry.rs, crates/zenpie-host/src/wasm/services.rs, crates/zenpie-host/src/manifest.rs, crates/zenpie-agent/src/skills_library.rs, crates/zenpie-decl/src/schema.rs, crates/desktop/src/win_install.rs, docs/architecture/01-architecture.md, docs/architecture/09-mcp-hub.md, docs/architecture/10-skills-hub.md]
recheck-when: "local stdio MCP subprocess pool requires new host RPC primitives, or Windows adopts MSI/MSIX signing"
created: 2026-12-10
---

# Decouple MCP and Skills hubs into standalone plugins

## 背景

ADR-0014 将 `mcp-hub` 与 `skills-hub` 并入核心二进制并从 `ZenAppDev/zenpie-plugins` 撤出，但实践中暴露出三个问题：

1. 联网搜索源（AnySearch、Tavily、Exa、Brave、SearXNG）、MCP 远程协议与精选黄页变化很快。把它们绑在 `zenpied` 中无法随 `registry.json` 独立热更新。
2. 历史外部 `skills-hub` Wasm 插件通过 `host::settings()` 一次性水合全部技能正文，会触碰 Core Wasm ABI 的 16 MiB 单消息上限（`crates/zenpie-abi/src/core.rs`）。
3. 撤出 `core/mcp-hub` 与 `core/skills-hub` 导致指向插件仓的 E2E 用例失效，且桌面端与配置层保留了多处对固定 `"mcp-hub"` / `"skills-hub"` ID 的硬编码。

同时，ADR-0014 定下的四项底座决策依然成立。这包括内置路由与四协议兜底转换、Skills 相对路径与远端/本地隔离、`zenpie-decl 1.1` 契约以及 Windows `~/.zenpie/bin/` 免 UAC 自安装。

## 结论

保留薄宿主安全原语与 ADR-0014 的既有核心底座，将 `core/mcp-hub` 与 `core/skills-hub` 恢复为 `ZenAppDev/zenpie-plugins` 中的独立独占插件，并将精选 MCP 黄页外置至 GitHub 静态目录：

1. **独立 `core/mcp-hub` 与 `core/skills-hub` 插件 + 薄宿主安全原语**：`zenpie-plugins` 重新维护 `core/mcp-hub`（v1.1.0）与 `core/skills-hub`（v1.1.0）。`core/mcp-hub` 负责远程 Streamable HTTP MCP、`web_search`/`fetch` 与联邦对等工具编排；`core/skills-hub` 负责 L1/L2/L3 技能索引与渐进披露。宿主仅保留不可下放给 Wasm 的 OS 与安全原语：`zenpied` 保留 `/mcp` 端点、按 Agent 隔离、加密 `HostKeyPools`、`HostGrants` 与 `CatalogCache`；`zenpie-agent` 保留 `SyncExecutor`、`<data>/skills/` 受管库与 `skills-lock.json` 校验。
2. **只读 `$ZENPIE_SKILLS/**` 虚拟根（零 ABI 破坏）**：`FsLocalProbe`（`crates/zenpie-host/src/wasm/services.rs`）新增只读 `$ZENPIE_SKILLS/` 虚拟根并在 `resolve_for_write` 中硬禁止写入；`Manifest::validate`（`crates/zenpie-host/src/manifest.rs`）仅允许 `Slot::Skills` 声明该前缀。`LocalSettings::settings()`（`crates/zenpie-agent/src/skills_library.rs`）改为仅传轻量元数据（`include_files = false`），`core/skills-hub` 经 `host-local-probe::read_text_file` / `list_dir` 按需懒读正文，消除 16 MiB 限制且不改 WIT/ABI。
3. **无损配置迁移与按槽位解析**：`GatewayConfig::load`（`crates/zenpie-core/src/config.rs`）在加载时自动将已有 `mcp`/`search` 配置反向镜像至 `plugin_settings["mcp-hub"]["default"]`，避免切换至独立插件时丢失服务器或搜索源。桌面端 `crates/desktop/src/{hub.rs, matrix.rs, ui/matrix.rs, pages.rs}` 按槽位（`mcp`/`skills`）动态解析活跃插件，并在未安装且未启用时提供一键前往插件中心安装的入口。
4. **外置精选 MCP 黄页与改名替代元数据**：精选官方 Streamable HTTP MCP 目录维护在 `ZenAppDev/zenpie-plugins` 的 `catalogs/mcp-curated.json`。`crates/zenpied/src/gateway/mcp_registry.rs` 经 `CatalogCache` 同步并校验 HTTPS、主机与安全头，离线时回退至编译期内置清单。`Manifest` 与 `xtask` 新增可选 `replaces = [...]` 字段并写入 `registry.json`，供 `protocol-bridge` 替代 `protocol-hub` 等场景提示迁移。
5. **承继 ADR-0014 仍有效的底座决策**：内置路由（`crates/zenpie-core/src/router.rs`）、四协议兜底转换（`crates/zenpied/src/gateway/protocol_codec.rs`）、`zenpie-decl 1.1`（`crates/zenpie-decl/src/schema.rs`）与 Windows `~/.zenpie/bin/` 自安装（`crates/desktop/src/win_install.rs`）保持不变。

## 否决的方案

- **继续把 MCP / WebSearch 与精选黄页锁死在主二进制内**：每次调整搜索源、MCP 适配或精选目录都要发一版宿主二进制，并迫使官方插件仓与主仓双份维护。
- **直接为 Wasm 开放任意磁盘写或子进程执行（WASI / exec）**：破坏 Core 的 Plan-Only 安全边界与零僵尸进程约束；未来本机 `stdio` MCP 子进程仍须由宿主受控托管。
- **通过升级 ABI 2.0 新增专用 Skills 读取接口**：复用已有 `host-local-probe` 与只读 `$ZENPIE_SKILLS/**` 即可零破坏解决 16 MiB 问题，无需拆裂 ABI 代。

## 重查条件

当本机 `stdio` MCP 子进程池落地需要新的宿主 RPC 原语，或 Windows 发布切换至正式签名的 MSI/MSIX 安装包时，重新评估本决策。
