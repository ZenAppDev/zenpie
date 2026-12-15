//! 矩阵工作台异步 Hub 通道桥接与外部链接安全打开。
//!
//! 密钥池增改与远程 MCP 服务编辑抽屉已统一收敛至 [`super::key_sheet::mcp_sheets`]
//! （经 `ShellView::open_secret_add_sheet` / `open_secret_edit_sheet` / `open_mcp_server_editor` 触发）。

use std::sync::mpsc;

use cpui::Waker;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::hub::{Request, Response};
use crate::session::Command;

pub(in crate::ui) use super::state::format_synced_ago;

/// 单条 `Command::Hub` 流式响应事件：`(done, response_or_error)`。
pub(in crate::ui) type HubStreamEvent = (bool, Result<Response, String>);

/// 非阻塞的 `Command::Hub` 流式响应通道，在后台转发线程收到块/终态时立即通过 `cpui::Waker` 唤醒 UI。
pub(in crate::ui) struct HubStream {
    rx: mpsc::Receiver<HubStreamEvent>,
}

impl HubStream {
    /// 发送一条 `Command::Hub` 请求并返回可按帧轮询的 [`HubStream`]。
    pub(in crate::ui) fn send(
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

    /// 排空本帧已到达的所有流式响应，返回 `(events, disconnected_without_done)`。
    pub(in crate::ui) fn drain(&self) -> (Vec<HubStreamEvent>, bool) {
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

/// 在系统默认浏览器中安全打开 `http://` 或 `https://` 链接（纯安全 Rust，无 `unsafe`）。
pub(in crate::ui) fn open_external_url(url: &str) {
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
