---
sources: [docs/architecture/03-plugin-abi.md, "crates/zenpie-abi/**", "crates/zenpie-host/**", "crates/zenpie-plugin/**", "wit/**"]
recheck-when: wasmi gains native Component Model support or plugin control-plane payloads routinely exceed tens of KB
created: 2026-12-07
---

# Use a JSON field-named Core Wasm ABI instead of the Canonical ABI

## 背景

ADR-0002 定案用 `wasmi` 执行 Core Wasm 插件，但 `wasmi` 2.0.5 没有 Component Model，WIT 到 Core Wasm 之间缺一层调用约定。完整约定见 [03-plugin-abi.md §4](../architecture/03-plugin-abi.md)，本条只记录其中改回去代价高的取舍。

## 结论

1. **控制面用按字段名编码的 JSON，不用 Canonical ABI**：每个 WIT 函数的参数编码为一个 JSON 对象，导出与导入的 Core 签名统一为 `(ptr, len) -> i64`。接收方忽略未知字段，因此次版本可以给 record 追加可选字段而不破坏旧插件。Canonical ABI 的 record 按位置编码，做不到这一点。
2. **只有数据面例外**：`body-*` 与 `storage-read/write/delete` 直接传原始字节，返回 i64 状态字（`>= 0` 成功、`i64::MIN` 为空、其余为错误长度）。
3. **导入的返回值经宿主收件箱交付**，插件用 `zenpie:abi@1.x#take` 取回；插件挂起期间宿主不执行任何插件代码。
4. **提供 `zenpie:abi@1.x#return` 提前返回**（语义同 CM 的 `task.return`），流式改写可以先交出响应头再继续写管道。

2026-12-07 在 Apple M4 Pro / rustc 1.100.1 / wasmi 2.0.5 上实测（探针已随落地清理）：

- 空导出往返 1.08 µs；
- resumable 挂起再恢复 < 1 µs；
- 1.1 MB 模块在 `LazyTranslation` 模式下 `Module::new` 耗时 2.6 ms；
- SSE 流式改写每个事件附加 15 µs，响应头 70 µs 交还宿主。

1 M fuel 分片 + 墙钟超时使旁路任务延迟与无负载基线一致，实例化 25 µs，256 KiB 栈下线性内存 384 KB/实例。

## 否决的方案

- **`wasm_component_layer` + `wasmi_runtime_layer`**：依赖 `wit-parser` 0.13 / `wasmtime-environ` 18（仓库为 `wit-parser` 0.264），单人维护，且仍是按位置编码的 Canonical ABI。
- **宿主自实现 Canonical ABI、插件用 `wit-bindgen`**：宿主要实现展平、返回区与 post-return，工作量大，且同样不支持字段追加。
- **宿主在插件挂起期间调用 `zenpie_alloc` 直接写回结果**：`wasmi` 实测允许，但开销与收件箱相同，却要求插件运行时在挂起点可重入，fuel 与陷阱归属也会变复杂。
- **只在导出结束时返回**：流式输出会退化成整体返回。
