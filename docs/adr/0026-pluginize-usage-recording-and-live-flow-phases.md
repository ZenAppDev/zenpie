---
sources: [docs/architecture/10-middleware-and-observer.md, "crates/zenpie-api/src/usage.rs", "crates/zenpie-gateway/src/gateway/trace.rs", "crates/zenpie-gateway/src/gateway/pipeline/usage_plugin.rs", "crates/zenpie-gateway/src/gateway/protocol/telemetry_spec.rs", "crates/zenpie-gateway/src/gateway/inference/telemetry/stream.rs"]
recheck-when: "ABI 2.0 introduces dedicated usage-query WIT exports, or real-time phase tracking exceeds 150ms SSE budget under high concurrency"
created: 2026-12-14
---

# Pluginize usage recording and replace host trace ring with live InFlight phases

## 背景

此前宿主在 `zenpie-gateway` 内维护了一份 500 条容量的内存请求历史环形缓冲（`TraceStore`），并在收到响应头时就提前派发 `request.completed` 观察者事件：

- 流式响应的真实 Token、工具调用、结束原因与上下文构成无法送达观察者插件，历史用量在重启后丢失；
- 宿主既维护 500 条历史环又无法满足桌面端实时流转图的细粒度阶段展示（思考中 / 调用工具 / 回答中），导致界面退而用硬编码 10 秒滞留窗口模拟活跃动画。

## 结论

**宿主彻底移除 500 条历史请求环形缓冲，只保留纯瞬态内存的在途阶段注册表（`InFlightRegistry`）；历史追踪、用量聚合与 8 分区上下文构成分析全部下沉到 `Slot::Observer` 插件（按 `capability == "usage-recorder"` 动态发现）。**

1. **宿主只管瞬态在途阶段**：`crates/zenpie-gateway/src/gateway/trace.rs` 仅维护活跃请求（`routing` → `thinking` / `tool_calling` / `answering` → `completed` / `failed`）。通过 RAII `InFlightGuard` 在流结束或断连（499）时清理，经 `request.phase` SSE 广播（同阶段按 150ms 节流），冷启动由 `GET /api/v1/requests/inflight` 水合。
2. **声明式流式阶段规则**：`TelemetrySpec` 新增 `phase_rules`（`tool_calling_rules` > `thinking_rules` > `answering_rules`）与 `JsonMatchRule.any_bool_not_true` 守卫（例如区分 Gemini `thought: true` 思考块与正文块），继续由 `Slot::Protocol::capabilities()` 下发，流式热路径零 Wasm 调用。
3. **流真实结束时统一派发观察者事件**：`inference/telemetry/stream.rs` 在响应流真正结束（EOF / 错误 / 取消）时才补齐完整 `usage`、`tool_calls`、`served_model`、`stop_reason`、`pricing`、`context_window` 以及来自 `protocol#inspect-inbound` 的 8 分区 `context_breakdown` 与受控脱敏 `preview_sections`，统一发出 `request.completed` / `request.failed`。仅当响应尚未向客户端送达协议级终态完成信号（`finish_reason`/`stop_reason`/`[DONE]`/`message_stop`/`response.completed` 或完整 JSON 响应）且上游未干净到达 EOF 时，客户端主动断连才判定为取消（HTTP 499、`RequestPhase::Cancelled`）；若模型已交付终态完成信号后客户端 SDK 立即断开（未等待上游分块 EOF），立即释放上游连接并按正常完成（HTTP 200、`RequestPhase::Completed`）收尾。
4. **按能力动态代理查询面**：`crates/zenpie-gateway/src/gateway/pipeline/usage_plugin.rs` 动态扫描活跃 `Slot::Observer`（优先走 `Loader::call_cached_metadata`，不唤醒休眠实例，绝不硬编码插件 ID），代理 `/api/v1/usage/{status, summary, traces, traces/{id}, traces/{id}/preview, flow-metrics, clear}` 与 `/api/v1/requests`。未启用任何 `usage-recorder` 插件时，管理面返回 `{ "available": false, "reason": "usage_plugin_required" }`（`/api/v1/requests` 返回 `[]`）平滑降级。

## 否决的方案

- **宿主继续保留 500 条 `TraceStore` 做双写兜底**：造成宿主与插件双份状态、字段漂移和内存冗余，违反核心极简与单版本契约红线。
- **在宿主硬编码四协议上下文拆解与提示词预览解析**：违反 [ADR-0023](0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md) 与 [ADR-0024](0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md) 边界；拆解逻辑归属 `Slot::Protocol`（`inspect-inbound`），校准与存储归属 `Slot::Observer`。
- **对流式响应每个字节块都跨 Wasm 边界判定阶段**：会引入不可接受的 `wasmi` 调度开销；改用声明式 `phase_rules` 规则表在宿主原生扫描。

## 重查条件

当插件 ABI 2.0 为观察者查询新增专用 WIT 导出，或高并发流式场景下 150ms 节流广播成为瓶颈时，重新评估阶段广播与查询代理机制。
