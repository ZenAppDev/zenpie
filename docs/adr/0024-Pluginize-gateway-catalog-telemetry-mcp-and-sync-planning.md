---
sources: [tests/deps/src/plugin_boundary.rs, tests/deps/tests/workspace.rs, crates/zenpie-gateway/src/gateway/provider_models.rs, crates/zenpie-gateway/src/gateway/provider_models/catalog_plugin.rs, crates/zenpie-gateway/src/gateway/protocol/telemetry_spec.rs, crates/zenpie-gateway/src/gateway/inference/telemetry.rs, crates/zenpie-gateway/src/gateway/routing.rs, crates/zenpie-gateway/src/gateway/inference/mcp.rs, crates/zenpie-gateway/src/gateway/mcp_servers.rs, crates/zenpie-gateway/src/gateway/remote_agent.rs, crates/zenpie-gateway/src/gateway/sync/plugin_transport.rs, crates/zenpie-gateway/src/gateway/sync/local.rs, crates/zenpie-gateway/src/gateway/admin/providers.rs, crates/zenpie-gateway/src/gateway/state.rs, crates/zenpie-agent/src/skills_external.rs, crates/zenpie-agent/src/host.rs, crates/zenpie-host/src/slot.rs, crates/zenpie-x/src/sync/plan.rs, docs/architecture/01-architecture.md, docs/architecture/07-mcp-hub.md, docs/architecture/08-skills-hub.md, docs/architecture/09-persistence-and-caching.md, docs/architecture/10-middleware-and-observer.md, docs/architecture/11-cross-device-sync.md, docs/architecture/12-protocol-translation.md]
recheck-when: "ABI 2.0 moves catalog, telemetry, or sync merge into dedicated WIT exports, or models.dev / upstream provider schemas require host-side native parsing"
created: 2026-12-13
---

# Pluginize gateway catalog, telemetry, mcp, and sync planning

本决策接着 [ADR-0023](0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md) 做：把网关和桌面端残留的业务规则、厂商目录和官方插件 ID 硬编码挪出主仓，再加一条静态检查防止它们被写回来。

## 背景

ADR-0023 退役了宿主内置的路由和协议编解码器，但主仓还有四类耦合：

1. `zenpie-gateway` 内置 `models.dev` 解析和离线推理家族矩阵，还硬编码了多个官方插件 ID。
2. `telemetry.rs` 和 `routing.rs` 把四协议的用量字段提取和入站消息特征扫描写死在代码里。
3. MCP 工具的展开方式（先只给 AI 看工具名和简介）、服务去重、精选目录、同步三方合并、`provider-std` 预设和脱敏对比面板，散落在网关和桌面端。
4. 现有的架构检查拦不住非 UI 核心 crate 里的官方插件 ID 和 `models.dev` 字面量。

## 结论

WIT ABI `1.1` 保持不变，用现有槽位和 `ui-decl#invoke-action` 把上面这些逻辑搬进插件仓，再用 Rule A4 检查：

1. **模型目录交给插件**：删掉网关内置的 `models.dev` 解析器，改成动态发现声明 `capability == "model-catalog"` 的 `Slot::Tools` 插件。没装插件时不发请求，供应商的原生字段照旧保留。
2. **用量靠插件声明，入站预检复用同一份结果**：`Slot::Protocol::capabilities()` 下发 `telemetry_specs`，宿主按声明直接读取，热路径上不调用 Wasm。`routing.rs` 复用 `inspect-inbound` 返回的 `routing_features`。
3. **MCP、Skills、同步、供应商与 Agent 解耦**：上面那些展开工具、去重、精选目录、同步合并、配额和预设的逻辑都搬进对应插件。密钥加密、白名单校验、`SyncLock` 和 `SecretsEnvelope` 仍留在核心。
4. **新增 Rule A4 检查**：[`tests/deps/src/plugin_boundary.rs`](../../tests/deps/src/plugin_boundary.rs) 增加 `check_official_id_hardcoding`，在非 UI 的核心生产代码里禁止出现官方插件 ID 和 `"models.dev"`。只有 `crates/zenpie-abi/src/core.rs` 豁免（那里是冻结的 WIT 接口名），[`crates/zenpie-host/src/slot.rs`](../../crates/zenpie-host/src/slot.rs) 提供 `Slot::wit_interface()`。

## 否决的方案

- **升格到 WIT ABI `2.0` 新增导出**：会破坏 `1.x` 兼容性，而现有的 `ui-decl`、`capabilities()` 和 `inspect-inbound` 已经够用，也不会给热路径加开销。
- **把密钥加密或 KeyPool 写盘交给同步插件**：凭据暴露面会变大，违背核心安全原语的边界。
- **只靠人工评审防止插件 ID 被写回来**：过去改造时的临时补救，很容易又被写回核心 crate。

## 重查条件

当 ABI `2.0` 拆分专用 WIT 导出，或上游接口变更迫使宿主做原生二进制解析时，重新评估。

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
