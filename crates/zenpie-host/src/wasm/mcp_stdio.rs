//! 受 `capabilities.mcp_stdio` 控制的协议无关 stdio JSON 行交换原语。
//!
//! 每次调用启动一个短生命周期子进程，按调用方提供的 `steps` 顺序向 stdin 写入单行 JSON，
//! 并在需要响应的步骤从 stdout 匹配对应 `expect_id` 的 JSON 行：
//! - 不内置任何上层协议握手（如 MCP `initialize` 等均由插件侧驱动）；
//! - 不经过 shell；拒绝控制字符与 `..` 路径穿越；
//! - 清空继承环境并仅透传最小 OS/运行时白名单（严禁继承 `ZENPIE_*` 等宿主密钥），再叠加显式 `env`；
//! - 正常结束关闭 stdin 后等待 100ms 优雅退出，超时/取消或未退出时异步/后台强制清理整棵进程树并回收子进程。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Component, Path};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

use crate::bus::{ErrorCode, PluginError};

const STDIO_TIMEOUT_MS: u64 = 30_000;
const GRACEFUL_EXIT_WAIT: Duration = Duration::from_millis(100);
const REAP_WAIT: Duration = Duration::from_secs(2);
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ARGS: usize = 128;
const MAX_ENV: usize = 64;
const MAX_STEPS: usize = 16;
const MAX_ENV_NAME_BYTES: usize = 128;
const MAX_TEXT_BYTES: usize = 16 * 1024;

/// 仅透传运行本地运行时（`node`/`npx`/`python`/`uvx`/`cargo` 等）所需的最小无敏感环境变量白名单。
/// 严禁继承 `ZENPIE_*` 或任意宿主 API/云凭据。
const SAFE_INHERITED_ENV: &[&str] = &[
    "PATH",
    "PATHEXT",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "TEMP",
    "TMP",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "TZ",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMDATA",
    "OS",
    "PROCESSOR_ARCHITECTURE",
    "NUMBER_OF_PROCESSORS",
    "NVM_DIR",
    "NVM_HOME",
    "NVM_SYMLINK",
    "FNM_DIR",
    "VOLTA_HOME",
    "BUN_INSTALL",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "UV_CACHE_DIR",
    "NPM_CONFIG_CACHE",
    "PNPM_HOME",
    "GOPATH",
    "PYENV_ROOT",
    "HOMEBREW_PREFIX",
];

/// 单步 stdio JSON 行交换：向 stdin 写入一个 JSON 对象，并可选等待匹配 `expect_id` 的响应行。
#[derive(Clone, Deserialize)]
struct StdioStep {
    write: Value,
    #[serde(default)]
    expect_id: Option<Value>,
}

/// 插件请求宿主执行的一次协议无关 stdio 步骤交换。
#[derive(Clone, Deserialize)]
pub(crate) struct StdioRequest {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    steps: Vec<StdioStep>,
}

impl fmt::Debug for StdioRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let env_keys: Vec<&str> = self.env.keys().map(String::as_str).collect();
        f.debug_struct("StdioRequest")
            .field("command", &self.command)
            .field("args_len", &self.args.len())
            .field("env_keys", &env_keys)
            .field("steps_len", &self.steps.len())
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

impl StdioRequest {
    pub(crate) fn parse(value: &Value) -> Result<Self, PluginError> {
        let mut req: Self = serde_json::from_value(value.clone())
            .map_err(|e| PluginError::invalid_input(format!("stdio 请求无效：{e}")))?;
        req.command = req.command.trim().to_string();
        req.validate()?;
        Ok(req)
    }

    fn effective_timeout(&self) -> Duration {
        let ms = self
            .timeout_ms
            .map_or(STDIO_TIMEOUT_MS, |v| v.min(STDIO_TIMEOUT_MS));
        Duration::from_millis(ms)
    }

