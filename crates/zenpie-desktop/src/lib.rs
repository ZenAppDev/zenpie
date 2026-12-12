//! ZenPie Desktop：无头桌面服务层 + GPUI 桌面端界面。

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used)]
#![expect(
    deprecated,
    reason = "桌面端 UI/UX 重构分支保留 SearchConfigDto/McpConfigDto 视图模型桥接至下一阶段 UI 架构升级"
)]

pub mod agent_sync;
pub mod client;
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
pub mod token_hot_reload;
pub mod tokens;
pub mod ui;
pub mod updater;
pub mod win_install;
