//! `daemonctl`：桌面端托管本机 `zenpied`（01-architecture.md §2.1、04-cicd-ota.md §5.5）。
//!
//! ```text
//! start() ──IPC status──▶ 已在运行：接管（不另起进程）
//!            │
//!            └─ 未运行：spawn `zenpied serve`，读 `{"event":"ready"}` 行等待就绪
//!                 │
//!                 ▼
//!   管理 Key：`<data>/desktop-admin.key` 仍有效则复用；缺失或失效时经本机 IPC 签发
//!   （IPC 只有同一用户能连，是本机信任根；桌面端从不需要用户手抄管理 Key）
//! stop() ──IPC stop──▶ 网关排空后退出（OTA 替换前必须先调用）
//! ```
//!
//! 纯 Rust、无 GUI 依赖，可在 e2e 中无头驱动。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use zenpie_client::AdminClient;
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::Endpoint;

/// 桌面端管理 Key 文件（`<data>` 下，权限 0600）。
pub const ADMIN_KEY_FILE: &str = "desktop-admin.key";

/// daemonctl 失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DaemonError {
    /// 无法启动 `zenpied`。
    #[error("无法启动 zenpied：{0}")]
    Spawn(String),
    /// `zenpied` 未在时限内就绪。
    #[error("zenpied 未就绪：{0}")]
    NotReady(String),
    /// IPC 失败。
    #[error("本机 IPC 失败：{0}")]
    Ipc(String),
    /// 管理 API 失败。
    #[error("管理 API 失败：{0}")]
    Api(String),
    /// IO。
    #[error("IO 失败：{0}")]
    Io(String),
}

fn io(e: impl std::fmt::Display) -> DaemonError {
    DaemonError::Io(e.to_string())
}

/// 启动选项。
#[derive(Debug, Clone)]
pub struct DaemonOptions {
    /// `zenpied` 可执行文件。
    pub bin: PathBuf,
    /// 实例根目录（等价于 `--home`）；`None` 用平台标准目录。
    pub home: Option<PathBuf>,
    /// 推理面监听地址。
    pub inference_addr: String,
    /// 管理面监听地址。
    pub admin_addr: String,
    /// 额外 `serve` 参数。
    pub extra_args: Vec<String>,
    /// 额外环境变量。
    pub env: Vec<(String, String)>,
    /// 就绪等待上限。
    pub ready_timeout: Duration,
    /// 桌面端退出（drop）时是否强杀自己拉起的网关。默认否：正常路径先 `stop()` 排空。
    pub kill_on_drop: bool,
}

