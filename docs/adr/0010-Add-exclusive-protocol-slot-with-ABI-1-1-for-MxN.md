---
sources: [docs/architecture/12-protocol-translation.md, "wit/**", "crates/zenpie-abi/**", crates/zenpie-host/src/slot.rs, crates/zenpie-gateway/src/gateway/inference.rs]
recheck-when: "wasmi streaming SSE translation hits a throughput ceiling on new workloads, or the host ships ABI 2.0"
created: 2026-12-09
---

# Add exclusive protocol slot with ABI 1.1 for MxN translation

## 背景

ZenPie 推理网关此前只支持同协议转发（`/v1/chat/completions`、`/v1/messages`、`/v1beta/models/{m}:(stream)GenerateContent`）。当客户端用 OpenAI-Compatible 的请求访问只支持 Anthropic Messages 的模型，或同一路由组里的主备候选用了不同协议时，就需要 M×N 协议转换。

设计要同时满足几条约束：

- [PRODUCT.md](../../PRODUCT.md) 的 Core/Plugin 边界、卸载零残留、官方插件没有内核特权；
- [ADR-0002](0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) 与 [ADR-0021](0021-Use-CPUI-with-zero-C-guard.md) 的纯 Rust `wasmi` 运行时（不用 JIT），以及核心和宿主不编译任何 C 代码；
- [ADR-0011](0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md) 的 ABI 按代兼容演进（预发布 `0.1` 已退役）。

## 结论

**网关新增独占槽位 `protocol`，ABI 用 `1.1` 次版本演进，由它做 M×N 协议转换**，细节见 [12-protocol-translation.md](../architecture/12-protocol-translation.md)：

1. **独占槽位与同协议优先**：新增网关独占槽位 `Slot::Protocol`（world `protocol-plugin`）。首批参考插件 `protocol-bridge` 放在独立插件仓，覆盖 `openai_chat`、`openai_responses`、`anthropic`、`gemini` 四个协议互转，同时给 `zenpie` 网关补上 `/v1/responses` 入站。同协议候选永远优先，走已有的 `BodyHandle`，宿主不改动内容直接转发。没有启用插件时没有额外开销。
2. **ABI `1.1` 只加接口，旧插件不用重编**：WIT 包升到 `zenpie:plugin@1.1.0`，只新增 `interface protocol`（`capabilities`、`translate-request`、`translate-response`）。中间表示封装在插件内部，不写进 WIT。宿主的 `GENERATIONS` 保留 `1.0` 兼容代，已有的 `1.0` 插件不用重新编译。
3. **按候选调度，旧实例处理完再释放**：转换接在 `zenpie` 网关 `proxy_dispatch` 的候选循环里，所以异构协议候选能做回退，远程服务器入口也能转换。`Slot::Protocol` 的实例按独占租约分配：换版本时先加载新的，等旧实例上的请求都处理完再释放旧的。这个槽位有独立的实例池配额，默认值见 [`crates/zenpie-host/src/wasm.rs`](../../crates/zenpie-host/src/wasm.rs) 的 `DEFAULT_PROTOCOL_MAX_INSTANCES`。
4. **有损转换分两档，不新增左侧一级导航**：`best_effort`（默认，把损失记进请求追踪，可选返回 `X-Zenpie-Translation-Warnings`）和 `strict`（返回 `400 unsupported_feature`）。桌面端把入口整合在「服务与密钥 → 快速接入代码」，不新增左侧一级导航。

## 否决的方案

- **用现成的 `middleware.*` 多例槽位实现**：`middleware.on-request` 在 `router.select-candidates` 之前执行，那时还不知道目标候选用什么协议，主备异构候选回退时没法按原始请求重新转换。
- **在各 `provider.*` 插件里分别实现 M×N 转换**：官方和社区供应商插件要重复维护编解码和 SSE 状态机，语义会分裂，Wasm 体积也会变大。
- **在主仓新增原生 Rust crate 硬编码进 `zenpie-gateway` 内核**：省掉 Wasm 边界的拷贝，但没法像标准插件一样整块替换或停用，[PRODUCT.md](../../PRODUCT.md) 的边界也就守不住了。

## 重查条件

- 新的多模态或超大流式载荷让 `wasmi` 的跨协议 SSE 转换撞上吞吐或延迟瓶颈时，重新评估原生实现或 Track B 方案。
- 宿主发布 ABI `2.0` 时，重新审视协议接口和旧代的清理策略。

## 附录

2026-12-09 在 macOS `aarch64` Release（`wasmi 2.0.5`、`fuel_slice = 1_000_000`、`protocol_max_instances = 32`）上运行 [`tests/e2e/benches/protocol_sse_perf.rs`](../../tests/e2e/benches/protocol_sse_perf.rs) 实测：

- 287 KiB `protocol-plugin` 模块编译加 Stage 4 校验耗时 `1.40 ms`；单路 10,000 事件 Anthropic → OpenAI SSE 转换吞吐 `32,144 events/s`，TTFT `0.12 ms`。
- 32 路并发流（共 6,400 事件）聚合吞吐 `138,235 events/s`，p95 TTFT `3.91 ms`，结束后 `live_body_handles() == 0`。
