//! Layer B（`daemon`）：拉起真实 `zenpie` 二进制的网关子进程（docs/architecture/05-e2e-testing.md 的「五层测试」一节）。
//!
//! - 隔离：每个场景独立 `ZENPIE_HOME`（`TempDir`），注入测试 `ZENPIE_MASTER_KEY` / `ZENPIE_ADMIN_KEY` 与
//!   `ZENPIE_NO_UPDATE=1`，双平面绑定 `127.0.0.1:0` 随机端口；
//! - 就绪：读取 `serve` 打印的 `{"event":"ready",...}` 行拿到实际端口；
//! - 回收：`Drop` 时先请求优雅停机，超时再强杀。

use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::Value;
use zenpie_desktop::client::AdminClient;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// 编译（一次）并返回某个工作区二进制的路径。
pub fn workspace_bin(package: &str, bin: &str) -> PathBuf {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = Command::new(cargo)
        .current_dir(workspace_root())
        .args(["build", "-p", package, "--bin", bin])
        .status()
        .expect("无法运行 cargo build");
    assert!(status.success(), "编译 {bin} 失败");
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| workspace_root().join("target"), PathBuf::from);
    target
        .join("debug")
        .join(format!("{bin}{}", std::env::consts::EXE_SUFFIX))
}

/// `zenpie` 统一二进制路径。
pub fn zenpie_bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| workspace_bin("zenpie", "zenpie"))
}

/// 测试主密钥（64 位十六进制）。
pub const TEST_MASTER_KEY: &str =
    "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
/// 测试引导管理 Key。
pub const TEST_ADMIN_KEY: &str = "zpa_e2e_bootstrap_admin_key_for_tests_only";

/// 一个运行中的 `zenpie serve` 网关进程。
#[derive(Debug)]
pub struct Daemon {
    home: PathBuf,
    child: Option<Child>,
    /// 推理面地址。
    pub inference: SocketAddr,
    /// 管理面地址。
    pub admin: SocketAddr,
}

/// 启动选项。
#[derive(Debug, Clone)]
pub struct DaemonOptions {
    /// 主密钥。
    pub master_key: String,
    /// 引导管理 Key。
    pub admin_key: Option<String>,
    /// 额外参数。
    pub extra_args: Vec<String>,
}

impl Default for DaemonOptions {
    fn default() -> Self {
        Self {
            master_key: TEST_MASTER_KEY.into(),
            admin_key: Some(TEST_ADMIN_KEY.into()),
            extra_args: vec!["--dev-allow-private-network".into()],
        }
    }
}

/// 以选项启动，返回进程输出（用于断言启动失败场景）。
pub fn spawn_raw(home: &Path, opts: &DaemonOptions) -> Child {
    let mut cmd = Command::new(zenpie_bin());
    cmd.arg("--home")
        .arg(home)
        .args([
            "serve",
            "--inference-addr",
            "127.0.0.1:0",
            "--admin-addr",
            "127.0.0.1:0",
        ])
        .args(&opts.extra_args)
        .env("ZENPIE_MASTER_KEY", &opts.master_key)
        .env("ZENPIE_NO_UPDATE", "1")
        .env("ZENPIE_LOG", "warn")
        // 本机 Fake 服务一律直连，不受开发机 / CI 代理环境变量影响
        .env("NO_PROXY", "localhost,127.0.0.1")
        .env("no_proxy", "localhost,127.0.0.1")
        .env_remove("ZENPIE_HOME")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match &opts.admin_key {
        Some(k) => cmd.env("ZENPIE_ADMIN_KEY", k),
        None => cmd.env_remove("ZENPIE_ADMIN_KEY"),
    };
    cmd.spawn().expect("启动 zenpie serve")
}

