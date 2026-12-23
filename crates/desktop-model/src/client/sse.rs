use tokio::sync::mpsc;
use zenpie_api::{ADMIN_HEADER, Event, paths};

use super::ws::WsConnectError;
use super::{AdminClient, ClientError, http_err};

impl AdminClient {
    pub async fn events(&self) -> Result<EventStream, ClientError> {
        match self.ws.subscribe_events().await {
            Ok(rx) => return Ok(EventStream::Ws(rx)),
            Err(WsConnectError::Fallback) => {}
            Err(WsConnectError::Auth(e)) | Err(WsConnectError::Transport(e)) => return Err(e),
        }
        let resp = self
            .http
            .get(format!("{}{}", self.base, paths::EVENTS))
            .header(ADMIN_HEADER, &self.admin_key)
            .header("accept", "text/event-stream")
            .send()
            .await
            .map_err(|e| http_err(&e))?;
        if !resp.status().is_success() {
            return Err(ClientError::Api {
                status: resp.status().as_u16(),
                code: "events_failed".into(),
                message: "无法订阅事件流".into(),
            });
        }
        Ok(EventStream::Sse {
            resp,
            buf: Vec::new(),
        })
    }
}

#[derive(Debug)]
pub enum EventStream {
    Ws(mpsc::UnboundedReceiver<Result<Event, ClientError>>),
    Sse {
        resp: reqwest::Response,
        buf: Vec<u8>,
    },
}

impl EventStream {
    pub async fn next(&mut self) -> Option<Result<Event, ClientError>> {
        match self {
            EventStream::Ws(rx) => rx.recv().await,
            EventStream::Sse { resp, buf } => loop {
                if let Some(pos) = find_frame_end(buf) {
                    let ev = parse_frame(&buf[..pos]);
                    let mut skip = pos;
                    while buf.get(skip).is_some_and(|b| *b == b'\n' || *b == b'\r') {
                        skip += 1;
                    }
                    buf.drain(..skip);
                    if let Some(ev) = ev {
                        return Some(ev);
                    }
                    continue;
                }
                match tokio::time::timeout(std::time::Duration::from_secs(45), resp.chunk()).await {
                    Ok(Ok(Some(chunk))) => buf.extend_from_slice(&chunk),
                    Ok(Ok(None)) => return None,
                    Ok(Err(e)) => return Some(Err(http_err(&e))),
                    Err(_) => {
                        return Some(Err(ClientError::Http(
                            "实时事件流心跳超时，正在自动重连".into(),
                        )));
                    }
                }
            },
        }
    }
}

fn find_frame_end(buf: &[u8]) -> Option<usize> {
    let lf = buf.windows(2).position(|w| w == b"\n\n");
    let crlf = buf.windows(4).position(|w| w == b"\r\n\r\n");
    [lf, crlf].into_iter().flatten().min()
}

fn parse_frame(frame: &[u8]) -> Option<Result<Event, ClientError>> {
    let text = String::from_utf8_lossy(frame);
    let mut lines = text
        .lines()
        .filter_map(|l| l.strip_prefix("data:").map(str::trim_start));
    let first = lines.next()?;
    let parsed = match lines.next() {
        None => zenpie_x::json::from_str::<Event>(first),
        Some(second) => {
            let mut combined = String::with_capacity(first.len() + 1 + second.len());
            combined.push_str(first);
            combined.push('\n');
            combined.push_str(second);
            for line in lines {
                combined.push('\n');
                combined.push_str(line);
            }
            zenpie_x::json::from_str::<Event>(&combined)
        }
    };
    Some(parsed.map_err(|e| ClientError::Decode(e.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_frames() {
        let f = b"event: config.changed\ndata: {\"event\":\"config.changed\",\"revision\":3,\"data\":{}}";
        let ev = parse_frame(f).expect("frame").expect("event");
        assert_eq!(ev.revision, 3);
        assert!(parse_frame(b": keep-alive").is_none());
        assert_eq!(find_frame_end(b"a\n\nb"), Some(1));
        assert_eq!(find_frame_end(b"a\r\n\r\nb\n\nc"), Some(1));
        assert_eq!(find_frame_end(b"a\n\nb\r\n\r\nc"), Some(1));
    }
}
