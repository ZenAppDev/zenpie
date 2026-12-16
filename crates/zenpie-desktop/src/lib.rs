#![cfg_attr(test, recursion_limit = "1024")]
//! ZenPie Desktop 库：CPUI 即时模式外壳（01-architecture.md、02-layout.md）。
//!
//! - [`tokens`]：视觉 Token（纯数据）；
//! - [`shell`]：App Shell 导航与模板映射（纯 Rust，可无头测试）；
//! - [`pages`]：4 套标准模板的视图模型；
//! - [`ui`]：CPUI 渲染层；
//! - [`daemonctl`]：托管本机 `zenpie serve` 网关子进程（无 GUI 依赖，可无头测试）；
//! - [`matrix`]：能力中心三维矩阵控制器（同步到本机网关与内嵌 `zenpie-agent`）；
//! - [`tray_memory`]：托盘空闲窗口生命周期、GPU 分离/恢复协调、SSE 刷新节流与安全内存回收钩子。

#![forbid(unsafe_code)]

pub mod agent_labels;
pub mod agent_sync;
pub mod autostart;
pub mod cli_install;
pub mod client;
pub mod daemonctl;
pub mod federation;
mod hub;
mod local_import;
pub mod matrix;
mod model_names;
pub mod pages;
pub mod plugins;
pub mod prefs;
mod session;
pub mod shell;
pub mod tokens;
pub mod tray;
pub mod tray_memory;
pub mod tray_popover;
pub mod ui;
pub mod updater;
pub mod win_install;
