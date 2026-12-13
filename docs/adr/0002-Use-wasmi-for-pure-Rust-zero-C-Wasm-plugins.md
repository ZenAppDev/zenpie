---
sources: ["Cargo.toml", "crates/zenpie-host/**", "crates/zenpie-abi/**", "crates/zenpie-plugin/**", "docs/architecture/03-plugin-abi.md"]
recheck-when: wasmtime removes C helper compilation or wasmi adds native Component Model
created: 2026-12-07
---

# Use wasmi for pure Rust zero-C Wasm plugins

## 背景

`wasmtime` 51 的 `build.rs` 会无条件编译 C 文件（`helpers.c`，Windows 另编 `windows.c`），所以核心与宿主没法在不编译任何 C 代码的前提下构建。Cranelift 的 JIT 还迫使 macOS 公证申请 `com.apple.security.cs.allow-jit`，并带来平台相关的 `.cwasm` 磁盘缓存。实测过程见 [ADR-0021](0021-Use-CPUI-with-zero-C-guard.md)（取代原 ADR-0012）。

## 结论

Wasm 插件运行时（Track A）采用纯 Rust 的 `wasmi` 解释器。改动方案前先看下面四条：

1. **网关与宿主库不编译任何 C 代码**：`wasmi` 没有 C 源码，不调用 `cc` 或 `cmake`，也没有 JIT。`zenpie-gateway`、`zenpie-core` 和 `zenpie-host` 在三个平台都能通过 `CC=/bin/false CXX=/bin/false` 构建，由 CI 的 `gateway-zero-c` 作业检查。macOS 公证不需要 `allow-jit`。
2. **接口写在 WIT 里，插件编译成 Core Wasm**：`wit/zenpie-plugin.wit` 定义语言无关的接口。插件经 `zenpie-plugin` 的按代宏编译成标准 Core Wasm（`wasm32-unknown-unknown`）：ABI `1.1` 用 `abi_section_1_1!` / `export_1_1!`，ABI `1.0` 用 `abi_section!` / `export!`（见 [`crates/zenpie-plugin/src/lib.rs`](../../crates/zenpie-plugin/src/lib.rs)）。配置类的小消息走线性内存里的 UTF-8 JSON。大体积的流式数据走宿主的 `BodyHandle (u32)`：请求格式不变时，宿主不改动内容，把字节直接转给调用方，LLM 的流式帧不进入解释器内存。
3. **沙箱与异步**：打开 `Config::consume_fuel(true)` 按指令计费，用 `ResourceLimiter` 限制线性内存。插件调用宿主 IO 时经 `Func::call_resumable` 挂起 Wasm 栈，由 `tokio` 完成后恢复。`Arc<wasmi::Module>` 常驻内存共享，不需要跨版本序列化 `.cwasm` 磁盘缓存。
4. **Track B 没有实现**：`rust-dylib`（`abi_stable` + `async_ffi`）这条路线没有落地，宿主在预检阶段直接拒绝 `rust-dylib` 插件，见 [`crates/zenpie-host/src/loader.rs`](../../crates/zenpie-host/src/loader.rs) 的 `preflight`。推迟原因与重查条件见 [ADR-0006](0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)。

## 否决的方案

- **保留 `wasmtime`，给几个极小的 C 文件开例外**：这样就不能断言 `CC=/bin/false` 下一定能构建，还要多维护交叉构建、macOS 的 `allow-jit` 公证面和 `.cwasm` 磁盘缓存。插件的配置类调用本身很轻，大体积数据已经由宿主不改动内容直接转发，不值得为 JIT 付这些代价。
- **网关不再跑 Wasm，只跑 `declarative` 和 `rust-dylib`，把 Wasm 挪到桌面端**：无头 `zenpie serve` 就没有沙箱插件能力了（远程 Docker 服务器默认关闭动态库），两个宿主的行为会不一致。

## 重查条件

当 `wasmtime` 在三个平台都不再编译 C 代码、并且能不用 JIT 运行，或 `wasmi` 原生支持 WebAssembly Component Model 时，重新评估这条结论。
