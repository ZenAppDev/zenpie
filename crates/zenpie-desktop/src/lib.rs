#![cfg_attr(test, recursion_limit = "1024")]
#![forbid(unsafe_code)]

pub use desktop_model::{
    agent_labels, agent_sync, autostart, cli_install, client, daemonctl, federation, matrix, pages,
    plugins, prefs, shell, tokens, tray_memory, updater, win_install,
};
pub use desktop_pages::ui;

pub mod tray;
pub mod tray_popover;
