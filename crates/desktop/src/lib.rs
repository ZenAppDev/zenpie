//! ZenPie Desktop：无头桌面服务层 + GPUI 桌面端界面。

#![forbid(unsafe_code)]

pub mod agent_sync;
pub mod daemonctl;
pub mod demo;
pub mod diff_util;
pub mod federation;
mod hub;
pub mod icons;
pub mod matrix;
pub mod orrery;
pub mod plugins;
pub mod prefs;
mod session;
pub mod shell;
pub mod theme;
pub mod tokens;
pub mod ui;
pub mod updater;
pub mod win_install;
