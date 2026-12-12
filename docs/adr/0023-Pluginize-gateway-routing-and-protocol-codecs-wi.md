---
supersedes: [ADR-0019]
aliases: [ADR-0019, ADR-0014, ADR-0018]
sources: [PRODUCT.md, crates/zenpie-core/src/router.rs, crates/zenpie-core/src/config.rs, crates/zenpie-gateway/src/gateway/protocol.rs, crates/zenpie-gateway/src/gateway/protocol/table.rs, crates/zenpie-gateway/src/gateway/inference.rs, crates/zenpie-gateway/src/gateway/inference/reasoning.rs, crates/zenpie-gateway/src/gateway/inference/web_search.rs, crates/zenpie-gateway/src/gateway/discovery/stage.rs, crates/zenpie-gateway/src/gateway/mcp_registry.rs, crates/zenpie-host/src/wasm/services.rs, crates/zenpie-host/src/manifest.rs, crates/zenpie-agent/src/host.rs, crates/zenpie-agent/src/skills_library.rs, crates/zenpie-agent/src/skills_discovery.rs, crates/zenpie-decl/src/schema.rs, crates/zenpie-desktop/src/win_install.rs, docs/architecture/01-architecture.md, docs/architecture/03-plugin-abi.md, docs/architecture/07-websearch.md, docs/architecture/09-mcp-hub.md, docs/architecture/10-skills-hub.md, docs/architecture/11-persistence-and-caching.md, docs/architecture/14-protocol-translation.md]
recheck-when: "local stdio MCP subprocess pool requires new host RPC primitives, ABI 2.0 splits protocol control ops into dedicated WIT exports, or Windows adopts MSI/MSIX signing"
created: 2026-12-12
---

# Pluginize gateway routing and protocol codecs with dynamic table

本决策取代原 ADR-0019，并承继原 ADR-0014、ADR-0018、ADR-0019 仍有效的薄宿主约束。

## 背景

ADR-0019 移除了宿主内置 MCP/Skills 运行时与黄页抓取器，但内核仍留存两类业务逻辑：

1. 宿主保留了内置路由引擎（原 `router/engine.rs`）与四协议编解码器（原 `protocol_codec.rs`）。这导致主仓与 `core/router-core`、`core/protocol-bridge` 长期双份维护。
2. 网关硬编码了 `InferenceProtocol` 枚举、四协议思考强度改写和联网搜索协议拼装。每次新增透传端点或适配协议变化，都必须修改并重新发布主二进制。
3. 卸载核心插件后宿主静默退回内置实现，用户难以分辨插件是否生效。卸载时还会残留孤立的 `plugin_settings` 镜像配置。

## 结论

彻底退役宿主内置路由引擎与协议编解码器。全部 4 类核心独占槽位（`router`、`protocol`、`mcp`、`skills`）统一收口为薄宿主原语加独立插件：

1. **退役内置引擎与编解码器**：删除内置 `RouterEngine`、内置 `protocol_codec` 与硬编码 `InferenceProtocol` 枚举。四类核心独占槽位均不再保留隐藏业务兜底。
2. **动态协议路由表与零拷贝透传**：[`crates/zenpie-gateway/src/gateway/protocol/table.rs`](../../crates/zenpie-gateway/src/gateway/protocol/table.rs) 用开放字符串协议 ID（`protocol_id: String`）取代固定枚举。宿主合并基线零拷贝端点（4 套对话协议及 `embeddings`、`rerank`、`systemone`、`images`、`videos`）与插件声明端点。入站与目标协议一致时直接经 `BodyHandle` 零拷贝透传；异协议转换严格委派给 `Slot::Protocol`（`core/protocol-bridge`）。
3. **协议级控制面全面下沉插件**：入站探测、思考强度改写与拒绝识别、联网搜索模拟轮次解析与事件合成均委派给 `Slot::Protocol`。具体通过控制操作完成：`inspect-inbound`、`prepare-same-protocol`、`parse-effort-refusal`、`ws-parse-emit-round`、`ws-emit-searches`、`ws-append-round`、`ws-finish`。宿主侧不再保留协议格式拼装或模型名硬编码特判。
4. **直连可用与缺失插件明确引导**：未安装 `router-core` 时，直连 `{provider}/{model}` 与 `{peer}/{model}` 仍可用；涉及路线选路时返回 `503 router_plugin_required` 中文引导。未安装 `protocol-bridge` 时，同协议透传照常可用；触发跨协议转换时返回 `503 protocol_plugin_required` 中文引导。核心独占槽位（`router`、`protocol`、`mcp`）在槽位为空时首次安装自动启用。卸载插件时同步清理 `cfg.plugin_settings[id]`，不再写入孤立镜像配置。
5. **承继原 ADR-0019 底座约束**：保持零内置 MCP/Skills 中枢与黄页抓取器，以及混合 WebSearch（复用 `Slot::Tools` 反射与 `Slot::Mcp`）。同时延续只读 `$ZENPIE_SKILLS/**` 虚拟根、固定 40 位 commit SHA 审阅、`zenpie-decl 1.1` 与 Windows `~/.zenpie/bin/` 免 UAC 自安装。

## 否决的方案

- **继续保留内置路由与四协议兜底**：主仓与插件仓持续漂移，卸载后静默退回旧实现也难以排障。
- **继续向固定 Rust 枚举追加媒体与厂商端点**：每次扩展新接口都要升级主二进制，违背薄微内核边界。
- **为协议控制操作立即升格 ABI 2.0**：现有 ABI `1.1` 控制路径可平滑承载可选控制操作，无需破坏插件兼容性。

## 重查条件

当本机 `stdio` MCP 子进程池需要新增宿主 RPC 原语、ABI 2.0 需要拆分协议控制导出，或 Windows 切换至正式签名 MSI/MSIX 安装包时，重新评估。

## 附录

验证命令：

```bash
cargo clippy -p zenpie-api -p zenpie-core -p zenpie-host -p zenpie-gateway --all-targets -- -D warnings
cargo test -p zenpie-api -p zenpie-core -p zenpie-host -p zenpie-gateway -p zenpie-deps-guard
npm run context:check
```
