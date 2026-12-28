use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

pub use zenpie_api::{
    OAuthLoopbackPollResponse, OAuthLoopbackStartRequest, OAuthLoopbackStartResponse,
    OAuthLoopbackStatus,
};
use zenpie_x::json::Value;

pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalCallbackTarget {
    pub port: u16,
    pub path: String,
    pub paths: Vec<String>,
    pub origin: String,
}

impl LocalCallbackTarget {
    pub fn for_loopback(use_localhost: bool, port: u16, path: &str) -> Self {
        let host = if use_localhost {
            "localhost"
        } else {
            "127.0.0.1"
        };
        let path = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        let origin = if port == 0 {
            format!("http://{host}")
        } else {
            format!("http://{host}:{port}")
        };
        Self {
            port,
            paths: vec![path.clone()],
            path,
            origin,
        }
    }
}

pub fn parse_localhost_redirect_uri(raw: &str) -> Option<LocalCallbackTarget> {
    let rest = raw.trim().strip_prefix("http://")?;
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(i) => {
            let p = rest[i..].split(['?', '#']).next().unwrap_or("/");
            (&rest[..i], if p.is_empty() { "/" } else { p })
        }
        None => (rest, "/"),
    };
    let (host, port_s) = authority.rsplit_once(':')?;
    if !host.eq_ignore_ascii_case("localhost") && host != "127.0.0.1" {
        return None;
    }
    let port = port_s.parse::<u16>().ok().filter(|&p| p != 0)?;
    Some(LocalCallbackTarget {
        port,
        path: path.into(),
        paths: vec![path.into()],
        origin: format!("http://{host}:{port}"),
    })
}

pub fn extract_localhost_callback_target(
    val: &Value,
    verification_uri: Option<&str>,
) -> Option<LocalCallbackTarget> {
    let mut target = val
        .get("redirect_uri")
        .and_then(Value::as_str)
        .and_then(parse_localhost_redirect_uri)
        .or_else(|| {
            let query = verification_uri?.split_once('?')?.1.split('#').next()?;
            query.split('&').find_map(|pair| {
                let (k, v) = pair.split_once('=')?;
                k.eq_ignore_ascii_case("redirect_uri")
                    .then(|| parse_localhost_redirect_uri(&crate::federation::percent_decode(v)))
                    .flatten()
            })
        })?;
    if let Some(arr) = val.get("callback_paths").and_then(Value::as_array) {
        let extra: Vec<String> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| s.starts_with('/'))
            .map(str::to_string)
            .collect();
        if !extra.is_empty() {
            target.paths = extra;
        }
    }
    Some(target)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthLoopbackEvent {
    Started(OAuthLoopbackStartResponse),
    Received { target: String },
    Timeout,
    Error(String),
}

pub struct OAuthLoopbackHandle {
    pub session_id: Option<String>,
    rx: Receiver<OAuthLoopbackEvent>,
    disconnected: bool,
}

impl OAuthLoopbackHandle {
    pub fn from_rx(rx: Receiver<OAuthLoopbackEvent>) -> Self {
        Self {
            session_id: None,
            rx,
            disconnected: false,
        }
    }

    pub fn poll(&mut self) -> Option<OAuthLoopbackEvent> {
        if self.disconnected {
            return None;
        }
        match self.rx.try_recv() {
            Ok(ev) => {
                if let OAuthLoopbackEvent::Started(ref s) = ev {
                    self.session_id = Some(s.session_id.clone());
                }
                Some(ev)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.disconnected = true;
                Some(OAuthLoopbackEvent::Error("授权回调监听已意外断开".into()))
            }
        }
    }
}
