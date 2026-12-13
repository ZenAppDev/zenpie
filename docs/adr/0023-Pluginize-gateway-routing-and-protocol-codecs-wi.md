---
supersedes: [ADR-0019]
aliases: [ADR-0019, ADR-0014, ADR-0018]
sources: [PRODUCT.md, crates/zenpie-core/src/router.rs, crates/zenpie-core/src/config.rs, crates/zenpie-gateway/src/gateway/protocol.rs, crates/zenpie-gateway/src/gateway/protocol/table.rs, crates/zenpie-gateway/src/gateway/inference.rs, crates/zenpie-gateway/src/gateway/inference/reasoning.rs, crates/zenpie-gateway/src/gateway/inference/web_search.rs, crates/zenpie-gateway/src/gateway/discovery/stage.rs, crates/zenpie-gateway/src/gateway/mcp_registry.rs, crates/zenpie-host/src/wasm/services.rs, crates/zenpie-host/src/manifest.rs, crates/zenpie-agent/src/host.rs, crates/zenpie-agent/src/skills_library.rs, crates/zenpie-agent/src/skills_discovery.rs, crates/zenpie-decl/src/schema.rs, crates/zenpie-desktop/src/win_install.rs, docs/architecture/01-architecture.md, docs/architecture/03-plugin-abi.md, docs/architecture/07-mcp-hub.md, docs/architecture/08-skills-hub.md, docs/architecture/09-persistence-and-caching.md, docs/architecture/12-protocol-translation.md]
recheck-when: "local stdio MCP subprocess pool requires new host RPC primitives, ABI 2.0 splits protocol control ops into dedicated WIT exports, or Windows adopts MSI/MSIX signing"
created: 2026-12-12
---

# Pluginize gateway routing and protocol codecs with dynamic table

本决策取代原 ADR-0019。原 ADR-0014、ADR-0018、ADR-0019 里仍然有效的约束继续遵守：宿主只提供基础能力（鉴权、存储、网络），业务逻辑都在插件里。

## 背景

ADR-0019 移除了宿主内置的 MCP / Skills 运行时和发现页抓取器，但内核里还留着三类业务逻辑：

1. 宿主保留了内置路由引擎（原 `router/engine.rs`）和四协议编解码器（原 `protocol_codec.rs`）。主仓和 `core/router-core`、`core/protocol-bridge` 长期各维护一份。
2. 网关把 `InferenceProtocol` 枚举、四个协议的思考强度改写和联网搜索的协议拼装写死在代码里。每加一个转发端点或协议适配有变化，都要改主二进制并重新发版。
3. 卸载核心插件后，宿主悄悄退回内置实现，用户分不清插件有没有生效。卸载还会留下孤立的 `plugin_settings` 镜像配置。

## 结论

内置的路由引擎和协议编解码器全部退役。4 类核心独占槽位（`router`、`protocol`、`mcp`、`skills`）都改成「宿主只提供基础能力 + 独立插件」：

1. **删掉内置引擎和编解码器**：删除内置 `RouterEngine`、内置 `protocol_codec` 和硬编码的 `InferenceProtocol` 枚举。四类核心独占槽位都不再保留隐藏的内置实现。静态路线表的查询仍留在 [`crates/zenpie-core/src/router.rs`](../../crates/zenpie-core/src/router.rs)。
2. **协议路由表改成动态的，同协议直接转发**：[`crates/zenpie-gateway/src/gateway/protocol/table.rs`](../../crates/zenpie-gateway/src/gateway/protocol/table.rs) 用开放的字符串协议 ID（`protocol_id: String`）取代固定枚举。宿主把基线端点（4 套对话协议以及 `embeddings`、`rerank`、`systemone`、`images`、`videos`）和插件声明的端点合在一起。入站协议和目标协议相同时，宿主不改动内容，直接把 `BodyHandle` 转给上游；协议不同时，转换严格交给 `Slot::Protocol`（`core/protocol-bridge`）。
3. **协议相关的判断全部交给插件**：入站探测、思考强度改写和拒绝识别、联网搜索的模拟轮次解析与事件合成，都通过控制操作交给 `Slot::Protocol`：`inspect-inbound`、`prepare-same-protocol`、`parse-effort-refusal`、`ws-parse-emit-round`、`ws-emit-searches`、`ws-append-round`、`ws-finish`。宿主不再拼装协议格式，也不再对模型名做硬编码特判。
4. **没装插件时直连仍可用，缺插件时给出明确提示**：没装 `router-core` 时，直连 `{provider}/{model}` 和 `{peer}/{model}` 照常可用；需要选路时返回 `503 router_plugin_required` 和中文提示。没装 `protocol-bridge` 时，同协议转发照常可用；需要跨协议转换时返回 `503 protocol_plugin_required` 和中文提示。核心独占槽位（`router`、`protocol`、`mcp`）在槽位为空时，首次安装会自动启用。卸载插件时同步删掉 `cfg.plugin_settings[id]`，不再留下孤立配置。
5. **继续遵守原 ADR-0019 的约束**：不内置 MCP / Skills 中枢，也不内置发现页抓取器；混合 WebSearch 由 `Slot::Tools` 和 `Slot::Mcp` 提供；只读的 `$ZENPIE_SKILLS/**` 虚拟根、固定 40 位 commit SHA 审阅、协议版本 `1.0` 兼 schema 版本 `1.1`（见 [`crates/zenpie-host/src/lib.rs`](../../crates/zenpie-host/src/lib.rs) 的 `SUPPORTED_DECL_VERSIONS` 和 [`crates/zenpie-decl/src/lib.rs`](../../crates/zenpie-decl/src/lib.rs) 的 `DECL_SCHEMA_VERSION`）、Windows `~/.zenpie/bin/` 免 UAC 自安装，这些仍然有效。

## 否决的方案

- **继续保留内置路由和四协议的回退实现**：主仓和插件仓会持续漂移，卸载后静默退回旧实现也很难排障。
- **继续往固定的 Rust 枚举里追加媒体和厂商端点**：每扩一个新接口都要升级主二进制，核心也就不再只提供基础能力。
- **为协议控制操作立刻升格到 ABI 2.0**：现有 ABI `1.1` 的控制路径能直接带可选控制操作，不需要破坏插件兼容性。

## 重查条件

当本机 `stdio` MCP 子进程池需要新增宿主 RPC 原语、ABI 2.0 需要拆分协议控制导出，或 Windows 换成正式签名的 MSI/MSIX 安装包时，重新评估。

## 附录

验证命令：

```bash
cargo clippy -p zenpie-api -p zenpie-core -p zenpie-host -p zenpie-gateway --all-targets -- -D warnings
cargo test -p zenpie-api -p zenpie-core -p zenpie-host -p zenpie-gateway -p zenpie-deps-guard
npm run context:check
```
