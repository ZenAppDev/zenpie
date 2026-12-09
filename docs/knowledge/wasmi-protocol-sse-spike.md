# `wasmi` 跨协议流式 SSE 转换 Spike 实测报告（Phase 0）

> 日期：2026-12-09
> 对应规范：[14-protocol-translation.md §8.2](../architecture/14-protocol-translation.md)、[ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)
> 基准源码：[tests/e2e/benches/protocol_sse_spike.rs](../../tests/e2e/benches/protocol_sse_spike.rs)（复现命令：`cargo bench -p zenpie-e2e --bench protocol_sse_spike`）

## 1. 测试条件

- **环境**：macOS `aarch64`（Release 优化构建，`tokio` 4 worker threads）
- **运行时**：纯 Rust `wasmi 2.0.5`（`LazyTranslation`、`fuel_slice = 1_000_000`、`stream_idle_timeout = 60s`、`protocol_max_instances = 32`）
- **被测模块**：真实编译的 ABI `1.1` `protocol-plugin` Core Wasm（`wasm32-unknown-unknown`，体积 `294,021` 字节 / ~287 KiB），通过 `body-new-pipe` + `zenpie:abi#return` 提前返回响应头，逐块执行 Anthropic SSE（`text_delta` + `tool_use` `input_json_delta` + `message_delta`）→ OpenAI Chat Completions SSE 完整 JSON 反序列化与重序列化转换。

## 2. 实测数据

| 场景 | 规模 | TTFT | 总耗时 | 吞吐 | 备注 |
| --- | --- | --- | --- | --- | --- |
| 模块编译 + Stage 4 校验 | 287 KiB Wasm | — | **1.40 ms** | — | 远低于 `< 5 ms` 门禁 |
| 单路中等流 | 1,000 事件（800 text + 200 tool delta） | **0.10 ms** | **32.02 ms** | **31,227 events/s** | 输出 178,772 字节 |
| 单路长流 | 10,000 事件（9,000 text + 1,000 tool delta） | **0.12 ms** | **311.10 ms** | **32,144 events/s** | 输出 1,741,174 字节，无 Fuel 误杀 |
| 32 路并发流 | 32 × 200 = 6,400 事件 | p50 **2.14 ms** / p95 **3.91 ms** / max **3.92 ms** | **46.30 ms**（墙钟） | **138,235 events/s**（聚合） | 32 实例并发无排队饥饿 |
| 句柄回收 | 全部场景结束 | — | — | — | `live_body_handles() == 0` |

## 3. 结论与参数定案

1. **未触发 ADR-0010 重查红线**：单路 `wasmi` 跨协议 JSON SSE 转换吞吐达 ~32,000 events/s（主流 LLM 流式输出速率的 150× 以上），TTFT 仅 ~0.1 ms（32 路满并发 p95 仅 3.91 ms），确认采用独占 `protocol` Wasm 槽位完全满足生产延迟与吞吐需求，无需退回硬编码内核 crate 或启用 Track B。
2. **默认参数定案**：维持 `fuel_slice = 1_000_000`、`stream_idle_timeout = 60s`、`protocol_max_instances = 32`（硬上限 `128`），作为 Phase 1–3 正式基线。
