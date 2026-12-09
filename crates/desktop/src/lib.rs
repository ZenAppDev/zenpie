//! ZenPie Desktop：无头桌面服务层 + 空白 GPUI 壳（UI/UX 重设计起点）。

#![forbid(unsafe_code)]

pub mod agent_sync;
pub mod daemonctl;
pub mod federation;
mod hub;
pub mod matrix;
pub mod plugins;
pub mod prefs;
mod session;
pub mod shell;
pub mod tokens;
pub mod ui;
pub mod updater;
pub mod win_install;
