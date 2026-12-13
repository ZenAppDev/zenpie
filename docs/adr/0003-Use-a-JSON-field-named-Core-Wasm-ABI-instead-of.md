---
sources: [docs/architecture/03-plugin-abi.md, "crates/zenpie-abi/**", "crates/zenpie-host/**", "crates/zenpie-plugin/**", "wit/**"]
recheck-when: wasmi gains native Component Model support or plugin control-plane payloads routinely exceed tens of KB
created: 2026-12-07
---

# Use a JSON field-named Core Wasm ABI instead of the Canonical ABI

## 背景

ADR-0002 定案用 `wasmi` 执行 Core Wasm 插件。`wasmi` 没有 Component Model，WIT 到 Core Wasm 之间缺一层调用约定。完整约定见 [03-plugin-abi.md](../architecture/03-plugin-abi.md)，本条只记录其中改回去代价高的取舍。

## 结论

1. **配置类数据按字段名编码成 JSON，不用 Canonical ABI**：每个 WIT 函数的参数编码成一个 JSON 对象，导出和导入的 Core 签名统一为 `(ptr, len) -> i64`。接收方忽略不认识的字段，所以次版本可以给 record 追加可选字段而不破坏旧插件。Canonical ABI 的 record 按位置编码，做不到这一点。
2. **只有大块数据走原始字节**：`body-*` 和 `storage-*` 这组函数直接传原始字节。返回 `i64` 的有 6 个函数（`body-read-chunk`、`body-new-pipe`、`body-write-chunk`、`storage-read`、`storage-write`、`storage-delete`）：非负数表示这次处理了几个字节，`i64::MIN` 表示没有更多数据，其他负数表示出错，此时收件箱里放着错误 JSON，字节数是它的绝对值。`body-from-bytes` 返回 `i32` 句柄，`body-finish` 和 `body-drop` 没有返回值。函数清单以 [`crates/zenpie-abi/src/core.rs`](../../crates/zenpie-abi/src/core.rs) 的 `HOST_IMPORTS` 为准。
3. **导入的返回值经宿主收件箱交付**：插件用 `zenpie:abi@1.x#take` 取回。插件挂起期间，宿主不执行任何插件代码。
4. **`zenpie:abi@1.x#return` 让插件提前返回**：语义同 Component Model 的 `task.return`。流式改写可以先交出响应头，再继续写管道。

2026-12-07 在 Apple M4 Pro / rustc 1.100.1 / `wasmi`（版本以根 [Cargo.toml](../../Cargo.toml) 为准）上实测（探针已随落地清理）：

- 空导出往返 1.08 µs；
- resumable 挂起再恢复 < 1 µs；
- 1.1 MB 模块在 `LazyTranslation` 模式下 `Module::new` 耗时 2.6 ms；
- SSE 流式改写每个事件附加 15 µs，响应头 70 µs 交还宿主。

fuel 按 1 M 分片并加墙钟超时后，旁路任务的延迟与空载基线一致。实例化一次 25 µs，256 KiB 栈下每个实例占 384 KB 线性内存。

## 否决的方案

- **`wasm_component_layer` + `wasmi_runtime_layer`**：依赖 `wit-parser` 0.13 / `wasmtime-environ` 18（仓库用的是 `wit-parser` 0.264），只有一个人维护，而且仍是按位置编码的 Canonical ABI。
- **宿主自己实现 Canonical ABI，插件用 `wit-bindgen`**：宿主要实现展平、返回区和 post-return，工作量大，同样不支持追加字段。
- **宿主在插件挂起期间调用 `zenpie_alloc` 直接写回结果**：`wasmi` 实测允许，开销和收件箱一样，但要求插件运行时在挂起点可重入，fuel 计费和陷阱归属也会变复杂。
- **只在导出结束时返回**：流式输出会退化成整体返回。
