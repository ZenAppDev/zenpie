#![forbid(unsafe_code)]
#![expect(hidden_glob_reexports, missing_debug_implementations, reason = "desktop-pages mirrors widget modules across crate boundaries")]

pub use desktop_model::{
    agent_labels, agent_sync, autostart, cli_install, client, context_presets, daemonctl,
    federation, format, hub, local_import, matrix, model_names, pages, plugins, prefs,
    protocol_meta, session, shell, skill_meta, tokens, tray_memory, updater, win_install,
};

pub mod ui;
