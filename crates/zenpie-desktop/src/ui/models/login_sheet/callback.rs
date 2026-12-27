use std::sync::mpsc;

pub use desktop_model::oauth_loopback::{
    CALLBACK_TIMEOUT, LocalCallbackTarget, OAuthLoopbackEvent, OAuthLoopbackHandle,
    OAuthLoopbackStartRequest, extract_localhost_callback_target, parse_localhost_redirect_uri,
};
use desktop_model::session::{Command, SessionClient};

pub struct LocalCallbackListener {
    pub port: u16,
    pub redirect_uri: String,
    handle: OAuthLoopbackHandle,
    tx: SessionClient,
}

impl std::fmt::Debug for LocalCallbackListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalCallbackListener")
            .field("port", &self.port)
            .field("redirect_uri", &self.redirect_uri)
            .finish_non_exhaustive()
    }
}

impl LocalCallbackListener {
    pub fn start(tx: &SessionClient, target: &LocalCallbackTarget) -> Result<Self, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let req = OAuthLoopbackStartRequest {
            use_localhost: target.origin.contains("localhost"),
            port: target.port,
            path: target.path.clone(),
            paths: target.paths.clone(),
        };
        tx.send(Command::StartOAuthLoopback {
            request: req,
            reply: reply_tx,
        })?;
        Ok(Self {
            port: target.port,
            redirect_uri: format!("{}{}", target.origin, target.path),
            handle: OAuthLoopbackHandle::from_rx(reply_rx),
            tx: tx.clone(),
        })
    }

    pub fn poll(&mut self) -> Option<OAuthLoopbackEvent> {
        let ev = self.handle.poll()?;
        if let OAuthLoopbackEvent::Started(ref s) = ev {
            self.port = s.bound_port;
            self.redirect_uri = s.redirect_uri.clone();
        }
        Some(ev)
    }
}

impl Drop for LocalCallbackListener {
    fn drop(&mut self) {
        if let Some(session_id) = self.handle.session_id.take() {
            let _ = self.tx.send(Command::CancelOAuthLoopback { session_id });
        }
    }
}
