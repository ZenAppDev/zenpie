use std::fmt;

#[derive(Debug)]
pub enum BoundedReadError {
    TooLarge { limit: usize },
    Http(reqwest::Error),
}

impl fmt::Display for BoundedReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { limit } => write!(f, "响应体超过大小上限 {limit} 字节"),
            Self::Http(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for BoundedReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::TooLarge { .. } => None,
            Self::Http(e) => Some(e),
        }
    }
}

/// Streams a `reqwest::Response` into memory up to `max_bytes`, failing early on `Content-Length`
/// or as soon as received chunks exceed `max_bytes`.
pub async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, BoundedReadError> {
    if resp.content_length().is_some_and(|n| n > max_bytes as u64) {
        return Err(BoundedReadError::TooLarge { limit: max_bytes });
    }
    let initial_cap = resp
        .content_length()
        .and_then(|n| usize::try_from(n).ok())
        .map_or(0, |n| n.min(max_bytes).min(64 * 1024));
    let mut out = Vec::with_capacity(initial_cap);
    while let Some(chunk) = resp.chunk().await.map_err(BoundedReadError::Http)? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(BoundedReadError::TooLarge { limit: max_bytes });
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Streams at most `max_bytes` from `resp` for diagnostics/error snippets, stopping cleanly once
/// `max_bytes` are read without failing on oversized bodies.
pub async fn read_bounded_prefix(mut resp: reqwest::Response, max_bytes: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(max_bytes.min(4096));
    while out.len() < max_bytes {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                let take = (max_bytes - out.len()).min(chunk.len());
                out.extend_from_slice(&chunk[..take]);
                if take < chunk.len() {
                    break;
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn test_client() -> reqwest::Client {
        let tls = crate::tls::client_config_with_options(false, false, &[], false).expect("tls");
        reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .no_proxy()
            .build()
            .expect("client")
    }

    #[tokio::test]
    async fn read_bounded_bytes_enforces_limit_for_chunked_and_content_length() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                if let Ok((mut sock, _)) = listener.accept().await {
                    let mut req = [0u8; 512];
                    let n = sock.read(&mut req).await.unwrap_or(0);
                    let req_str = String::from_utf8_lossy(&req[..n]);
                    if req_str.starts_with("GET /ok ") {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello")
                            .await;
                    } else if req_str.starts_with("GET /chunked ") {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n123456\r\n6\r\n789012\r\n0\r\n\r\n",
                            )
                            .await;
                    } else {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n12345678901234567890",
                            )
                            .await;
                    }
                }
            }
        });

        let client = test_client();

        let resp_ok = client
            .get(format!("http://{addr}/ok"))
            .send()
            .await
            .expect("ok send");
        assert_eq!(
            read_bounded_bytes(resp_ok, 10).await.expect("fits"),
            b"hello"
        );

        let resp_chunked = client
            .get(format!("http://{addr}/chunked"))
            .send()
            .await
            .expect("chunked send");
        assert!(matches!(
            read_bounded_bytes(resp_chunked, 10).await,
            Err(BoundedReadError::TooLarge { limit: 10 })
        ));

        let resp_cl = client
            .get(format!("http://{addr}/cl"))
            .send()
            .await
            .expect("cl send");
        assert!(matches!(
            read_bounded_bytes(resp_cl, 10).await,
            Err(BoundedReadError::TooLarge { limit: 10 })
        ));

        server.abort();
    }
}
