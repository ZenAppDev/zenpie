use std::sync::mpsc;
use cpui::Waker;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use crate::hub::{Request, Response};
use crate::session::Command;
pub use super::state::format_synced_ago;

pub type HubStreamEvent = (bool, Result<Response, String>);


pub struct HubStream {
    pub rx: mpsc::Receiver<HubStreamEvent>,
}

impl HubStream {
    
    pub fn send(
        tx: &UnboundedSender<Command>,
        waker: Waker,
        request: Request,
    ) -> Result<Self, String> {
        let (reply_tx, mut reply_rx) = unbounded_channel();
        tx.send(Command::Hub {
            request: Box::new(request),
            reply: reply_tx,
        })
        .map_err(|_| "本地服务连接已断开，请稍后重试".to_string())?;

        let (std_tx, std_rx) = mpsc::channel();
        std::thread::spawn(move || {
            while let Some((done, res)) = reply_rx.blocking_recv() {
                let send_ok = std_tx.send((done, res)).is_ok();
                waker.wake();
                if done || !send_ok {
                    break;
                }
            }
            drop(std_tx);
            waker.wake();
        });
        Ok(Self { rx: std_rx })
    }

    
    pub fn drain(&self) -> (Vec<HubStreamEvent>, bool) {
        let mut events = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(ev) => events.push(ev),
                Err(mpsc::TryRecvError::Empty) => return (events, false),
                Err(mpsc::TryRecvError::Disconnected) => return (events, true),
            }
        }
    }
}


pub fn open_external_url(url: &str) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", trimmed])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(trimmed).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(trimmed).spawn();
    }
}
