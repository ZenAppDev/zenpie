use std::future::Future;
use std::io;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

pub const MAX_MESSAGE: usize = 1 << 20;

pub const LEGACY_RUNTIME_ENDPOINT_NAME: &str = "zenpied";

pub const DEFAULT_PIPE_OPEN_TIMEOUT: Duration = Duration::from_secs(5);

pub fn take_envelope_response(
    v: &mut serde_json::Value,
) -> Option<Result<serde_json::Value, String>> {
    let map = v.as_object_mut()?;
    if let Some(ok) = map.remove("ok") {
        return Some(Ok(ok));
    }
    if let Some(e) = map.get("err") {
        return Some(Err(e.as_str().unwrap_or("未知错误").to_string()));
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(windows)]
    name: String,
}

impl Endpoint {
    pub fn for_runtime(runtime: &Path) -> Self {
        Self::for_named(runtime, "zenpie")
    }

    pub fn for_legacy_runtime(runtime: &Path) -> Self {
        Self::for_named(runtime, LEGACY_RUNTIME_ENDPOINT_NAME)
    }

    pub async fn cleanup_stale_socket(&self) {
        #[cfg(unix)]
        {
            if self.path.exists() && tokio::net::UnixStream::connect(&self.path).await.is_err() {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }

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

#[derive(Debug)]
pub struct IpcServer {
    endpoint: Endpoint,
    #[cfg(unix)]
    listener: tokio::net::UnixListener,
    #[cfg(windows)]
    next: tokio::net::windows::named_pipe::NamedPipeServer,
}

impl IpcServer {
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

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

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

pub async fn call(endpoint: &Endpoint, request: &[u8]) -> io::Result<Vec<u8>> {
    call_inner(endpoint, request, DEFAULT_PIPE_OPEN_TIMEOUT).await
}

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

pub fn call_blocking(
    endpoint: &Endpoint,
    request: &[u8],
    timeout: Duration,
) -> io::Result<Vec<u8>> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(call_with_timeout(endpoint, request, timeout))
}

pub fn call_blocking_ok(endpoint: &Endpoint, request: &[u8], timeout: Duration) -> bool {
    call_blocking(endpoint, request, timeout).is_ok()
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

        let resp1 = call_with_timeout(&ep, b"ping1", Duration::from_secs(2))
            .await
            .expect("server must survive pre-serve disconnect");
        assert_eq!(resp1, b"alive:ping1");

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
