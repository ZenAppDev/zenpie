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

type ProxyClientPool = Vec<(ProxyPoolKey, Arc<zenpie_x::http::Client>)>;

#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    client: Arc<ArcSwap<zenpie_x::http::Client>>,
    base_config: Arc<ArcSwap<zenpie_core::net::NetConfig>>,
    filter_dangerous_dns: bool,
    pool: Arc<RwLock<ProxyClientPool>>,
    default_timeout: Duration,
}

impl ReqwestTransport {
    pub fn new(client: zenpie_x::http::Client) -> Self {
        Self::with_client_and_config(client, zenpie_core::net::NetConfig::default(), false)
    }

    pub fn with_client_and_config(
        client: zenpie_x::http::Client,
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

    pub fn swap_client(&self, client: zenpie_x::http::Client) {
        self.client.store(Arc::new(client));
        self.pool
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    pub fn swap_network_config(
        &self,
        config: zenpie_core::net::NetConfig,
        client: zenpie_x::http::Client,
    ) {
        self.base_config.store(Arc::new(config));
        self.client.store(Arc::new(client));
        self.pool
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    pub fn client(&self) -> Arc<zenpie_x::http::Client> {
        self.client.load_full()
    }

    pub fn client_for_proxy(
        &self,
        resolved: &zenpie_x::proxy::ResolvedProxy,
    ) -> Result<Arc<zenpie_x::http::Client>, PluginError> {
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

fn map_err(e: &zenpie_x::http::HttpError) -> PluginError {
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
            let method =
                zenpie_x::http::HttpMethod::from_bytes(req.method.as_bytes()).map_err(|_| {
                    PluginError::invalid_input(format!("HTTP 方法 `{}` 不合法", req.method))
                })?;
            let mut builder = client.request(method, &req.url).timeout(timeout);
            for (name, value) in &req.headers {
                builder = builder.header(name.as_str(), value.as_slice());
            }
            if let Some(body) = req.body {
                let max_bytes = zenpie_abi::core::MAX_MESSAGE_BYTES;
                match body {
                    Body::Bytes(q) if q.is_empty() => {}
                    Body::Bytes(mut q) if q.len() == 1 => {
                        if let Some(single) = q.pop_front() {
                            if single.len() > max_bytes {
                                return Err(PluginError::new(
                                    ErrorCode::QuotaExhausted,
                                    format!("请求体超过上限 {max_bytes} 字节"),
                                ));
                            }
                            builder = builder.body(single);
                        }
                    }
                    Body::Bytes(q) => {
                        let total: usize = q
                            .iter()
                            .fold(0usize, |acc, chunk| acc.saturating_add(chunk.len()));
                        if total > max_bytes {
                            return Err(PluginError::new(
                                ErrorCode::QuotaExhausted,
                                format!("请求体超过上限 {max_bytes} 字节"),
                            ));
                        }
                        let mut merged = Vec::with_capacity(total);
                        for chunk in q {
                            merged.extend_from_slice(&chunk);
                        }
                        builder = builder.body(merged);
                    }
                    other => {
                        builder = builder.body(other.collect_limited(max_bytes).await?);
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

    #[tokio::test]
    async fn f3_reqwest_transport_rejects_oversized_streaming_request_body() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .await;
            }
        });

        let (tx, body) = Body::channel(4);
        let producer = tokio::spawn(async move {
            let chunk = Bytes::from(vec![b'a'; 1024 * 1024]);
            for _ in 0..17 {
                if tx.send(Ok(chunk.clone())).await.is_err() {
                    break;
                }
            }
        });

        let tls =
            zenpie_x::tls::shared_client_config(zenpie_x::tls::RootPolicy::Empty).expect("tls");
        let client = zenpie_x::http::Client::builder()
            .use_preconfigured_tls(tls)
            .no_proxy()
            .build()
            .expect("client");
        let transport = ReqwestTransport::new(client);
        let res = transport
            .send(OutboundRequest {
                method: "POST".into(),
                url: format!("http://{addr}/upload"),
                headers: Vec::new(),
                body: Some(body),
                timeout: Some(Duration::from_secs(5)),
                proxy_override: None,
            })
            .await;

        producer.abort();
        server.abort();
        let err = res.expect_err("17 MiB streaming request body must be rejected before buffering");
        assert_eq!(err.code, ErrorCode::QuotaExhausted);
    }
}