    fn validate(&self) -> Result<(), PluginError> {
        if self.command.is_empty()
            || self.command.len() > 4096
            || self.command.chars().any(char::is_control)
            || Path::new(&self.command)
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(PluginError::invalid_input(
                "stdio command 为空、过长、包含控制字符或 `..` 路径穿越",
            ));
        }
        let is_windows_batch = is_batch_command(&self.command);
        if self.args.len() > MAX_ARGS
            || self.args.iter().any(|a| {
                a.len() > MAX_TEXT_BYTES
                    || a.contains('\0')
                    || (is_windows_batch && a.contains(['\r', '\n']))
            })
        {
            return Err(PluginError::invalid_input(
                "stdio args 数量、长度或字符无效",
            ));
        }
        if self.env.len() > MAX_ENV {
            return Err(PluginError::invalid_input("stdio env 数量超过上限"));
        }
        let mut seen_env = BTreeSet::new();
        for (name, value) in &self.env {
            if !valid_env_name(name) || value.len() > MAX_TEXT_BYTES || value.contains('\0') {
                return Err(PluginError::invalid_input("stdio env 名称、长度或字符无效"));
            }
            if !seen_env.insert(name.to_ascii_lowercase()) {
                return Err(PluginError::invalid_input(
                    "stdio env 存在大小写冲突的重复变量名",
                ));
            }
        }
        if self.timeout_ms == Some(0) {
            return Err(PluginError::invalid_input("stdio timeout_ms 必须大于 0"));
        }
        if self.steps.is_empty() || self.steps.len() > MAX_STEPS {
            return Err(PluginError::invalid_input("stdio steps 必须为 1–16 步"));
        }
        for step in &self.steps {
            if !step.write.is_object() {
                return Err(PluginError::invalid_input(
                    "stdio step.write 必须是 JSON 对象",
                ));
            }
            if let Some(id) = &step.expect_id
                && !(id.is_i64() || id.is_u64() || id.is_string())
            {
                return Err(PluginError::invalid_input(
                    "stdio step.expect_id 必须是整数或字符串",
                ));
            }
        }
        Ok(())
    }
}

fn is_batch_command(command: &str) -> bool {
    Path::new(command)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd"))
}

fn valid_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= MAX_ENV_NAME_BYTES
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_safe_inherited_env(name: &str) -> bool {
    if cfg!(windows) {
        SAFE_INHERITED_ENV
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(name))
    } else {
        SAFE_INHERITED_ENV.contains(&name)
    }
}

fn redact_env_values(message: &str, env: &BTreeMap<String, String>) -> String {
    let mut out = message.to_string();
    for secret in env.values() {
        if secret.len() >= 4 && out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), "••••");
        }
    }
    out
}

pub(crate) async fn call(req: StdioRequest) -> Result<Value, PluginError> {
    let budget = req.effective_timeout();
    let env_for_redact = req.env.clone();
    match timeout(budget, call_inner(req)).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(mut err)) => {
            err.message = redact_env_values(&err.message, &env_for_redact);
            Err(err)
        }
        Err(_) => Err(PluginError::new(
            ErrorCode::Timeout,
            format!("stdio 子进程调用超过 {}ms", budget.as_millis()),
        )),
    }
}

struct ChildGuard {
    child: Option<Child>,
    pid: Option<u32>,
    armed: bool,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        let pid = child.id();
        Self {
            child: Some(child),
            pid,
            armed: true,
        }
    }

    async fn shutdown(mut self, stdin: Option<ChildStdin>, graceful: bool) {
        drop(stdin);
        let Some(mut child) = self.child.take() else {
            self.armed = false;
            return;
        };
        if graceful && matches!(timeout(GRACEFUL_EXIT_WAIT, child.wait()).await, Ok(Ok(_))) {
            self.armed = false;
            return;
        }
        self.armed = false;
        if let Some(pid) = self.pid {
            let _ = tokio::task::spawn_blocking(move || {
                zenpie_x::process::force_terminate_process_group(pid);
            })
            .await;
        }
        let _ = child.start_kill();
        let _ = timeout(REAP_WAIT, child.wait()).await;
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let child = self.child.take();
        // 超时或 Future 取消时不可在 tokio worker 线程同步阻塞等待进程树清理；
        // 先按进程组/进程树（Windows taskkill /T）递归强杀，再杀父句柄，避免先杀父进程导致孙子进程脱管泄漏。
        if let Some(pid) = self.pid {
            let spawn = std::thread::Builder::new()
                .name("zenpie-stdio-reap".into())
                .spawn(move || {
                    zenpie_x::process::force_terminate_process_group(pid);
                    if let Some(mut c) = child {
                        let _ = c.start_kill();
                        let _ = c.try_wait();
                    }
                });
            if spawn.is_err() {
                zenpie_x::process::force_terminate_process_group(pid);
            }
        } else if let Some(mut c) = child {
            let _ = c.start_kill();
            let _ = c.try_wait();
        }
    }
}

