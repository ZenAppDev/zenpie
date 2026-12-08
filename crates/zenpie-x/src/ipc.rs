//! 本机 IPC 与单实例（01-architecture.md §2.2「本机 IPC / 单实例」）。
//!
//! - Unix：`<runtime>/zenpied.sock`，权限 `0600`，所在目录 `0700`；
//! - Windows：命名管道 `\\.\pipe\zenpied-<目录摘要>`，`FIRST_PIPE_INSTANCE` 抢占单实例、拒绝远程客户端。
//!
//! 协议：一次连接一个请求，请求与响应各为一行 UTF-8 JSON（以 `\n` 结尾）。
//! 绑定成功即持有单实例：已有实例在监听时 [`IpcServer::bind`] 返回 `AddrInUse`。

use std::future::Future;
use std::io;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

/// 单条消息上限：1 MiB。
pub const MAX_MESSAGE: usize = 1 << 20;

/// IPC 端点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(windows)]
    name: String,
}

impl Endpoint {
    /// 某个运行期目录对应的默认 `zenpied` 端点（每个实例一个）。
    pub fn for_runtime(runtime: &Path) -> Self {
        Self::for_named(runtime, "zenpied")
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
                        "已有 zenpied 实例在运行",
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
                        io::Error::new(io::ErrorKind::AddrInUse, "已有 zenpied 实例在运行")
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
                        let (stream, _) = accepted?;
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
                        connected?;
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

/// 发送一个请求并等待响应。没有实例在监听时返回 `NotFound` / `ConnectionRefused`。
pub async fn call(endpoint: &Endpoint, request: &[u8]) -> io::Result<Vec<u8>> {
    #[cfg(unix)]
    {
        let stream = tokio::net::UnixStream::connect(&endpoint.path).await?;
        let (r, mut w) = stream.into_split();
        write_line(&mut w, request).await?;
        read_line(r).await
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        let client = loop {
            match ClientOptions::new().open(&endpoint.name) {
                Ok(c) => break c,
                // ERROR_PIPE_BUSY：服务端正在为上一个连接创建新实例
                Err(e) if e.raw_os_error() == Some(231) => {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                Err(e) => return Err(e),
            }
        };
        let (r, mut w) = tokio::io::split(client);
        write_line(&mut w, request).await?;
        read_line(r).await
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
}
