//! 本地 TLS 服务与代理夹具（E2E-LOADER-006）。
//!
//! 全部监听 `127.0.0.1:0`，零真实网络：
//!
//! - [`TlsServer`]：用 `tests/e2e/fixtures/tls` 的测试 CA 签发的证书，服务端同样走纯 Rust graviola provider；
//! - [`ConnectProxy`]：最小 HTTP `CONNECT` 隧道代理；
//! - [`Socks5Proxy`]：最小 SOCKS5（无认证，支持域名地址类型，对应 `socks5h://`）。
//!
//! 两个代理都记录客户端请求的目标地址，测试据此断言流量确实经过代理。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn tls_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/tls")
}

/// 测试根 CA（PEM）。
pub fn test_ca_pem() -> Vec<u8> {
    std::fs::read(tls_dir().join("ca.pem")).expect("读取测试 CA")
}

async fn read_head(stream: &mut (impl AsyncReadExt + Unpin)) -> std::io::Result<String> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).await? == 0 {
            break;
        }
        buf.push(byte[0]);
        if buf.len() > 64 * 1024 {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// 本地明文 HTTP 服务：对任意请求返回 `plain-ok <path>`。
#[derive(Debug)]
pub struct PlainServer {
    addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl PlainServer {
    /// 启动。
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let head = read_head(&mut tcp).await.unwrap_or_default();
                    let path = head.split_whitespace().nth(1).unwrap_or("/");
                    let body = format!("plain-ok {path}");
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = tcp.write_all(resp.as_bytes()).await;
                    let _ = tcp.shutdown().await;
                });
            }
        });
        Self { addr, task }
    }

    /// `http://localhost:<port><path>`，用于覆盖域名解析到回环地址的真实链路。
    pub fn url(&self, path: &str) -> String {
        format!("http://localhost:{}{path}", self.addr.port())
    }
}

impl Drop for PlainServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 本地 HTTPS 服务：对任意请求返回 `tls-ok <path>`；`/redirect` 返回指向私有地址的 302。
#[derive(Debug)]
pub struct TlsServer {
    addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

/// 测试 CA 签发的 `localhost` 服务端 TLS（纯 Rust graviola，只协商 HTTP/1.1）。
pub fn tls_acceptor() -> tokio_rustls::TlsAcceptor {
    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_file_iter(tls_dir().join("server.pem"))
            .expect("server.pem")
            .collect::<Result<_, _>>()
            .expect("证书");
    let key =
        PrivateKeyDer::from_pem_file(tls_dir().join("server.key.pem")).expect("server.key.pem");
    let provider = Arc::new(rustls_graviola::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("协议版本")
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .expect("服务端证书");
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    tokio_rustls::TlsAcceptor::from(Arc::new(config))
}

/// 测试 CA 文件路径（写进被测网关的 `net.extra_roots`）。
pub fn test_ca_path() -> PathBuf {
    tls_dir().join("ca.pem")
}

impl TlsServer {
    /// 启动。
    pub async fn start() -> Self {
        let acceptor = tls_acceptor();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let head = read_head(&mut tls).await.unwrap_or_default();
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let resp = if path == "/redirect" {
                        // 302 到私有地址：客户端若自动跟随就构成 SSRF
                        "HTTP/1.1 302 Found\r\nlocation: https://10.0.0.1/admin\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string()
                    } else {
                        let body = format!("tls-ok {path}");
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    };
                    let _ = tls.write_all(resp.as_bytes()).await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        Self { addr, task }
    }

    /// 端口。
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// `https://localhost:<port><path>`。
    pub fn url(&self, path: &str) -> String {
        format!("https://localhost:{}{path}", self.port())
    }
}

impl Drop for TlsServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn tunnel(mut client: TcpStream, target: &str) {
    let Ok(mut upstream) = TcpStream::connect(target).await else {
        return;
    };
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
}

/// 最小 HTTP `CONNECT` 代理。
#[derive(Debug)]
pub struct ConnectProxy {
    addr: SocketAddr,
    targets: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl ConnectProxy {
    /// 启动。
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let targets = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&targets);
        let task = tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                let seen = Arc::clone(&seen);
                tokio::spawn(async move {
                    let head = read_head(&mut tcp).await.unwrap_or_default();
                    let mut parts = head.split_whitespace();
                    if parts.next() != Some("CONNECT") {
                        let _ = tcp
                            .write_all(b"HTTP/1.1 405 Method Not Allowed\r\n\r\n")
                            .await;
                        return;
                    }
                    let target = parts.next().unwrap_or_default().to_string();
                    seen.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(target.clone());
                    // 目标主机名一律解析到本机，避免依赖系统 resolver
                    let port = target.rsplit(':').next().unwrap_or("443");
                    if tcp
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .await
                        .is_ok()
                    {
                        tunnel(tcp, &format!("127.0.0.1:{port}")).await;
                    }
                });
            }
        });
        Self {
            addr,
            targets,
            task,
        }
    }

    /// `http://127.0.0.1:<port>`。
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// 客户端请求过的 `CONNECT` 目标。
    pub fn targets(&self) -> Vec<String> {
        self.targets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for ConnectProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 最小 SOCKS5 代理（无认证）。
#[derive(Debug)]
pub struct Socks5Proxy {
    addr: SocketAddr,
    targets: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

async fn socks_handshake(tcp: &mut TcpStream) -> std::io::Result<String> {
    let mut head = [0u8; 2];
    tcp.read_exact(&mut head).await?;
    let mut methods = vec![0u8; head[1] as usize];
    tcp.read_exact(&mut methods).await?;
    tcp.write_all(&[5, 0]).await?;
    let mut req = [0u8; 4];
    tcp.read_exact(&mut req).await?;
    let host = match req[3] {
        1 => {
            let mut ip = [0u8; 4];
            tcp.read_exact(&mut ip).await?;
            std::net::Ipv4Addr::from(ip).to_string()
        }
        3 => {
            let mut len = [0u8; 1];
            tcp.read_exact(&mut len).await?;
            let mut name = vec![0u8; len[0] as usize];
            tcp.read_exact(&mut name).await?;
            String::from_utf8_lossy(&name).into_owned()
        }
        _ => return Err(std::io::Error::other("不支持的地址类型")),
    };
    let mut port = [0u8; 2];
    tcp.read_exact(&mut port).await?;
    let port = u16::from_be_bytes(port);
    tcp.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    Ok(format!("{host}:{port}"))
}

impl Socks5Proxy {
    /// 启动。
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let targets = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&targets);
        let task = tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                let seen = Arc::clone(&seen);
                tokio::spawn(async move {
                    let Ok(target) = socks_handshake(&mut tcp).await else {
                        return;
                    };
                    seen.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(target.clone());
                    let port = target.rsplit(':').next().unwrap_or("443").to_string();
                    tunnel(tcp, &format!("127.0.0.1:{port}")).await;
                });
            }
        });
        Self {
            addr,
            targets,
            task,
        }
    }

    /// `socks5h://127.0.0.1:<port>`（域名由代理解析）。
    pub fn url(&self) -> String {
        format!("socks5h://{}", self.addr)
    }

    /// 客户端请求过的目标。
    pub fn targets(&self) -> Vec<String> {
        self.targets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for Socks5Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}
