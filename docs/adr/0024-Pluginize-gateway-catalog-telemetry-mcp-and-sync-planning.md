---
sources: [tests/deps/src/plugin_boundary.rs, tests/deps/tests/workspace.rs, crates/zenpie-gateway/src/gateway/provider_models.rs, crates/zenpie-gateway/src/gateway/provider_models/catalog_plugin.rs, crates/zenpie-gateway/src/gateway/protocol/telemetry_spec.rs, crates/zenpie-gateway/src/gateway/inference/telemetry.rs, crates/zenpie-gateway/src/gateway/routing.rs, crates/zenpie-gateway/src/gateway/inference/mcp.rs, crates/zenpie-gateway/src/gateway/mcp_servers.rs, crates/zenpie-gateway/src/gateway/remote_agent.rs, crates/zenpie-gateway/src/gateway/sync/plugin_transport.rs, crates/zenpie-gateway/src/gateway/sync/local.rs, crates/zenpie-gateway/src/gateway/admin/providers.rs, crates/zenpie-gateway/src/gateway/state.rs, crates/zenpie-agent/src/skills_external.rs, crates/zenpie-agent/src/host.rs, crates/zenpie-host/src/slot.rs, crates/zenpie-x/src/sync/plan.rs, docs/architecture/01-architecture.md, docs/architecture/09-mcp-hub.md, docs/architecture/10-skills-hub.md, docs/architecture/11-persistence-and-caching.md, docs/architecture/12-middleware-and-observer.md, docs/architecture/13-cross-device-sync.md, docs/architecture/14-protocol-translation.md]
recheck-when: "ABI 2.0 moves catalog, telemetry, or sync merge into dedicated WIT exports, or models.dev / upstream provider schemas require host-side native parsing"
created: 2026-12-13
---

# Pluginize gateway catalog, telemetry, mcp, and sync planning

本决策承接并扩展 [ADR-0023](0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)，把网关与桌面端残留的业务规则、厂商目录与硬编码官方插件 ID 一并迁出主仓，并用架构门禁守住边界。

## 背景

ADR-0023 退役了宿主内置路由引擎与协议编解码器，但主仓仍留存五类与具体插件或上游厂商耦合的逻辑：

1. `zenpie-gateway` 内置 `models.dev` 流式拉取、厂商别名映射和离线推理家族矩阵，同时硬编码了 `router-core`、`protocol-bridge`、`mcp-hub`、`skills-hub`、`provider-std` 等官方插件 ID。
2. `telemetry.rs` 与 `routing.rs` 硬编码四协议 SSE/JSON 用量字段提取和消息特征扫描，新增或修改协议必须重编主二进制。
3. `/mcp` 渐进式披露检索、MCP 服务去重规整、精选目录规则、`provider-std` 预设列表、同步目标规约与三方冲突合并规则散落在网关、本地加载器和桌面端。
4. 现有架构守门只拦截浏览器扩展、主机协议泄漏和 Agent 工具名硬编码，未拦截核心非 UI crate 中残余的官方插件 ID。

## 结论

在保持 WIT ABI `1.1` 冻结不变的前提下，通过现有 `Slot::Tools`、`Slot::Protocol`、`Slot::Mcp`、`Slot::Skills`、`Slot::Provider`、`Slot::Agent` 及 `ui-decl#invoke-action` 把上述业务逻辑下沉到插件仓，并用静态边界测试守门：

