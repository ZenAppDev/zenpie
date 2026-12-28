#![forbid(unsafe_code)]

pub(crate) mod agent_labels;
pub(crate) mod agent_sync;
pub(crate) mod client;
pub(crate) mod context_presets;
pub(crate) mod daemonctl;
pub(crate) mod federation;
pub(crate) mod format;
pub(crate) mod hub;
pub(crate) mod local_gateway;
pub(crate) mod matrix;
pub(crate) mod oauth_loopback;
pub(crate) mod pages;
pub(crate) mod plugins;
pub(crate) mod prefs;
pub(crate) mod protocol_meta;
pub(crate) mod session;
pub(crate) mod shell;
pub(crate) mod skill_meta;
pub(crate) mod state;
pub(crate) mod tokens;
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(crate) mod tray;
pub(crate) mod tray_memory;
pub(crate) mod updater;
pub(crate) mod util;
pub(crate) mod viewmodels;
#[cfg(windows)]
pub(crate) mod win_shortcuts;
