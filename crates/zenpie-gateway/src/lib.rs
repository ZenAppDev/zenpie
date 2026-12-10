//! `zenpie-gateway`：ZenPie 网关引擎库（01-architecture.md §2.1，纯 Rust 零 C 编译）。
//!
//! 统一二进制入口位于 `crates/zenpie`；本库仅暴露网关实现，便于无头服务、进程内集成测试与复用。

#![forbid(unsafe_code)]

pub mod gateway;
pub use gateway::ipc::InitialBootstrap;