async fn call_inner(req: StdioRequest) -> Result<Value, PluginError> {
    let mut command = Command::new(&req.command);
    command.env_clear();
    for (key, value) in std::env::vars_os() {
        if key.to_str().is_some_and(is_safe_inherited_env) {
            command.env(key, value);
        }
    }
    command
        .args(&req.args)
        .envs(&req.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    zenpie_x::process::configure_tokio_no_window(&mut command);
    let mut guard = ChildGuard::new(
        command
            .spawn()
            .map_err(|e| PluginError::internal(format!("启动 stdio 子进程失败：{e}")))?,
    );
    let mut stdin = guard
        .child
        .as_mut()
        .and_then(|c| c.stdin.take())
        .ok_or_else(|| PluginError::internal("stdio 子进程 stdin 不可用"))?;
    let mut reader = LineReader::new(
        guard
            .child
            .as_mut()
            .and_then(|c| c.stdout.take())
            .ok_or_else(|| PluginError::internal("stdio 子进程 stdout 不可用"))?,
    );

    let outcome = run_steps(&mut reader, &mut stdin, &req.steps).await;
    guard.shutdown(Some(stdin), outcome.is_ok()).await;
    outcome
}

async fn run_steps(
    reader: &mut LineReader,
    stdin: &mut ChildStdin,
    steps: &[StdioStep],
) -> Result<Value, PluginError> {
    let mut responses = Vec::new();
    for step in steps {
        write_frame(stdin, &step.write).await?;
        if let Some(expected_id) = &step.expect_id {
            let response = read_response(reader, stdin, expected_id).await?;
            responses.push(response);
        }
    }
    Ok(json!({ "responses": responses }))
}

async fn write_frame(stdin: &mut ChildStdin, value: &Value) -> Result<(), PluginError> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|e| PluginError::internal(format!("编码 stdio JSON 行失败：{e}")))?;
    bytes.push(b'\n');
    stdin
        .write_all(&bytes)
        .await
        .map_err(|e| PluginError::internal(format!("写入 stdio 子进程失败：{e}")))?;
    stdin
        .flush()
        .await
        .map_err(|e| PluginError::internal(format!("刷新 stdio 子进程失败：{e}")))
}

struct LineReader {
    stdout: ChildStdout,
    buf: Vec<u8>,
    /// 堆分配的 16 KiB 读缓冲，避免进入 async 状态机帧（消除 ~16 KiB future 栈膨胀）。
    chunk: Box<[u8]>,
}

impl LineReader {
    fn new(stdout: ChildStdout) -> Self {
        Self {
            stdout,
            buf: Vec::with_capacity(16 * 1024),
            chunk: vec![0u8; 16 * 1024].into_boxed_slice(),
        }
    }

    async fn next_json(&mut self) -> Result<Value, PluginError> {
        loop {
            if let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
                let mut end = pos;
                if end > 0 && self.buf[end - 1] == b'\r' {
                    end -= 1;
                }
                let trimmed = self.buf[..end].trim_ascii_start();
                if trimmed.is_empty() || trimmed.first() != Some(&b'{') {
                    self.buf.drain(..=pos);
                    continue;
                }
                let parsed = serde_json::from_slice(trimmed)
                    .map_err(|e| PluginError::internal(format!("stdio 子进程返回非 JSON 行：{e}")));
                self.buf.drain(..=pos);
                return parsed;
            }
            if self.buf.len() >= MAX_LINE_BYTES {
                return Err(PluginError::internal("stdio 子进程单行响应超过 8 MiB"));
            }
            let n = self
                .stdout
                .read(&mut self.chunk)
                .await
                .map_err(|e| PluginError::internal(format!("读取 stdio 子进程失败：{e}")))?;
            if n == 0 {
                return Err(PluginError::internal("stdio 子进程在响应前退出"));
            }
            self.buf.extend_from_slice(&self.chunk[..n]);
        }
    }
}