impl DaemonOptions {
    /// 默认端口 3625 / 3626。
    pub fn new(bin: impl Into<PathBuf>) -> Self {
        Self {
            bin: bin.into(),
            home: None,
            inference_addr: format!("127.0.0.1:{}", zenpie_api::DEFAULT_INFERENCE_PORT),
            admin_addr: format!("127.0.0.1:{}", zenpie_api::DEFAULT_ADMIN_PORT),
            extra_args: Vec::new(),
            env: Vec::new(),
            ready_timeout: Duration::from_secs(20),
            kill_on_drop: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeyFile {
    id: String,
    secret: String,
}

fn dirs_of(home: Option<&Path>) -> Result<Dirs, DaemonError> {
    match home {
        Some(h) => Ok(Dirs::under(h)),
        None => {
            let dirs = Dirs::resolve(None).map_err(io)?;
            let _ = dirs.migrate_legacy_if_needed(None);
            Ok(dirs)
        }
    }
}

async fn ipc(endpoint: &Endpoint, req: Value) -> Result<Value, DaemonError> {
    let bytes = serde_json::to_vec(&req).map_err(io)?;
    let raw = zenpie_x::ipc::call(endpoint, &bytes)
        .await
        .map_err(|e| DaemonError::Ipc(format!("{}：{e}", endpoint.display())))?;
    let v: Value = serde_json::from_slice(&raw).map_err(|e| DaemonError::Ipc(e.to_string()))?;
    match (v.get("ok"), v.get("err")) {
        (Some(ok), _) => Ok(ok.clone()),
        (_, Some(e)) => Err(DaemonError::Ipc(
            e.as_str().unwrap_or("未知错误").to_string(),
        )),
        _ => Err(DaemonError::Ipc("响应格式错误".into())),
    }
}

fn log_tail(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}

fn open_boot_log(logs_dir: &Path) -> Result<(PathBuf, std::fs::File), DaemonError> {
    std::fs::create_dir_all(logs_dir).map_err(io)?;
    let log_path = logs_dir.join("zenpied-boot.log");
    // 每次拉起守护进程时截断 pre-tracing 引导日志，避免长期运行无限增长
    // （运行期诊断日志已由 zenpied 写入按日滚动的 `zenpied-runtime.YYYY-MM-DD.log`）。
    let log = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&log_path)
        .map_err(io)?;
    Ok((log_path, log))
}

async fn spawn(opts: &DaemonOptions, dirs: &Dirs) -> Result<Child, DaemonError> {
    let (log_path, log) = open_boot_log(&dirs.logs)?;
    let mut cmd = Command::new(&opts.bin);
    // Windows 上桌面端为 GUI 子系统，拉起控制台形态的 zenpied 必须带 CREATE_NO_WINDOW，
    // 否则系统会弹出常驻黑色控制台窗口（01-architecture.md §2.2）。
    zenpie_x::process::configure_tokio_no_window(&mut cmd);
    if let Some(h) = &opts.home {
        cmd.arg("--home").arg(h).env_remove("ZENPIE_HOME");
    }
    cmd.args([
        "serve",
        "--inference-addr",
        &opts.inference_addr,
        "--admin-addr",
        &opts.admin_addr,
    ])
    .args(&opts.extra_args)
    // 桌面端经 IPC 自行签发管理 Key，不吃环境里的引导 Key
    .env_remove("ZENPIE_ADMIN_KEY")
    .envs(opts.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::from(log))
    .kill_on_drop(opts.kill_on_drop);
    let mut child = cmd
        .spawn()
        .map_err(|e| DaemonError::Spawn(format!("{}：{e}", opts.bin.display())))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| DaemonError::Spawn("拿不到 stdout".into()))?;
    let mut lines = BufReader::new(stdout).lines();
    let ready = tokio::time::timeout(opts.ready_timeout, async {
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&line)
                        && v["event"] == "ready"
                    {
                        return true;
                    }
                }
                _ => return false,
            }
        }
    })
    .await;
    if ready == Ok(true) {
        // 继续读走 stdout，避免管道写满阻塞网关
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        Ok(child)
    } else {
        let _ = child.start_kill();
        Err(DaemonError::NotReady(log_tail(&log_path)))
    }
}

/// 一个被托管（或接管）的本机网关。
#[derive(Debug)]
pub struct DaemonCtl {
    dirs: Dirs,
    endpoint: Endpoint,
    child: Option<Child>,
    admin: AdminClient,
    inference: String,
    attached: bool,
}

