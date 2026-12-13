//! `http-send` 的真实传输：纯 Rust `reqwest`（[`zenpie_core::net`]）。
//!
//! 响应体由后台任务逐块泵进 [`Body::Channel`]：插件原样转交句柄时，字节直接从 `reqwest` 流到下游，
//! 不进 Wasm 线性内存（03-plugin-abi.md 的「设计原则」一节：大块数据走句柄直通）。

use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use bytes::Bytes;

use super::body::Body;
use super::services::{HttpTransport, InboundResponse, OutboundRequest};
use crate::bus::{BoxFuture, ErrorCode, PluginError};

/// 基于 `reqwest::Client` 的传输（支持经 [`ArcSwap`] 无锁热替换客户端，无需重启守护进程）。
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    client: Arc<ArcSwap<reqwest::Client>>,
    default_timeout: Duration,
}

impl ReqwestTransport {
    /// 用已配置好的客户端构造（见 [`zenpie_core::net::http_client`]）。
    pub fn new(client: reqwest::Client) -> Self {
        Self {
            client: Arc::new(ArcSwap::from_pointee(client)),
            default_timeout: Duration::from_secs(60),
        }
    }

    /// 按 [`zenpie_core::net::NetConfig`] 构造。
    pub fn from_config(
        config: &zenpie_core::net::NetConfig,
    ) -> Result<Self, zenpie_core::net::NetError> {
        zenpie_core::net::http_client(config).map(Self::new)
    }

    /// 原子热替换底层 `reqwest::Client`（如更新 `~/.zenpie/config/network.toml` 代理配置后立即生效）。
    pub fn swap_client(&self, client: reqwest::Client) {
        self.client.store(Arc::new(client));
    }

    /// 读取当前活跃的 `reqwest::Client` 快照。
    pub fn client(&self) -> Arc<reqwest::Client> {
        self.client.load_full()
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
    // reqwest 的错误信息不含请求头与请求体，不会泄露凭据。
    PluginError::new(code, format!("上游请求失败：{e}"))
}

impl HttpTransport for ReqwestTransport {
    fn send(
        &self,
        req: OutboundRequest,
    ) -> BoxFuture<'static, Result<InboundResponse, PluginError>> {
        let client = self.client.load_full();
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
                // M0：请求体先收齐再发（控制面请求体都很小）；流式上传随 M1 数据面落地。
                builder = builder.body(body.collect().await?);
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
                    match resp.chunk().await {
                        Ok(Some(chunk)) => {
                            if tx.send(Ok::<Bytes, PluginError>(chunk)).await.is_err() {
                                return; // 下游已放弃：丢掉 resp 即断开上游
                            }
                        }
                        Ok(None) => return,
                        Err(e) => {
                            let _ = tx.send(Err(map_err(&e))).await;
                            return;
                        }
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
