use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use arc_swap::ArcSwap;
use bytes::Bytes;

use super::body::Body;
use super::services::{HttpTransport, InboundResponse, OutboundRequest};
use crate::bus::{BoxFuture, ErrorCode, PluginError};

const MAX_POOLED_PROXY_CLIENTS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ProxyPoolKey {
    mode: zenpie_x::proxy::ProxyMode,
    http: Option<String>,
    https: Option<String>,
    all: Option<String>,
    no_proxy: Option<String>,
}

impl From<&zenpie_x::proxy::ResolvedProxy> for ProxyPoolKey {
    fn from(resolved: &zenpie_x::proxy::ResolvedProxy) -> Self {
        Self {
            mode: resolved.mode,
            http: resolved.http.clone(),
            https: resolved.https.clone(),
            all: resolved.all.clone(),
            no_proxy: resolved.no_proxy.clone(),
        }
    }
}

impl ProxyPoolKey {
    fn matches(&self, resolved: &zenpie_x::proxy::ResolvedProxy) -> bool {
        self.mode == resolved.mode
            && self.http == resolved.http
            && self.https == resolved.https
            && self.all == resolved.all
            && self.no_proxy == resolved.no_proxy
    }
}

type ProxyClientPool = Vec<(ProxyPoolKey, Arc<reqwest::Client>)>;

#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    client: Arc<ArcSwap<reqwest::Client>>,
    base_config: Arc<ArcSwap<zenpie_core::net::NetConfig>>,
    filter_dangerous_dns: bool,
    pool: Arc<RwLock<ProxyClientPool>>,
    default_timeout: Duration,
}

impl ReqwestTransport {
    pub fn new(client: reqwest::Client) -> Self {
        Self::with_client_and_config(client, zenpie_core::net::NetConfig::default(), false)
    }

    pub fn with_client_and_config(
        client: reqwest::Client,
        config: zenpie_core::net::NetConfig,
        filter_dangerous_dns: bool,
    ) -> Self {
        Self {
            client: Arc::new(ArcSwap::from_pointee(client)),
            base_config: Arc::new(ArcSwap::from_pointee(config)),
            filter_dangerous_dns,
            pool: Arc::new(RwLock::new(Vec::new())),
            default_timeout: Duration::from_secs(60),
        }
    }

    pub fn from_config(
        config: &zenpie_core::net::NetConfig,
    ) -> Result<Self, zenpie_core::net::NetError> {
        let client = zenpie_core::net::http_client(config)?;
        Ok(Self::with_client_and_config(client, config.clone(), false))
    }

    pub fn from_plugin_config(
        config: &zenpie_core::net::NetConfig,
        filter_dangerous_dns: bool,
    ) -> Result<Self, zenpie_core::net::NetError> {
        let client = zenpie_core::net::plugin_http_client(config, filter_dangerous_dns)?;
        Ok(Self::with_client_and_config(
            client,
            config.clone(),
            filter_dangerous_dns,
        ))
    }

