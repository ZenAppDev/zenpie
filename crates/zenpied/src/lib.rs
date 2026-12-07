//! `zenpied`：网关守护进程（01-architecture.md §2.1）。
//!
//! 二进制入口在 `main.rs`；网关实现以库的形式暴露，便于进程内集成测试与桌面端以外的嵌入。

#![forbid(unsafe_code)]

pub mod gateway;