impl DaemonCtl {
    /// 与当前可执行文件同目录的 `zenpied`（桌面套件同版本双二进制，04 §4）。
    pub fn sibling_binary() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let p = exe
            .parent()?
            .join(format!("zenpied{}", std::env::consts::EXE_SUFFIX));
        p.is_file().then_some(p)
    }

    /// 某个实例的网关是否在运行（经 IPC 探测）。
    pub async fn probe(home: Option<&Path>) -> bool {
        match dirs_of(home) {
            Ok(d) => ipc(&Endpoint::for_runtime(&d.runtime), json!({"cmd": "status"}))
                .await
                .is_ok(),
            Err(_) => false,
        }
    }

    /// 接管运行中的网关，或拉起一个新的；随后确保桌面端持有有效的管理 Key。
    pub async fn start(opts: &DaemonOptions) -> Result<Self, DaemonError> {
        let dirs = dirs_of(opts.home.as_deref())?;
        let endpoint = Endpoint::for_runtime(&dirs.runtime);
        let (child, attached) = if ipc(&endpoint, json!({"cmd": "status"})).await.is_ok() {
            (None, true)
        } else {
            (Some(spawn(opts, &dirs).await?), false)
        };
        let status = ipc(&endpoint, json!({"cmd": "status"})).await?;
        let addr = |k: &str| {
            status[k]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| DaemonError::Ipc(format!("status 缺少 {k}")))
        };
        let admin_base = format!("http://{}", addr("admin_addr")?);
        let inference = format!("http://{}", addr("inference_addr")?);
        let admin = Self::admin_client(&dirs, &endpoint, &admin_base).await?;
        Ok(Self {
            dirs,
            endpoint,
            child,
            admin,
            inference,
            attached,
        })
    }

    async fn admin_client(
        dirs: &Dirs,
        endpoint: &Endpoint,
        base: &str,
    ) -> Result<AdminClient, DaemonError> {
        let path = dirs.data.join(ADMIN_KEY_FILE);
        let stored: Option<KeyFile> = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(k) = &stored {
            let client =
                AdminClient::new(base, &k.secret).map_err(|e| DaemonError::Api(e.to_string()))?;
            if client.status().await.is_ok() {
                return Ok(client);
            }
        }
        // 缺失或已失效（例如用户在别处撤销了它）：经本机 IPC 重新签发
        let issued = ipc(
            endpoint,
            json!({"cmd": "admin-key.add", "label": "desktop"}),
        )
        .await?;
        let key: KeyFile =
            serde_json::from_value(issued).map_err(|e| DaemonError::Ipc(e.to_string()))?;
        zenpie_x::atomic_write(&path, &serde_json::to_vec(&key).map_err(io)?).map_err(io)?;
        let _ = zenpie_x::dirs::restrict_file(&path);
        AdminClient::new(base, &key.secret).map_err(|e| DaemonError::Api(e.to_string()))
    }

    /// 管理面客户端。
    pub fn admin(&self) -> &AdminClient {
        &self.admin
    }

    /// 推理面基础地址。
    pub fn inference_url(&self) -> &str {
        &self.inference
    }

    /// 是否接管的是已在运行的网关（而不是本次拉起的）。
    pub fn attached(&self) -> bool {
        self.attached
    }

    /// 实例目录。
    pub fn dirs(&self) -> &Dirs {
        &self.dirs
    }

    /// 网关是否仍在响应 IPC。
    pub async fn is_running(&self) -> bool {
        ipc(&self.endpoint, json!({"cmd": "status"})).await.is_ok()
    }

    /// 让网关排空退出并等待（OTA 双二进制替换前调用）。
    pub async fn stop(mut self) -> Result<(), DaemonError> {
        ipc(&self.endpoint, json!({"cmd": "stop"})).await?;
        let deadline = Duration::from_secs(15);
        if let Some(mut child) = self.child.take() {
            return match tokio::time::timeout(deadline, child.wait()).await {
                Ok(Ok(s)) if s.success() => Ok(()),
                Ok(Ok(s)) => Err(DaemonError::Spawn(format!("zenpied 退出码 {s}"))),
                _ => {
                    let _ = child.start_kill();
                    Err(DaemonError::NotReady("排空超时，已强制结束".into()))
                }
            };
        }
        let started = tokio::time::Instant::now();
        while ipc(&self.endpoint, json!({"cmd": "status"})).await.is_ok() {
            if started.elapsed() > deadline {
                return Err(DaemonError::NotReady("排空超时".into()));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::open_boot_log;

    #[test]
    fn boot_log_truncates_previous_run_output() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let logs_dir = tmp.path().join("logs");

        let (path, mut first) = open_boot_log(&logs_dir).expect("open first boot log");
        writeln!(first, "stale boot error from previous session").expect("write first");
        drop(first);

        let (path2, mut second) = open_boot_log(&logs_dir).expect("open second boot log");
        assert_eq!(path, path2);
        writeln!(second, "fresh boot line").expect("write second");
        drop(second);

        let content = std::fs::read_to_string(&path).expect("read boot log");
        assert_eq!(content.trim(), "fresh boot line");
    }
}
