//! 插件 ABI 契约：WIT 绑定与 `abi_stable` 纯 Rust 稳定 ABI。
//!
//! - [`core`]：Track A（`wasmi` + Core Wasm）的调用约定常量表，宿主与 SDK 共用
//!   （[`docs/specs/core-wasm-abi.md`](../../../docs/specs/core-wasm-abi.md) §8）。
//! - Track B（`rust-dylib` / `abi_stable`）的 `sabi` 契约尚未落地，见 03-plugin-abi.md §4。

#![forbid(unsafe_code)]

pub mod core;