    pub fn swap_client(&self, client: reqwest::Client) {
        self.client.store(Arc::new(client));
        self.pool
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    pub fn swap_network_config(
        &self,
        config: zenpie_core::net::NetConfig,
        client: reqwest::Client,
    ) {
        self.base_config.store(Arc::new(config));
        self.client.store(Arc::new(client));
        self.pool
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    pub fn client(&self) -> Arc<reqwest::Client> {
        self.client.load_full()
    }

    pub fn pooled_client_count(&self) -> usize {
        self.pool
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub fn purge_idle_clients(&self) {
        self.pool
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    pub fn client_for_proxy(
        &self,
        resolved: &zenpie_x::proxy::ResolvedProxy,
    ) -> Result<Arc<reqwest::Client>, PluginError> {
        if let Some((_, hit)) = self
            .pool
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(k, _)| k.matches(resolved))
        {
            return Ok(Arc::clone(hit));
        }
        let key = ProxyPoolKey::from(resolved);
        let mut cfg = (**self.base_config.load()).clone();
        cfg.no_proxy = resolved.is_direct();
        cfg.resolved_proxy = Some(resolved.clone());
        let built = Arc::new(
            zenpie_core::net::plugin_http_client(&cfg, self.filter_dangerous_dns).map_err(|e| {
                PluginError::new(
                    ErrorCode::Internal,
                    format!("构建作用域代理客户端失败：{e}"),
                )
            })?,
        );
        let mut pool = self.pool.write().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, existing)) = pool.iter().find(|(k, _)| *k == key) {
            return Ok(Arc::clone(existing));
        }
        if pool.len() >= MAX_POOLED_PROXY_CLIENTS {
            pool.remove(0);
        }
        pool.push((key, Arc::clone(&built)));
        Ok(built)
    }
}

fn map_err(e: &reqwest::Error) -> PluginError {
    let code = if e.is_timeout() {
        ErrorCode::Timeout
    } else if e.is_connect() {
        ErrorCode::DeviceUnavailable
    } else {
        ErrorCode::Internal
    };
    PluginError::new(code, format!("上游请求失败：{e}"))
}

impl HttpTransport for ReqwestTransport {
    fn send(
        &self,
        req: OutboundRequest,
    ) -> BoxFuture<'static, Result<InboundResponse, PluginError>> {
        let client = match &req.proxy_override {
            Some(resolved) => match self.client_for_proxy(resolved) {
                Ok(c) => c,
                Err(err) => return Box::pin(async move { Err(err) }),
            },
            None => self.client.load_full(),
        };
        let timeout = req.timeout.unwrap_or(self.default_timeout);
        Box::pin(async move {
            let method = reqwest::Method::from_bytes(req.method.as_bytes()).map_err(|_| {
                PluginError::invalid_input(format!("HTTP 方法 `{}` 不合法", req.method))
            })?;
            let mut builder = client.request(method, &req.url).timeout(timeout);
            for (name, value) in &req.headers {
                builder = builder.header(name.as_str(), value.as_slice());
            }
            if let Some(body) = req.body {
                match body {
                    Body::Bytes(q) if q.is_empty() => {}
                    Body::Bytes(mut q) if q.len() == 1 => {
                        if let Some(single) = q.pop_front() {
                            builder = builder.body(single);
                        }
                    }
                    Body::Bytes(q) => {
                        let total: usize = q.iter().map(Bytes::len).sum();
                        let mut merged = Vec::with_capacity(total);
                        for chunk in q {
                            merged.extend_from_slice(&chunk);
                        }
                        builder = builder.body(merged);
                    }
                    other => {
                        builder = builder.body(other.collect().await?);
                    }
                }
            }
            let mut resp = builder.send().await.map_err(|e| map_err(&e))?;
            let status = resp.status().as_u16();
            let headers = resp
                .headers()
                .iter()
                .map(|(n, v)| (n.as_str().to_string(), v.as_bytes().to_vec()))
                .collect();
            let (tx, body) = Body::channel(super::body::PIPE_CAPACITY);
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        () = tx.closed() => return,
                        chunk = resp.chunk() => match chunk {
                            Ok(Some(chunk)) => {
                                if tx.send(Ok::<Bytes, PluginError>(chunk)).await.is_err() {
                                    return;
                                }
                            }
                            Ok(None) => return,
                            Err(e) => {
                                let _ = tx.send(Err(map_err(&e))).await;
                                return;
                            }
                        },
                    }
                }
            });
            Ok(InboundResponse {
                status,
                headers,
                body,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn dropping_response_body_cancels_stalled_upstream_stream_immediately() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await;
            sock.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n")
                .await
                .expect("write headers");
            sock.flush().await.expect("flush");
            let mut drain = [0u8; 64];
            loop {
                match sock.read(&mut drain).await {
                    Ok(0) | Err(_) => {
                        let _ = closed_tx.send(());
                        return;
                    }
                    Ok(_) => {}
                }
            }
        });

        let net = zenpie_core::net::NetConfig {
            no_proxy: true,
            native_roots: false,
            ..zenpie_core::net::NetConfig::default()
        };
        let client = zenpie_core::net::http_client(&net).expect("client");
        let transport = ReqwestTransport::new(client);
        let mut resp = transport
            .send(OutboundRequest {
                method: "GET".into(),
                url: format!("http://{addr}/stream"),
                headers: Vec::new(),
                body: None,
                timeout: Some(Duration::from_secs(30)),
                proxy_override: None,
            })
            .await
            .expect("send");
        assert_eq!(resp.status, 200);
        let first = resp
            .body
            .next_chunk()
            .await
            .expect("chunk")
            .expect("ok chunk");
        assert_eq!(&first[..], b"hi");

        drop(resp);

        tokio::time::timeout(Duration::from_secs(2), closed_rx)
            .await
            .expect("upstream socket must close promptly after body drop")
            .expect("closed signal");
        server.abort();
    }
}
