---
sources: [docs/architecture/14-protocol-translation.md, "wit/**", "crates/zenpie-abi/**", crates/zenpie-host/src/slot.rs, crates/zenpie-gateway/src/gateway/inference.rs]
recheck-when: "wasmi streaming SSE translation hits a throughput ceiling on new workloads, or the host ships ABI 2.0"
created: 2026-12-09
---

# Add exclusive protocol slot with ABI 1.1 for MxN translation

## 背景

ZenPie 推理网关此前仅支持同协议零拷贝直通（`/v1/chat/completions`、`/v1/messages`、`/v1beta/models/{m}:(stream)GenerateContent`）。当客户端以 OpenAI-Compatible 请求仅支持 Anthropic Messages 的模型，或同一路由组内主备候选采用异构协议时，需要引入 M×N 协议转换能力。

设计必须同时满足多条基线约束：
- [PRODUCT.md](../../PRODUCT.md)：Core/Plugin 边界、卸载零残留、官方插件无内核特权；
- [ADR-0002](0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) 与 [ADR-0012](0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)：纯 Rust 无 JIT `wasmi` 运行时与核心/宿主零 C 编译；
- [ADR-0011](0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)：ABI `1.0` 按代兼容演进（预发布 `0.1` 已退役）。

## 结论

**采用网关侧新增独占槽位 `protocol` 与 Core Wasm ABI `1.1` 次版本演进承载 M×N 协议转换。**详设见 [14-protocol-translation.md](../architecture/14-protocol-translation.md)：

1. **独占槽位与同协议零损耗**：新增网关独占槽位 `Slot::Protocol`（world `protocol-plugin`，首批参考插件 `protocol-bridge` 维护在独立插件仓，覆盖 `openai_chat`、`openai_responses`、`anthropic`、`gemini` 四协议互转，同步补齐 `zenpie` 网关 `/v1/responses` 入站）。同协议候选始终优先并走既有 `BodyHandle` 零拷贝直通，未激活插件时零开销。
2. **ABI `1.1` 黑盒契约与向后兼容**：WIT 包升至 `zenpie:plugin@1.1.0`（仅加法新增 `interface protocol`：`capabilities`、`translate-request`、`translate-response`），Canonical IR 封装在插件内部不锁死 WIT；宿主 `GENERATIONS` 保留 `1.0` 兼容代，存量 `1.0` 插件零重编。
3. **候选级调度与独占数据面排空**：转换接入点放在 `zenpie` 网关的 `proxy_dispatch` 候选循环内，支持异构协议回退与远程服务器入口兜底转换；宿主为 `Slot::Protocol` 提供独占槽位数据面租约与 `Retired` 排空守卫，并配置独立高并发实例池配额（默认 `max_instances = 32`）。
4. **有损策略与界面收敛**：支持 `best_effort`（默认，记录 `RequestTrace` 与可选 `X-Zenpie-Translation-Warnings`）与 `strict`（返回 `400 unsupported_feature`）两档；桌面端收敛在「模型与路由」工作区，不新增左侧一级导航。

## 否决的方案

- **通过现有 `middleware.*` 多例槽位实现**：`middleware.on-request` 在 `router.select-candidates` 之前执行，尚未知晓目标候选协议，无法在主备异构候选 Failover 时基于原始请求重新转换。
- **在各 `provider.*` 插件内分别实现 M×N 转换**：导致官方与社区供应商插件重复维护编解码与 SSE 状态机，语义分裂且 Wasm 体积膨胀。
- **在主仓新增原生 Rust crate 硬编码进 `zenpie-gateway` 内核**：免去 Wasm 边界拷贝，但难以像标准插件一样整块替换与停用，弱化 [PRODUCT.md](../../PRODUCT.md) 的微内核边界。

## 重查条件

- 新的多模态或超大流式载荷使 `wasmi` 跨协议 SSE 转换撞上吞吐或延迟瓶颈时，重新评估原生实现或 Track B 方案。
- 宿主发布 ABI `2.0` 时，统一审视协议接口与旧代清理策略。

## 附录

2026-12-09 在 macOS `aarch64` Release（`wasmi 2.0.5`、`fuel_slice = 1_000_000`、`protocol_max_instances = 32`）上运行 [`tests/e2e/benches/protocol_sse_perf.rs`](../../tests/e2e/benches/protocol_sse_perf.rs) 实测：

- 287 KiB `protocol-plugin` 模块编译加 Stage 4 校验耗时 `1.40 ms`；单路 10,000 事件 Anthropic → OpenAI SSE 转换吞吐 `32,144 events/s`，TTFT `0.12 ms`。
- 32 路并发流（共 6,400 事件）聚合吞吐 `138,235 events/s`，p95 TTFT `3.91 ms`，结束后 `live_body_handles() == 0`。
