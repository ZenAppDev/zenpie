---
supersedes: [ADR-0018]
aliases: [ADR-0014, ADR-0018]
sources: [PRODUCT.md, crates/zenpie-core/src/router.rs, crates/zenpie-core/src/config.rs, crates/zenpie-gateway/src/gateway/protocol_codec.rs, crates/zenpie-gateway/src/gateway/mcp_registry.rs, crates/zenpie-gateway/src/gateway/inference.rs, crates/zenpie-host/src/wasm/services.rs, crates/zenpie-host/src/manifest.rs, crates/zenpie-agent/src/host.rs, crates/zenpie-agent/src/skills_library.rs, crates/zenpie-agent/src/skills_discovery.rs, crates/zenpie-decl/src/schema.rs, crates/zenpie-desktop/src/win_install.rs, docs/architecture/01-architecture.md, docs/architecture/07-websearch.md, docs/architecture/09-mcp-hub.md, docs/architecture/10-skills-hub.md, docs/architecture/11-persistence-and-caching.md]
recheck-when: "local stdio MCP subprocess pool requires new host RPC primitives, protocol_codec.rs is retired once core/protocol-bridge ships by default, or Windows adopts MSI/MSIX signing"
created: 2026-12-10
---

# Remove built-in hubs and yellow-pages fetchers with hybrid WebSearch

## 背景

ADR-0018 将 `core/mcp-hub` 与 `core/skills-hub` 恢复为 `ZenAppDev/zenpie-plugins` 中的独立独占插件，但主仓宿主仍保留了两类不应长期停留在内核的业务逻辑：

1. 宿主内仍留存内置 MCP/WebSearch 运行时（`mcp_hub.rs`）、内置 Skills Hub 回退与宿主侧 `CatalogCache`（`catalog_cache.rs`）。同时 Official MCP Registry、`skills.sh` 和 GitHub 目录树抓取代码仍留在宿主中，导致主仓与官方插件仓双份维护。
2. 客户端（如 Claude Code `web_search_20250305`、OpenAI Responses `web_search` 与 Gemini `googleSearch`）发起联网搜索时，部分上游模型原生支持联网搜索，另一部分需由网关借插件模拟。既有 `protocol_codec.rs` 与 `inference.rs` 既未透传或互转原生搜索工具，也未提供受控模拟回退。

同时，ADR-0018 承继并落地的五项底座约束依然成立：只读 `$ZENPIE_SKILLS/**` 虚拟根、`zenpie-decl 1.1`、Windows `~/.zenpie/bin/` 免 UAC 自安装，以及内置 `router.rs` 与 `protocol_codec.rs` 兜底转换。

## 结论

彻底删除宿主内置 MCP/Skills 运行时、黄页抓取器和共用磁盘 `CatalogCache`，将全部中枢逻辑与多源黄页下沉至独立插件。同时不新增第 9 槽位，建立“原生透传/互转 + 插件模拟回退”的混合 WebSearch 架构：

