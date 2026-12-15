//! 本机 IPC 与单实例（docs/architecture/01-architecture.md 的「本地服务、桌面端与远程服务器」一节）。
//!
//! - Unix：`<runtime>/zenpie.sock`，权限 `0600`，所在目录 `0700`；
//! - Windows：命名管道 `\\.\pipe\zenpie-<目录摘要>`，`FIRST_PIPE_INSTANCE` 抢占单实例、拒绝远程客户端。
//!
//! 协议：一次连接一个请求，请求与响应各为一行 UTF-8 JSON（以 `\n` 结尾）。
//! 绑定成功即持有单实例：已有实例在监听时 [`IpcServer::bind`] 返回 `AddrInUse`。

use std::future::Future;
use std::io;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

/// 单条消息上限：1 MiB。
pub const MAX_MESSAGE: usize = 1 << 20;

/// `v0.0.6` 及更早版本本地服务使用的历史 IPC 端点名（供升级排空兼容探测）。
pub const LEGACY_RUNTIME_ENDPOINT_NAME: &str = "zenpied";

/// Windows 命名管道返回 `ERROR_PIPE_BUSY (231)` 时的默认连接等待上限，防止对未服务/卡死管道无限自旋。
pub const DEFAULT_PIPE_OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// IPC 端点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(windows)]
    name: String,
}

impl Endpoint {
    /// 某个运行期目录对应的默认 `zenpie` 端点（每个实例一个）。
    pub fn for_runtime(runtime: &Path) -> Self {
        Self::for_named(runtime, "zenpie")
    }

    /// 某个运行期目录下 `v0.0.6` 及更早版本使用的历史 `zenpied` 端点（仅用于旧进程探测与升级排空）。
    pub fn for_legacy_runtime(runtime: &Path) -> Self {
        Self::for_named(runtime, LEGACY_RUNTIME_ENDPOINT_NAME)
    }

    /// Unix 上若端点套接字文件存在但已无存活监听进程，顺手清理残留文件；Windows 命名管道无需操作。
    pub async fn cleanup_stale_socket(&self) {
        #[cfg(unix)]
        {
            if self.path.exists() && tokio::net::UnixStream::connect(&self.path).await.is_err() {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }

    /// 某个运行期目录下指定名称的命名端点（例如桌面端使用 `"zenpie-desktop"`）。
    pub fn for_named(runtime: &Path, name: &str) -> Self {
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        #[cfg(unix)]
        {
            Self {
                path: runtime.join(format!("{safe}.sock")),
            }
        }
        #[cfg(windows)]
        {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            runtime.hash(&mut h);
            Self {
                name: format!(r"\\.\pipe\{safe}-{:016x}", h.finish()),
            }
        }
    }

    /// 展示用的地址。
    pub fn display(&self) -> String {
        #[cfg(unix)]
        {
            self.path.display().to_string()
        }
        #[cfg(windows)]
        {
            self.name.clone()
        }
    }
}

async fn read_line<R: AsyncRead + Unpin>(r: R) -> io::Result<Vec<u8>> {
    let mut reader = BufReader::new(r);
    let mut buf = Vec::new();
    let n = (&mut reader)
        .take(MAX_MESSAGE as u64 + 1)
        .read_until(b'\n', &mut buf)
        .await?;
    if n > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC 消息超过上限",
        ));
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    }
    Ok(buf)
}

use tokio::io::AsyncReadExt as _;

async fn write_line<W: AsyncWrite + Unpin>(w: &mut W, msg: &[u8]) -> io::Result<()> {
    if msg.contains(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IPC 消息不得包含换行",
        ));
    }
    w.write_all(msg).await?;
    w.write_all(b"\n").await?;
    w.flush().await
}

#[cfg(unix)]
fn is_transient_accept_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::Interrupted
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::TimedOut
    )
}

/// 已绑定的 IPC 服务端（持有单实例）。
#[derive(Debug)]
pub struct IpcServer {
    endpoint: Endpoint,
    #[cfg(unix)]
    listener: tokio::net::UnixListener,
    #[cfg(windows)]
    next: tokio::net::windows::named_pipe::NamedPipeServer,
}