async fn read_response(
    reader: &mut LineReader,
    stdin: &mut ChildStdin,
    expected_id: &Value,
) -> Result<Value, PluginError> {
    loop {
        let value = reader.next_json().await?;
        if value.get("id") == Some(expected_id) {
            return Ok(value);
        }
        if value.get("method").is_some()
            && let Some(id) = value.get("id")
            && !id.is_null()
        {
            write_frame(
                stdin,
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32601,
                        "message": "Method not supported by stdio bridge"
                    }
                }),
            )
            .await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdio_fixture() {
        if std::env::var("ZENPIE_STDIO_FIXTURE").as_deref() != Ok("1") {
            return;
        }
        use std::io::{BufRead, Write};
        let stdin = std::io::stdin();
        let mut stdout = std::io::stdout();
        let mut saw_notice = false;
        let mut saw_server_req_rejection = false;
        for line in stdin.lock().lines() {
            let line = line.expect("fixture stdin");
            let msg: Value = serde_json::from_str(&line).expect("fixture message");
            if msg.get("error").is_some() && msg.get("id") == Some(&json!("srv-1")) {
                saw_server_req_rejection = msg["error"]["code"] == -32601;
                continue;
            }
            let Some(id) = msg.get("id").cloned() else {
                if msg.get("op").and_then(Value::as_str) == Some("notice") {
                    saw_notice = true;
                }
                continue;
            };
            match msg.get("op").and_then(Value::as_str).unwrap_or_default() {
                "hang" => {
                    std::thread::sleep(Duration::from_secs(30));
                    return;
                }
                "bad_json_with_secret" => {
                    let secret = std::env::var("FIXTURE_TOKEN").unwrap_or_default();
                    writeln!(stdout, "{{not valid json {secret}").expect("fixture bad json");
                    stdout.flush().expect("fixture flush");
                    std::process::exit(0);
                }
                "handshake" => {
                    // 先发一条服务端反向请求，验证桥接会自动回 -32601 而不阻塞。
                    writeln!(
                        stdout,
                        "{}",
                        json!({"jsonrpc": "2.0", "id": "srv-1", "method": "ping"})
                    )
                    .expect("server req");
                    stdout.flush().expect("flush server req");
                    let reply = json!({"jsonrpc": "2.0", "id": id, "result": {"ready": true}});
                    writeln!(stdout, "{reply}").expect("handshake reply");
                    stdout.flush().expect("flush handshake");
                }
                "echo_env" => {
                    let reply = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "token": std::env::var("FIXTURE_TOKEN").unwrap_or_default(),
                            "leaked_master": std::env::var("ZENPIE_MASTER_KEY").ok(),
                            "leaked_cargo_pkg": std::env::var("CARGO_PKG_NAME").ok(),
                            "saw_notice": saw_notice,
                            "saw_server_req_rejection": saw_server_req_rejection,
                        }
                    });
                    writeln!(stdout, "{reply}").expect("echo reply");
                    stdout.flush().expect("flush echo");
                    std::process::exit(0);
                }
                _ => {
                    let reply = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "unknown"}});
                    writeln!(stdout, "{reply}").expect("unknown reply");
                    stdout.flush().expect("flush unknown");
                }
            }
        }
    }

    fn fixture_request(steps: Vec<StdioStep>, timeout_ms: Option<u64>) -> StdioRequest {
        StdioRequest {
            command: std::env::current_exe()
                .expect("current test binary")
                .to_string_lossy()
                .into_owned(),
            args: vec![
                "--exact".into(),
                "wasm::mcp_stdio::tests::stdio_fixture".into(),
                "--nocapture".into(),
            ],
            env: BTreeMap::from([
                ("ZENPIE_STDIO_FIXTURE".into(), "1".into()),
                ("FIXTURE_TOKEN".into(), "env-visible-secret".into()),
            ]),
            timeout_ms,
            steps,
        }
    }

    #[tokio::test]
    async fn stdio_steps_exchange_messages_and_isolate_parent_env() {
        let req = fixture_request(
            vec![
                StdioStep {
                    write: json!({"id": 0, "op": "handshake"}),
                    expect_id: Some(json!(0)),
                },
                StdioStep {
                    write: json!({"op": "notice"}),
                    expect_id: None,
                },
                StdioStep {
                    write: json!({"id": "call-1", "op": "echo_env"}),
                    expect_id: Some(json!("call-1")),
                },
            ],
            None,
        );
        let debug = format!("{req:?}");
        assert!(
            !debug.contains("env-visible-secret"),
            "Debug 输出不得泄露 env 明文：{debug}"
        );
        let result = call(req).await.expect("stdio step exchange");
        let responses = result["responses"].as_array().expect("responses array");
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0]["id"], 0);
        assert_eq!(responses[0]["result"]["ready"], true);
        assert_eq!(responses[1]["id"], "call-1");
        assert_eq!(responses[1]["result"]["token"], "env-visible-secret");
        assert_eq!(responses[1]["result"]["saw_notice"], true);
        assert_eq!(responses[1]["result"]["saw_server_req_rejection"], true);
        assert!(
            responses[1]["result"]["leaked_master"].is_null(),
            "不得继承 ZENPIE_MASTER_KEY"
        );
        assert!(
            responses[1]["result"]["leaked_cargo_pkg"].is_null(),
            "env_clear 后不得继承非白名单父进程环境变量"
        );
    }

    #[tokio::test]
    async fn stdio_steps_redact_secrets_in_errors_and_enforce_timeout() {
        let err = call(fixture_request(
            vec![StdioStep {
                write: json!({"id": 1, "op": "bad_json_with_secret"}),
                expect_id: Some(json!(1)),
            }],
            None,
        ))
        .await
        .expect_err("malformed json line");
        assert!(
            !err.message.contains("env-visible-secret"),
            "错误信息不得泄露 env 明文：{}",
            err.message
        );
        assert_eq!(
            redact_env_values(
                "leak env-visible-secret here",
                &BTreeMap::from([("FIXTURE_TOKEN".into(), "env-visible-secret".into())])
            ),
            "leak •••• here"
        );

        let timeout_err = call(fixture_request(
            vec![StdioStep {
                write: json!({"id": 1, "op": "hang"}),
                expect_id: Some(json!(1)),
            }],
            Some(250),
        ))
        .await
        .expect_err("must timeout");
        assert_eq!(timeout_err.code, ErrorCode::Timeout);
    }

    #[test]
    fn stdio_request_validation_rejects_invalid_steps_traversal_controls_and_env() {
        let step_ok = json!([{"write": {"id": 0}, "expect_id": 0}]);
        let with_cmd = |command: &str| {
            json!({
                "command": command,
                "args": [],
                "env": {},
                "steps": step_ok,
            })
        };
        assert!(StdioRequest::parse(&with_cmd("../bin/tool")).is_err());
        assert!(StdioRequest::parse(&with_cmd("foo\nbar")).is_err());
        assert!(StdioRequest::parse(&with_cmd("   ")).is_err());
        assert!(
            StdioRequest::parse(&json!({
                "command": "tool.cmd",
                "args": ["ok\nwhoami"],
                "steps": step_ok,
            }))
            .is_err()
        );
        let long_name = "A".repeat(129);
        assert!(
            StdioRequest::parse(&json!({
                "command": "tool",
                "env": { long_name: "v" },
                "steps": step_ok,
            }))
            .is_err()
        );
        assert!(
            StdioRequest::parse(&json!({
                "command": "tool",
                "env": { "TOKEN": "a", "token": "b" },
                "steps": step_ok,
            }))
            .is_err()
        );
        assert!(
            StdioRequest::parse(&json!({
                "command": "tool",
                "timeout_ms": 0,
                "steps": step_ok,
            }))
            .is_err()
        );
        // steps 边界：空数组、超 16 步、非对象 write、非整数/字符串 expect_id 均拒绝
        assert!(
            StdioRequest::parse(&json!({"command": "tool", "steps": []})).is_err(),
            "empty steps"
        );
        let too_many: Vec<Value> = (0..17).map(|i| json!({"write": {"id": i}})).collect();
        assert!(
            StdioRequest::parse(&json!({"command": "tool", "steps": too_many})).is_err(),
            ">16 steps"
        );
        assert!(
            StdioRequest::parse(&json!({"command": "tool", "steps": [{"write": "not-obj"}]}))
                .is_err(),
            "non-object write"
        );
        assert!(
            StdioRequest::parse(&json!({
                "command": "tool",
                "steps": [{"write": {"id": 1}, "expect_id": true}]
            }))
            .is_err(),
            "bool expect_id"
        );
        assert!(
            StdioRequest::parse(&json!({
                "command": "tool",
                "steps": [{"write": {"id": 1}, "expect_id": 1.5}]
            }))
            .is_err(),
            "float expect_id"
        );

        let valid = StdioRequest::parse(&json!({
            "command": "  computer-use  ",
            "timeout_ms": 999_999,
            "steps": [
                {"write": {"id": 0}, "expect_id": 0},
                {"write": {"note": true}},
                {"write": {"id": "s1"}, "expect_id": "s1"}
            ]
        }))
        .expect("valid request");
        assert_eq!(valid.command, "computer-use");
        assert_eq!(valid.steps.len(), 3);
        assert_eq!(valid.effective_timeout(), Duration::from_millis(30_000));
    }
}
