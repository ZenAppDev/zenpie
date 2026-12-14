//! 管理面 SSE 事件流订阅与帧解析。

use zenpie_api::{ADMIN_HEADER, Event, paths};

use super::{AdminClient, ClientError, build_http, http_err};

impl AdminClient {
    /// 订阅事件流（SSE）。
    pub async fn events(&self) -> Result<EventStream, ClientError> {
        let resp = build_http(None)?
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
        Ok(EventStream {
            resp,
            buf: Vec::new(),
        })
    }
}

/// SSE 事件流。
#[derive(Debug)]
pub struct EventStream {
    resp: reqwest::Response,
    buf: Vec<u8>,
}

impl EventStream {
    /// 下一条事件；连接结束返回 `None`。
    pub async fn next(&mut self) -> Option<Result<Event, ClientError>> {
        loop {
            if let Some(pos) = find_frame_end(&self.buf) {
                let frame: Vec<u8> = self.buf.drain(..pos).collect();
                while self.buf.first().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                    self.buf.remove(0);
                }
                if let Some(ev) = parse_frame(&frame) {
                    return Some(ev);
                }
                continue;
            }
            match self.resp.chunk().await {
                Ok(Some(chunk)) => self.buf.extend_from_slice(&chunk),
                Ok(None) => return None,
                Err(e) => return Some(Err(http_err(&e))),
            }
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
    let data: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("data:").map(str::trim_start))
        .collect();
    if data.is_empty() {
        return None;
    }
    Some(
        serde_json::from_str::<Event>(&data.join("\n"))
            .map_err(|e| ClientError::Decode(e.to_string())),
    )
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
