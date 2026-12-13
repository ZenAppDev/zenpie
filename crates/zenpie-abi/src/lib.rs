//! 插件 ABI 契约（`1.x`）：Track A Core Wasm JSON ABI 的常量表。
//!
//! - [`core`]：`wasmi` + Core Wasm 的调用约定常量表，宿主与 SDK 共用
//!   （[`docs/architecture/03-plugin-abi.md`](../../../docs/architecture/03-plugin-abi.md) 的「宿主与插件之间怎么传数据」与「导入与导出的命名」两节）。
//! - Track B（`rust-dylib` / `abi_stable`）不在 `1.0` 契约范围内（ADR-0006），将来以独立扩展 crate 增量提供。
//!
//! 版本策略见 `03-plugin-abi.md` 的「ABI 版本」一节：`1.x` 次版本只做加法（新增常量、函数、代），不改已有常量的值。

#![forbid(unsafe_code)]

pub mod core;