1. **模型目录与家族矩阵迁至 `tools-model-catalog`**：从网关删除内置 `models.dev` 解析器，改为通过 [`crates/zenpie-gateway/src/gateway/provider_models/catalog_plugin.rs`](../../crates/zenpie-gateway/src/gateway/provider_models/catalog_plugin.rs) 动态发现声明 `capability == "model-catalog"` 的活跃 `Slot::Tools` 插件（`model-catalog-info`、`model-catalog-refresh`、`model-catalog-enrich`）。未装插件时零网络请求，直接保留供应商原生上报字段。
2. **声明式协议遥测与入站预检下沉 `Slot::Protocol`**：`Slot::Protocol::capabilities()` 下发 `telemetry_specs`，由 [`crates/zenpie-gateway/src/gateway/inference/telemetry.rs`](../../crates/zenpie-gateway/src/gateway/inference/telemetry.rs) 在宿主侧按规则解释执行（数据面热路径零 Wasm 调用），缺插件时退回通用 `usage` 提取；[`crates/zenpie-gateway/src/gateway/routing.rs`](../../crates/zenpie-gateway/src/gateway/routing.rs) 消费 `inspect-inbound` 返回的 `routing_features`，只在插件缺失时做最小头/字段兜底。
3. **MCP / Skills / 同步规划 / 供应商预设与 Agent 探测全面去硬编码**：
   - `Slot::Mcp` 承载渐进披露（`mcp-progressive-meta` / `find` / `resolve`）、工具组迁移规整（`mcp-tool-groups-normalize`）、服务查重与标准化配置生成（`mcp-server-*`）以及精选目录元数据（`mcp-curated-meta`）；密钥加密、路径与域名白名单校验仍由宿主完成，明文凭据不跨 Wasm 边界。
   - `Slot::Skills` 提供 `skills-curated-meta` 与主题清单；`zenpie-agent` 与网关动态解析活跃或已配置 `Slot::Skills` 插件 ID，不再默认 `"skills-hub"`。
   - `remote-sync` 插件（`tools-git-sync`）承接目标规范化（`sync-normalize-target`）与三方合并规划（`sync-plan-merge`，仅接收文件路径哈希与时间戳）；`SyncLock`、`SyncKey`、`SecretsEnvelope`、配置快照导出及硬排除规则保留在内核。
   - `Slot::Provider` 统一输出归一化 `QuotaReply` 与能力字段（`supports_custom_instances`、`list_presets`）；插件动作支持返回通用 `"decl": DeclNode` 视图；`Slot::Agent#detect()` 直接返回 `private_mcp_servers`。
4. **增设 Rule A4 静态边界守门**：[`tests/deps/src/plugin_boundary.rs`](../../tests/deps/src/plugin_boundary.rs) 新增 `check_official_id_hardcoding`（规则 `plugin-boundary-official-id-hardcoding`），在非 UI 核心 crate 生产代码（含外置 `#[cfg(test)] mod tests;` 声明之后的代码）中封禁官方插件 ID 与 `"models.dev"` 字面量（仅在 `crates/zenpie-abi/src/core.rs` 豁免冻结的 WIT 接口名 `"mcp-hub"` / `"skills-hub"`；[`crates/zenpie-host/src/slot.rs`](../../crates/zenpie-host/src/slot.rs) 提供 `Slot::wit_interface()`）。

## 否决的方案

- **通过新增 WIT ABI `2.0` 导出函数承载目录、遥测与合并规划**：会破坏 `1.x` 插件二进制兼容，而现有 `ui-decl#invoke-action`、`capabilities()` 与 `inspect-inbound` 已能完整承载且保持热路径零额外 Wasm 调用。
- **把同步快照加密或 KeyPool 密钥写盘也交给同步插件**：违背凭据不越出核心安全原语边界的原则，一旦插件异常或被替换会扩大密钥暴露面。
- **仅靠人工代码审阅防回潮而不加 Rule A4 自动化守门**：历史改造中官方插件 ID 会作为临时兜底反复回流进核心 crate。

## 重查条件

当后续引入 ABI `2.0` 并将目录、遥测或合并规划拆为独立 WIT 导出，或 `models.dev` 与上游接口变更迫使宿主必须执行原生二进制解析时，重新评估本决策。

## 附录

验证命令：

```bash
cargo test -p zenpie-deps-guard
cargo test -p zenpie-gateway
node scripts/context-lint.mjs --all
```