impl IpcServer {
    /// 绑定端点。已有存活实例时返回 `AddrInUse`；Unix 上残留的失效套接字文件会被清理。
    pub async fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if endpoint.path.exists() {
                if tokio::net::UnixStream::connect(&endpoint.path)
                    .await
                    .is_ok()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "已有 zenpie 实例在运行",
                    ));
                }
                std::fs::remove_file(&endpoint.path)?;
            }
            if let Some(dir) = endpoint.path.parent() {
                std::fs::create_dir_all(dir)?;
                crate::dirs::restrict_dir(dir)?;
            }
            let listener = tokio::net::UnixListener::bind(&endpoint.path)?;
            std::fs::set_permissions(&endpoint.path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self {
                endpoint: endpoint.clone(),
                listener,
            })
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;
            let next = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(&endpoint.name)
                .map_err(|e| {
                    if e.raw_os_error() == Some(5) {
                        io::Error::new(io::ErrorKind::AddrInUse, "已有 zenpie 实例在运行")
                    } else {
                        e
                    }
                })?;
            Ok(Self {
                endpoint: endpoint.clone(),
                next,
            })
        }
    }

    /// 端点。
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// 循环处理请求直到 `shutdown` 完成。每个连接独立任务，处理函数收到请求行、返回响应行。
    pub async fn serve<H, Fut>(
        self,
        handler: H,
        shutdown: impl Future<Output = ()>,
    ) -> io::Result<()>
    where
        H: Fn(Vec<u8>) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Vec<u8>> + Send + 'static,
    {
        tokio::pin!(shutdown);
        #[cfg(unix)]
        {
            loop {
                tokio::select! {
                    () = &mut shutdown => break,
                    accepted = self.listener.accept() => {
                        let (stream, _) = match accepted {
                            Ok(pair) => pair,
                            Err(e) if is_transient_accept_error(&e) => {
                                tokio::time::sleep(Duration::from_millis(20)).await;
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        let handler = handler.clone();
                        tokio::spawn(async move {
                            let (r, mut w) = stream.into_split();
                            if let Ok(req) = read_line(r).await {
                                let resp = handler(req).await;
                                let _ = write_line(&mut w, &resp).await;
                            }
                        });
                    }
                }
            }
            let _ = std::fs::remove_file(&self.endpoint.path);
            Ok(())
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;
            let mut server = self.next;
            loop {
                tokio::select! {
                    () = &mut shutdown => break,
                    connected = server.connect() => {
                        if let Err(_err) = connected {
                            // Windows 命名管道上若客户端在 ConnectNamedPipe 完成前断开
                            // （如探测超时或进程退出，触发 ERROR_NO_DATA=232 / ERROR_BROKEN_PIPE=109），
                            // 绝不能终止整个 IPC 服务循环；复位或替换实例并保持单实例占用后继续监听。
                            if server.disconnect().is_err() {
                                server = ServerOptions::new()
                                    .reject_remote_clients(true)
                                    .create(&self.endpoint.name)?;
                            }
                            continue;
                        }
                        let client = server;
                        server = ServerOptions::new()
                            .reject_remote_clients(true)
                            .create(&self.endpoint.name)?;
                        let handler = handler.clone();
                        tokio::spawn(async move {
                            let (r, mut w) = tokio::io::split(client);
                            if let Ok(req) = read_line(r).await {
                                let resp = handler(req).await;
                                let _ = write_line(&mut w, &resp).await;
                            }
                        });
                    }
                }
            }
            Ok(())
        }
    }
}

async fn call_inner(
    endpoint: &Endpoint,
    request: &[u8],
    open_timeout: Duration,
) -> io::Result<Vec<u8>> {
    #[cfg(unix)]
    {
        let _ = open_timeout;
        let stream = tokio::net::UnixStream::connect(&endpoint.path).await?;
        let (r, mut w) = stream.into_split();
        write_line(&mut w, request).await?;
        read_line(r).await
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        let started = tokio::time::Instant::now();
        let client = loop {
            match ClientOptions::new().open(&endpoint.name) {
                Ok(c) => break c,
                // ERROR_PIPE_BUSY：服务端正在为上一个连接创建新实例
                Err(e) if e.raw_os_error() == Some(231) => {
                    if started.elapsed() >= open_timeout {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "IPC 管道繁忙超时"));
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) => return Err(e),
            }
        };
        let (r, mut w) = tokio::io::split(client);
        write_line(&mut w, request).await?;
        read_line(r).await
    }
}

/// 发送一个请求并等待响应。没有实例在监听时返回 `NotFound` / `ConnectionRefused`。
pub async fn call(endpoint: &Endpoint, request: &[u8]) -> io::Result<Vec<u8>> {
    call_inner(endpoint, request, DEFAULT_PIPE_OPEN_TIMEOUT).await
}