1. **彻底移除宿主内置 MCP/Skills 回退与 `CatalogCache`**：删除网关内置 `mcp_hub.rs`、宿主 `catalog_cache.rs`、硬编码精选 MCP 清单、`skills.sh`/GitHub 发现逻辑与桌面端“预装核心功能”内置开关；`GatewayConfig::load`（`crates/zenpie-core/src/config.rs`）仅保留一次性单向只读迁移垫片，将旧 `mcp`/`search` 配置迁入 `plugin_settings["mcp-hub"]["default"]` 且不再写回旧段。未激活对应独占插件时，`/mcp` 与 `LocalHost::call_skills` 返回明确拒绝错误，桌面端展示一键前往插件中心安装的空态引导。
2. **多源黄页 100% 下沉至独立插件（零 ABI 破坏）**：
   - `core/mcp-hub`（v1.2.0）接管 Curated（`catalogs/mcp-curated.json`）、Official MCP Registry、Glama 与 Smithery 全部 4 个黄页源的检索与预览，通过 `ui-decl::invoke-action`（`registry-capabilities`/`registry-sources`/`registry-search`/`registry-preview`）对外提供；`crates/zenpie-gateway/src/gateway/mcp_registry.rs` 仅保留宿主 `HttpPolicy` / 安全头二次复核与基于 `sha256` 的防 TOCTOU `confirm` 提交原语。
   - `core/skills-hub`（v1.2.0）接管 `skills.sh` 搜索与 GitHub 仓库/提交发现（`skills-capabilities`/`skills-search`/`skills-discover`），且刻意不申请 `raw.githubusercontent.com` 权限；`crates/zenpie-agent/src/host.rs` 为 `LocalHost` 接线可热替换的 `ReqwestTransport` 并注入 `now_unix_secs`，由 `crates/zenpie-agent/src/skills_discovery.rs` 直接按固定 40 位 commit SHA 拉取有界原始文件并执行静态安全审阅与落盘锁提交。
   - 两插件均使用自身隔离存储（`data/plugins/<id>/data/`）配合宿主注入的 `now_unix_secs` 维护有界 SWR / ETag / 冷却缓存（不在 `wasm32` 上调用系统时钟）。
3. **混合 WebSearch 架构（复用 `Slot::Mcp`，不新增第 9 槽位）**：`web_search` 与 `fetch` 继续由 `core/mcp-hub` 承载，不拆出独立的 `websearch` 槽位。上游 `provider.*` 插件声明结构化 `web_search` 能力元数据（如 ZenMux 读取 `adapters[].builtin_tools`，各供应商声明 `with_function_tools` 与协议 quirk）；`core/protocol-bridge` 承担跨协议 `CanonicalWebSearch` 互转与 `srvtoolu_zp_` 历史回放清洗；`crates/zenpie-gateway/src/gateway/inference.rs` 仅实现薄的有界模拟循环（按全局与单供应商 `WebSearchMode`：`auto` / `native_only` / `emulate` / `off` 决策，需模拟时经 `Slot::Mcp::call-tool` 调用 `web_search` 并合成原生搜索事件与引用）。
4. **承继 ADR-0018 仍有效的底座决策**：保持只读 `$ZENPIE_SKILLS/**` 虚拟根（`crates/zenpie-host/src/wasm/services.rs`、`crates/zenpie-host/src/manifest.rs`）和仅传轻量元数据的 `LocalSettings`（`crates/zenpie-agent/src/skills_library.rs`）。内置路由（`crates/zenpie-core/src/router.rs`）、四协议兜底转换（`crates/zenpie-gateway/src/gateway/protocol_codec.rs`）、`zenpie-decl 1.1`（`crates/zenpie-decl/src/schema.rs`）与 Windows `~/.zenpie/bin/` 免 UAC 自安装（`crates/zenpie-desktop/src/win_install.rs`）也保持不变。

## 否决的方案

- **继续在宿主保留内置 MCP/Skills 兜底与黄页解析器**：主仓与 `ZenAppDev/zenpie-plugins` 会长期维护两套重复实现。每次新增黄页源（如 Glama、Smithery）或调整搜索策略都要重新发布主二进制。
- **为 WebSearch 新增第 9 个微内核槽位 `Slot::WebSearch`**：需要升格 ABI 并在宿主与桌面端复制 `KeyPool`、`HostGrants`、Agent 白名单与侧栏入口，违背 `PRODUCT.md` 的克制扩展原则；复用 `Slot::Mcp` 可同时服务 `/mcp` 与推理模拟循环。
- **允许 `core/skills-hub` 直接拉取 `raw.githubusercontent.com` 并把正文交给宿主落盘**：插件与宿主审阅之间会出现潜在篡改窗口；由插件发现元数据、宿主直连固定 commit SHA 下载并审阅同一份字节可守住供应链边界。

## 重查条件

当本机 `stdio` MCP 子进程池落地需要新的宿主 RPC 原语、`core/protocol-bridge` 默认随发行包预置从而可以退役 `protocol_codec.rs`，或 Windows 发布切换至正式签名的 MSI/MSIX 安装包时，重新评估本决策。
