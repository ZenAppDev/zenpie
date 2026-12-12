//! 窗口与本机双宿主之间的异步通信。所有网络、OTA、自启和插件调用都在后台运行。

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

mod agent_autosync;
mod commands_agents;
mod commands_core;
mod commands_system;
mod models;
mod plugin_helpers;
mod types;
mod views;
mod worker;

#[cfg(test)]
pub(crate) use types::LiveOverview;
pub(crate) use types::{Command, IssuedKeyBanner, LiveAgentRow, OtaSnapshot, Update};

pub(crate) fn connect() -> (UnboundedSender<Command>, UnboundedReceiver<Update>) {
    let (commands, requests) = unbounded_channel();
    let (events, updates) = unbounded_channel();
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .and_then(|rt| rt.block_on(worker::run(requests, &events)));
        if let Err(message) = result {
            let _ = events.send(Update::Error(message));
        }
    });
    (commands, updates)
}

#[cfg(test)]
mod tests;