/// 发送一个请求并在指定时限内等待响应；超时时返回 `io::ErrorKind::TimedOut`。
pub async fn call_with_timeout(
    endpoint: &Endpoint,
    request: &[u8],
    timeout: Duration,
) -> io::Result<Vec<u8>> {
    match tokio::time::timeout(timeout, call_inner(endpoint, request, timeout)).await {
        Ok(res) => res,
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "IPC 调用超时")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn request_response_and_single_instance() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ep = Endpoint::for_runtime(&tmp.path().join("run"));
        let server = IpcServer::bind(&ep).await.expect("bind");
        let second = IpcServer::bind(&ep).await.expect_err("单实例");
        assert_eq!(second.kind(), io::ErrorKind::AddrInUse);

        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(server.serve(
            |req: Vec<u8>| async move {
                let mut out = b"echo:".to_vec();
                out.extend(req);
                out
            },
            async {
                let _ = rx.await;
            },
        ));
        for i in 0..3 {
            let resp = call(&ep, format!("{{\"n\":{i}}}").as_bytes())
                .await
                .expect("call");
            assert_eq!(resp, format!("echo:{{\"n\":{i}}}").into_bytes());
        }
        assert!(call(&ep, b"a\nb").await.is_err(), "换行必须拒绝");
        let _ = tx.send(());
        task.await.expect("join").expect("serve");
        // 关闭后端点可以重新绑定
        IpcServer::bind(&ep).await.expect("rebind");
    }

    #[tokio::test]
    async fn named_endpoints_do_not_collide_with_daemon() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let run = tmp.path().join("run");
        let daemon_ep = Endpoint::for_runtime(&run);
        let desktop_ep = Endpoint::for_named(&run, "zenpie-desktop");
        assert_ne!(daemon_ep, desktop_ep);
        let _s1 = IpcServer::bind(&daemon_ep).await.expect("bind daemon");
        let _s2 = IpcServer::bind(&desktop_ep).await.expect("bind desktop");
        let dup = IpcServer::bind(&desktop_ep)
            .await
            .expect_err("desktop single instance");
        assert_eq!(dup.kind(), io::ErrorKind::AddrInUse);
    }

    #[tokio::test]
    async fn call_with_timeout_bounds_unserved_and_busy_endpoints() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ep = Endpoint::for_runtime(&tmp.path().join("run"));
        // Bound but intentionally not serving yet (simulates daemon mid-startup or stalled).
        let _server = IpcServer::bind(&ep).await.expect("bind");

        let ep1 = ep.clone();
        let ep2 = ep.clone();
        let (r1, r2) = tokio::join!(
            call_with_timeout(&ep1, br#"{"cmd":"status"}"#, Duration::from_millis(180)),
            call_with_timeout(&ep2, br#"{"cmd":"status"}"#, Duration::from_millis(180)),
        );
        let e1 = r1.expect_err("first call on unserved endpoint must time out");
        let e2 = r2.expect_err("second concurrent call on busy endpoint must time out");
        assert_eq!(e1.kind(), io::ErrorKind::TimedOut);
        assert_eq!(e2.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn transient_client_disconnect_never_kills_ipc_server() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ep = Endpoint::for_runtime(&tmp.path().join("run"));
        let server = IpcServer::bind(&ep).await.expect("bind");

        // Simulate a client probing and disconnecting before `serve()` begins accepting
        // (on Windows this triggers ERROR_NO_DATA=232 on the first ConnectNamedPipe).
        #[cfg(windows)]
        {
            if let Ok(early_client) =
                tokio::net::windows::named_pipe::ClientOptions::new().open(&ep.name)
            {
                drop(early_client);
            }
        }
        #[cfg(unix)]
        {
            if let Ok(early_client) = tokio::net::UnixStream::connect(&ep.path).await {
                drop(early_client);
            }
        }

        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(server.serve(
            |req: Vec<u8>| async move {
                let mut out = b"alive:".to_vec();
                out.extend(req);
                out
            },
            async {
                let _ = rx.await;
            },
        ));

        // First real request after early disconnect must succeed.
        let resp1 = call_with_timeout(&ep, b"ping1", Duration::from_secs(2))
            .await
            .expect("server must survive pre-serve disconnect");
        assert_eq!(resp1, b"alive:ping1");

        // Another client connects and immediately drops mid-serve without sending a line.
        #[cfg(windows)]
        {
            if let Ok(mid_client) =
                tokio::net::windows::named_pipe::ClientOptions::new().open(&ep.name)
            {
                drop(mid_client);
            }
        }
        #[cfg(unix)]
        {
            if let Ok(mid_client) = tokio::net::UnixStream::connect(&ep.path).await {
                drop(mid_client);
            }
        }

        let resp2 = call_with_timeout(&ep, b"ping2", Duration::from_secs(2))
            .await
            .expect("server must survive mid-serve disconnect");
        assert_eq!(resp2, b"alive:ping2");

        let _ = tx.send(());
        task.await.expect("join").expect("serve");
    }
}
