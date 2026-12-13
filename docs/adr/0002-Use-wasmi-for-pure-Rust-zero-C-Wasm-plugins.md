---
sources: ["Cargo.toml", "crates/zenpie-host/**", "crates/zenpie-abi/**", "crates/zenpie-plugin/**", "docs/architecture/03-plugin-abi.md"]
recheck-when: wasmtime removes C helper compilation or wasmi adds native Component Model
created: 2026-12-07
---

# Use wasmi for pure Rust zero-C Wasm plugins

## 背景

[ADR-0021](0021-Use-CPUI-with-zero-C-guard.md)（原 ADR-0012）实测表明，`wasmtime` 51 的 `build.rs` 会无条件编译 `helpers.c`（Windows 另编 `windows.c`），直接打破核心与宿主侧 `CC=/bin/false` 零 C 编译红线。Cranelift JIT 还会迫使 macOS 公证申请 `com.apple.security.cs.allow-jit`，并引入平台相关的 `.cwasm` 磁盘缓存。

## 结论

**Wasm 默认插件运行时（Track A）定案采用 100% 纯 Rust 的 `wasmi` 解释器**，配合以下约束落地：

1. **网关与宿主库真·零 C 编译**：`wasmi` 零 C 源码、零 `cc`/`cmake`、零 JIT，三平台 `zenpie-gateway` + `zenpie-core` + `zenpie-host` 可无条件通过 `CC=/bin/false CXX=/bin/false` 构建断言；macOS Hardened Runtime 公证无需 `allow-jit`。
2. **Core Wasm 承载 + WIT 接口真源**：`wit/zenpie-plugin.wit` 继续作为语言无关的接口契约真源；插件经 `zenpie-plugin` 的按代宏编译为标准 Core Wasm（`wasm32-unknown-unknown`）——ABI `1.1` 用 `abi_section_1_1!` / `export_1_1!`，ABI `1.0` 用 `abi_section!` / `export!`（见 [`crates/zenpie-plugin/src/lib.rs`](../../crates/zenpie-plugin/src/lib.rs)）；控制面走线性内存 UTF-8 JSON 载荷、数据面走宿主 `BodyHandle (u32)` 零拷贝直通（流式 LLM 字节帧不进入解释器内存）。
3. **沙箱与异步桥接**：启用 `Config::consume_fuel(true)` 指令计费与 `ResourceLimiter` 线性内存上限，经 `Func::call_resumable` 在插件调用宿主 IO 时挂起 Wasm 栈并交由 `tokio` 异步完成后恢复；`Arc<wasmi::Module>` 驻留内存共享，省去磁盘 `.cwasm` 跨版本序列化。
4. **高性能逃生舱保留**：确需原生吞吐或深度系统调用的插件仍可通过同一份 `zenpie-plugin` 源码编译为 Track B（`rust-dylib` / `abi_stable` + `async_ffi`）。

## 否决的方案

- **保留 `wasmtime` 并登记白名单豁免极小 C 文件**：放弃无条件 `CC=/bin/false` 断言，增加交叉构建复杂度、macOS `allow-jit` 公证面与 `.cwasm` 磁盘缓存成本；插件控制面调用轻量、数据面已经零拷贝直通，不值得为 JIT 付出这些代价。
- **网关侧移除 Wasm，仅跑 `declarative` + `rust-dylib` 并把 Wasm 下沉桌面端**：会破坏无头 `zenpie serve`（含远程 Docker 服务器默认关闭动态库）的跨平台安全沙箱插件能力，违背双宿主一致架构。

## 重查条件

当 `wasmtime` 在三平台彻底消除 C 编译依赖且支持无 JIT 运行，或 `wasmi` 原生支持 WebAssembly Component Model 时，重新评估本结论。