impl Daemon {
    /// 在 `home` 启动并等待就绪。
    pub fn start(home: &Path, opts: &DaemonOptions) -> Self {
        let mut child = spawn_raw(home, opts);
        let stdout = child.stdout.take().expect("stdout");
        let mut lines = BufReader::new(stdout).lines();
        let ready: Value = loop {
            match lines.next() {
                Some(Ok(line)) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&line)
                        && v["event"] == "ready"
                    {
                        break v;
                    }
                }
                _ => {
                    let out = child.wait_with_output().expect("wait");
                    panic!(
                        "zenpie serve 未就绪：{}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
            }
        };
        // 继续读走 stdout，避免管道写满阻塞子进程
        std::thread::spawn(move || for _ in lines {});
        let addr = |k: &str| {
            ready[k]
                .as_str()
                .and_then(|s| s.parse().ok())
                .expect("地址")
        };
        Self {
            home: home.to_path_buf(),
            child: Some(child),
            inference: addr("inference"),
            admin: addr("admin"),
        }
    }

    /// 实例根目录。
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// 管理面客户端（引导管理 Key）。
    pub fn admin_client(&self) -> AdminClient {
        AdminClient::new(format!("http://{}", self.admin), TEST_ADMIN_KEY).expect("client")
    }

    /// 推理面基础 URL。
    pub fn inference_url(&self) -> String {
        format!("http://{}", self.inference)
    }

    /// 直接调用本实例的本机安全 IPC，返回 `{"ok": ...}` 的载荷或 `{"err": ...}` 错误说明。
    pub async fn ipc_call(&self, req: &Value) -> Result<Value, String> {
        let dirs = zenpie_x::dirs::Dirs::under(&self.home);
        let ep = zenpie_x::ipc::Endpoint::for_runtime(&dirs.runtime);
        let raw = zenpie_x::ipc::call(&ep, &serde_json::to_vec(req).expect("ipc req"))
            .await
            .map_err(|e| e.to_string())?;
        let resp: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        if let Some(ok) = resp.get("ok") {
            Ok(ok.clone())
        } else {
            Err(resp
                .get("err")
                .and_then(Value::as_str)
                .unwrap_or("unknown ipc error")
                .to_string())
        }
    }

    /// 开发测试模式下经本机 IPC 推进网关时钟偏移，返回推进后的 `now_ms`。
    pub async fn advance_clock(&self, delta: Duration) -> u64 {
        let ok = self
            .ipc_call(&serde_json::json!({
                "cmd": "dev.advance-clock",
                "ms": delta.as_millis().min(u128::from(u64::MAX)) as u64,
            }))
            .await
            .expect("dev.advance-clock 失败");
        ok["now_ms"].as_u64().expect("now_ms")
    }

    /// 以 CLI 运行 `zenpie --home <home> <args>`（经 IPC 委托）。
    pub fn cli(&self, args: &[&str]) -> (bool, String) {
        let out = Command::new(zenpie_bin())
            .arg("--home")
            .arg(&self.home)
            .args(args)
            .env_remove("ZENPIE_HOME")
            .output()
            .expect("运行 CLI");
        (
            out.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    }

    /// 运行 CLI 并把 stdout 解析为 JSON（stderr 只用于失败信息）。
    pub fn cli_json(&self, args: &[&str]) -> Value {
        let out = Command::new(zenpie_bin())
            .arg("--home")
            .arg(&self.home)
            .args(args)
            .env_remove("ZENPIE_HOME")
            .output()
            .expect("运行 CLI");
        assert!(
            out.status.success(),
            "zenpie {args:?} 失败：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "zenpie {args:?} 输出不是 JSON（{e}）：{}",
                String::from_utf8_lossy(&out.stdout)
            )
        })
    }

    /// 请求优雅停机并等待退出，返回退出码是否为 0。
    pub fn stop(mut self) -> bool {
        let (ok, _) = self.cli(&["stop"]);
        let mut child = self.child.take().expect("child");
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                return ok && status.success();
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// 把插件目录装进实例（`<home>/data/plugins/<id>/`）。
pub fn install_plugin_dir(home: &Path, spec: &crate::PluginSpec) -> PathBuf {
    let dir = home.join("data/plugins").join(&spec.id);
    spec.write_to_dir(&dir);
    dir
}

/// 测试用 HTTP 客户端：纯 Rust TLS、不走代理、不跟随重定向。
pub fn http_client() -> reqwest::Client {
    zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        native_roots: false,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("client")
}
