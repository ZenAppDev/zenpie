---
sources: [tests/deps/src/plugin_boundary.rs, tests/deps/tests/workspace.rs, crates/zenpie-gateway/src/gateway/provider_models.rs, crates/zenpie-gateway/src/gateway/provider_models/catalog_plugin.rs, crates/zenpie-gateway/src/gateway/protocol/telemetry_spec.rs, crates/zenpie-gateway/src/gateway/inference/telemetry.rs, crates/zenpie-gateway/src/gateway/routing.rs, crates/zenpie-gateway/src/gateway/inference/mcp.rs, crates/zenpie-gateway/src/gateway/mcp_servers.rs, crates/zenpie-gateway/src/gateway/remote_agent.rs, crates/zenpie-gateway/src/gateway/sync/plugin_transport.rs, crates/zenpie-gateway/src/gateway/sync/local.rs, crates/zenpie-gateway/src/gateway/admin/providers.rs, crates/zenpie-gateway/src/gateway/state.rs, crates/zenpie-agent/src/skills_external.rs, crates/zenpie-agent/src/host.rs, crates/zenpie-host/src/slot.rs, crates/zenpie-x/src/sync/plan.rs, docs/architecture/01-architecture.md, docs/architecture/09-mcp-hub.md, docs/architecture/10-skills-hub.md, docs/architecture/11-persistence-and-caching.md, docs/architecture/12-middleware-and-observer.md, docs/architecture/13-cross-device-sync.md, docs/architecture/14-protocol-translation.md]
recheck-when: "ABI 2.0 moves catalog, telemetry, or sync merge into dedicated WIT exports, or models.dev / upstream provider schemas require host-side native parsing"
created: 2026-12-13
---

# Pluginize gateway catalog, telemetry, mcp, and sync planning

本决策承接 [ADR-0023](0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)，把网关与桌面端残留的业务规则、厂商目录和官方插件 ID 硬编码迁出主仓，并用静态边界守门防回潮。

## 背景

ADR-0023 退役了宿主内置路由与协议编解码器，但主仓仍留存四类耦合：

1. `zenpie-gateway` 内置 `models.dev` 解析与离线推理家族矩阵，并硬编码多个官方插件 ID。
2. `telemetry.rs` 与 `routing.rs` 硬编码四协议用量字段提取和入站消息特征扫描。
3. MCP 渐进披露、服务去重、精选目录、同步三方合并、`provider-std` 预设与脱敏对比面板散落在网关和桌面端。
4. 现有架构守门尚未拦截非 UI 核心 crate 里的官方插件 ID 与 `models.dev` 字面量。

## 结论

保持 WIT ABI `1.1` 冻结不变，通过现有槽位与 `ui-decl#invoke-action` 将上述逻辑迁入插件仓，并用 Rule A4 守门：

1. **模型目录插件化**：删除网关内置 `models.dev` 解析器，改为动态发现声明 `capability == "model-catalog"` 的 `Slot::Tools` 插件（未安装时零请求、保留供应商原生字段）。
2. **声明式遥测与入站预检**：`Slot::Protocol::capabilities()` 下发 `telemetry_specs`，宿主原生解释执行以保热路径零 Wasm 调用；`routing.rs` 复用 `inspect-inbound` 返回的 `routing_features`。
3. **MCP / Skills / 同步 / 供应商与 Agent 解耦**：渐进披露、服务去重、精选目录、同步三方合并规划、归一化配额与预设全部下沉对应插件；密钥加密、白名单校验、`SyncLock` 与 `SecretsEnvelope` 仍留在核心。
4. **增设 Rule A4 边界守门**：[`tests/deps/src/plugin_boundary.rs`](../../tests/deps/src/plugin_boundary.rs) 新增 `check_official_id_hardcoding`，在非 UI 核心生产代码中封禁官方插件 ID 与 `"models.dev"`。仅 `crates/zenpie-abi/src/core.rs` 豁免冻结 WIT 接口名，[`crates/zenpie-host/src/slot.rs`](../../crates/zenpie-host/src/slot.rs) 提供 `Slot::wit_interface()`。

## 否决的方案

- **升格 WIT ABI `2.0` 新增导出**：破坏 `1.x` 兼容性，现有 `ui-decl`、`capabilities()` 与 `inspect-inbound` 已足够承载且不增加热路径开销。
- **把密钥加密或 KeyPool 写盘交给同步插件**：扩大凭据暴露面，违背核心安全原语边界。
- **仅靠人工评审防止插件 ID 回潮**：历史改造中临时兜底极易重新写回核心 crate。

## 重查条件

当 ABI `2.0` 拆分专用 WIT 导出，或上游接口变更迫使宿主执行原生二进制解析时重新评估。

## 附录

关键插件动作契约：

- `Slot::Tools`（`model-catalog`）：`model-catalog-info`、`model-catalog-refresh`、`model-catalog-enrich`。
- `Slot::Mcp`：`mcp-progressive-{meta,find,resolve}`、`mcp-tool-groups-normalize`、`mcp-server-*`、`mcp-curated-meta`。
- `Slot::Skills`：`skills-curated-meta`；`remote-sync`：`sync-normalize-target`、`sync-plan-merge`。
- `Slot::Provider`：`QuotaReply`、`supports_custom_instances`、`list_presets`；`Slot::Agent#detect()`：`private_mcp_servers`；动作通用 `"decl": DeclNode`。

验证命令：

```bash
cargo test -p zenpie-deps-guard
cargo test -p zenpie-gateway
node scripts/context-lint.mjs --all
```
