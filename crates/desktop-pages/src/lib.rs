#![forbid(unsafe_code)]
#![expect(
    hidden_glob_reexports,
    reason = "desktop-pages reexports desktop-model modules at crate root"
)]

pub use desktop_model::{
    agent_labels, agent_sync, cli_install, federation, hub, matrix, pages, plugins, prefs, session,
    shell, tokens, updater, win_install,
};

pub mod ui;
