use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use tokio::sync::mpsc::UnboundedSender;

use super::Command;
use crate::hub;

#[derive(Clone)]
pub struct SessionClient {
    tx: UnboundedSender<Command>,
}

impl std::fmt::Debug for SessionClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionClient").finish_non_exhaustive()
    }
}

impl SessionClient {
    pub fn new(tx: UnboundedSender<Command>) -> Self {
        Self { tx }
    }

    pub fn disconnected() -> Self {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        Self { tx }
    }

    pub fn send(&self, cmd: Command) -> Result<(), String> {
        self.tx
            .send(cmd)
            .map_err(|_| "本地服务连接已断开".to_string())
    }

    pub fn inner_tx(&self) -> &UnboundedSender<Command> {
        &self.tx
    }

    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    pub fn request<T>(&self, build: impl FnOnce(Sender<T>) -> Command) -> PendingReply<T> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let _ = self.tx.send(build(reply_tx));
        PendingReply { rx: reply_rx }
    }

    pub fn hub(&self, request: hub::Request) -> Result<HubStream, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(Command::Hub {
                request: Box::new(request),
                reply: reply_tx,
            })
            .map_err(|_| "本地服务连接已断开，请稍后重试".to_string())?;
        Ok(HubStream { rx: reply_rx })
    }
}

pub struct PendingReply<T> {
    rx: Receiver<T>,
}

impl<T> std::fmt::Debug for PendingReply<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingReply").finish_non_exhaustive()
    }
}

impl<T> PendingReply<T> {
    pub fn try_recv(&self) -> Result<T, TryRecvError> {
        self.rx.try_recv()
    }

    pub fn poll(&self) -> Option<Result<T, ()>> {
        match self.rx.try_recv() {
            Ok(v) => Some(Ok(v)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(())),
        }
    }
}

pub type HubStreamEvent = (bool, Result<hub::Response, String>);

pub struct HubStream {
    rx: Receiver<HubStreamEvent>,
}

impl HubStream {
    pub fn drain(&self) -> (Vec<HubStreamEvent>, bool) {
        let mut events = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(ev) => events.push(ev),
                Err(TryRecvError::Empty) => return (events, false),
                Err(TryRecvError::Disconnected) => return (events, true),
            }
        }
    }
}
