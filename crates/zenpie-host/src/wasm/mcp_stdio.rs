use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fmt;
#[cfg(windows)]
use std::path::PathBuf;
use std::path::{Component, Path};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

use crate::bus::{ErrorCode, PluginError};

const DEFAULT_CALL_TIMEOUT_MS: u64 = 30_000;
const DEFAULT_STARTUP_TIMEOUT_MS: u64 = 120_000;
const MAX_STDIO_TIMEOUT_MS: u64 = 300_000;
const GRACEFUL_EXIT_WAIT: Duration = Duration::from_millis(100);
const REAP_WAIT: Duration = Duration::from_secs(2);
const IDLE_SESSION_TTL: Duration = Duration::from_secs(120);
const REAPER_INTERVAL: Duration = Duration::from_secs(30);
const MAX_POOLED_SESSIONS: usize = 16;
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
const MAX_STDERR_TAIL_BYTES: usize = 4096;
const MAX_ARGS: usize = 128;
const MAX_ENV: usize = 64;
const MAX_STEPS: usize = 16;
const MAX_ENV_NAME_BYTES: usize = 128;
const MAX_TEXT_BYTES: usize = 16 * 1024;

const SAFE_INHERITED_ENV: &str = "\
PATH PATHEXT HOME USER LOGNAME SHELL TMPDIR TEMP TMP \
XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME XDG_RUNTIME_DIR \
LANG LC_ALL LC_CTYPE TERM TZ SSL_CERT_FILE SSL_CERT_DIR NODE_EXTRA_CA_CERTS \
HTTP_PROXY HTTPS_PROXY NO_PROXY ALL_PROXY http_proxy https_proxy no_proxy all_proxy \
SYSTEMROOT SYSTEMDRIVE WINDIR COMSPEC USERPROFILE HOMEDRIVE HOMEPATH \
APPDATA LOCALAPPDATA PROGRAMFILES PROGRAMFILES(X86) COMMONPROGRAMFILES COMMONPROGRAMFILES(X86) \
PROGRAMDATA OS PROCESSOR_ARCHITECTURE NUMBER_OF_PROCESSORS \
NVM_DIR NVM_HOME NVM_SYMLINK FNM_DIR VOLTA_HOME BUN_INSTALL CARGO_HOME RUSTUP_HOME \
UV_CACHE_DIR UV_PYTHON_INSTALL_DIR PYTHONUTF8 VIRTUAL_ENV \
NPM_CONFIG_CACHE PNPM_HOME GOPATH PYENV_ROOT HOMEBREW_PREFIX";

fn lock_sync<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Deserialize)]
struct StdioStep {
    write: Value,
    #[serde(default)]
    expect_id: Option<Value>,
}

#[derive(Clone, Deserialize)]
pub(crate) struct StdioRequest {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    init_steps: usize,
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
    pub(crate) fn parse(value: Value) -> Result<Self, PluginError> {
        let mut req: Self = zenpie_x::json::from_value(value)
            .map_err(|e| PluginError::invalid_input(format!("stdio 请求无效：{e}")))?;
        req.command = req.command.trim().to_string();
        req.validate()?;
        Ok(req)
    }

    fn is_poolable(&self) -> bool {
        self.init_steps > 0 && self.init_steps < self.steps.len()
    }

    fn timeout_budget(&self, warm: bool) -> Duration {
        let default_ms = if !warm && self.is_poolable() {
            DEFAULT_STARTUP_TIMEOUT_MS
        } else {
            DEFAULT_CALL_TIMEOUT_MS
        };
        let ms = self
            .timeout_ms
            .map_or(default_ms, |v| v.min(MAX_STDIO_TIMEOUT_MS));
        Duration::from_millis(ms)
    }

    fn session_key(&self) -> String {
        let init_writes: Vec<&Value> = self.steps[..self.init_steps]
            .iter()
            .map(|s| &s.write)
            .collect();
        let raw = zenpie_x::json::to_vec(&json!({
            "c": self.command,
            "a": self.args,
            "e": self.env,
            "i": self.init_steps,
            "w": init_writes,
        }))
        .unwrap_or_default();
        zenpie_x::crypto::sha256_hex(&raw)
    }

    fn validate(&self) -> Result<(), PluginError> {
        let bad = |m: &str| Err(PluginError::invalid_input(m));
        if self.command.is_empty()
            || self.command.len() > 4096
            || self.command.chars().any(char::is_control)
            || self.command.split(['/', '\\']).any(|seg| seg == "..")
            || Path::new(&self.command)
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return bad("stdio command 为空、过长、包含控制字符或 `..` 路径穿越");
        }
        let is_batch = is_batch_command(&self.command);
        if self.args.len() > MAX_ARGS
            || self.args.iter().any(|a| {
                a.len() > MAX_TEXT_BYTES
                    || a.contains('\0')
                    || (is_batch && a.contains(['\r', '\n']))
            })
        {
            return bad("stdio args 数量、长度或字符无效");
        }
        if self.env.len() > MAX_ENV {
            return bad("stdio env 数量超过上限");
        }
        let mut seen_env = BTreeSet::new();
        for (name, value) in &self.env {
            if !valid_env_name(name) || value.len() > MAX_TEXT_BYTES || value.contains('\0') {
                return bad("stdio env 名称、长度或字符无效");
            }
            if !seen_env.insert(name.to_ascii_lowercase()) {
                return bad("stdio env 存在大小写冲突的重复变量名");
            }
        }
        if self.timeout_ms == Some(0) {
            return bad("stdio timeout_ms 必须大于 0");
        }
        if self.steps.is_empty() || self.steps.len() > MAX_STEPS {
            return bad("stdio steps 必须为 1–16 步");
        }
        if self.init_steps > self.steps.len() {
            return bad("stdio init_steps 不能大于 steps 长度");
        }
        for step in &self.steps {
            if !step.write.is_object() {
                return bad("stdio step.write 必须是 JSON 对象");
            }
            if let Some(id) = &step.expect_id
                && !(id.is_i64() || id.is_u64() || id.is_string())
            {
                return bad("stdio step.expect_id 必须是整数或字符串");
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
    let mut b = name.bytes();
    name.len() <= MAX_ENV_NAME_BYTES
        && b.next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn is_safe_inherited_env(name: &str) -> bool {
    SAFE_INHERITED_ENV.split_ascii_whitespace().any(|allowed| {
        if cfg!(windows) {
            allowed.eq_ignore_ascii_case(name)
        } else {
            allowed == name
        }
    })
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

#[derive(Clone)]
struct StderrTail(Arc<Mutex<VecDeque<u8>>>);

impl StderrTail {
    fn spawn(mut stderr: ChildStderr) -> Self {
        let buf = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STDERR_TAIL_BYTES)));
        let sink = Arc::clone(&buf);
        tokio::spawn(async move {
            let mut chunk = [0u8; 2048];
            while let Ok(n) = stderr.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                let mut guard = lock_sync(&sink);
                for &b in &chunk[..n] {
                    if guard.len() >= MAX_STDERR_TAIL_BYTES {
                        guard.pop_front();
                    }
                    guard.push_back(b);
                }
            }
        });
        Self(buf)
    }

    fn attach(&self, mut err: PluginError) -> PluginError {
        let bytes: Vec<u8> = lock_sync(&self.0).iter().copied().collect();
        let text = String::from_utf8_lossy(&bytes);
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            err.message.push_str("；stderr: ");
            err.message.push_str(trimmed);
        }
        err
    }
}

fn timeout_error(budget: Duration, stderr: &StderrTail) -> PluginError {
    stderr.attach(PluginError::new(
        ErrorCode::Timeout,
        format!("stdio 子进程调用超过 {}ms", budget.as_millis()),
    ))
}

fn collect_effective_env(req_env: &BTreeMap<String, String>) -> Vec<(OsString, OsString)> {
    let mut pairs: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(k, _)| k.to_str().is_some_and(is_safe_inherited_env))
        .collect();
    for (key, value) in req_env {
        pairs.retain(|(existing, _)| {
            existing
                .to_str()
                .is_none_or(|e| !e.eq_ignore_ascii_case(key))
        });
        pairs.push((OsString::from(key), OsString::from(value)));
    }
    pairs
}

#[cfg(windows)]
fn lookup_env<'a>(env_pairs: &'a [(OsString, OsString)], key: &str) -> Option<&'a OsString> {
    env_pairs
        .iter()
        .rev()
        .find(|(k, _)| k.to_str().is_some_and(|s| s.eq_ignore_ascii_case(key)))
        .map(|(_, v)| v)
}

#[cfg(windows)]
fn resolve_windows_executable(
    raw_command: &str,
    path_val: Option<&OsString>,
    pathext_val: Option<&OsString>,
) -> PathBuf {
    let raw_exts = pathext_val
        .and_then(|v| v.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(".COM;.EXE;.BAT;.CMD");
    let exts: Vec<String> = raw_exts
        .split(';')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(|e| format!(".{}", e.trim_start_matches('.')))
        .collect();
    let raw_path = Path::new(raw_command);
    let has_ext = raw_path.extension().is_some();
    let probe = |base: PathBuf| -> Option<PathBuf> {
        if has_ext || base.is_file() {
            return base.is_file().then_some(base);
        }
        let stem = base.as_os_str().to_string_lossy();
        exts.iter()
            .map(|ext| PathBuf::from(format!("{stem}{ext}")))
            .find(|c| c.is_file())
    };
    let has_path =
        raw_command.contains(['/', '\\']) || raw_command.as_bytes().get(1) == Some(&b':');
    if has_path {
        return probe(raw_path.to_path_buf()).unwrap_or_else(|| raw_path.to_path_buf());
    }
    path_val
        .into_iter()
        .flat_map(std::env::split_paths)
        .find_map(|dir| probe(dir.join(raw_command)))
        .unwrap_or_else(|| raw_path.to_path_buf())
}

#[cfg(windows)]
fn extract_node_shim_script(shim_path: &Path) -> Option<PathBuf> {
    let dir = shim_path.parent()?;
    let bytes = std::fs::read(shim_path).ok().filter(|b| b.len() <= 8192)?;
    let text = String::from_utf8_lossy(&bytes);
    for marker in ["%~dp0\\", "%~dp0/", "%dp0%\\", "%dp0%/"] {
        let mut rest = text.as_ref();
        while let Some(pos) = rest.find(marker) {
            let after = &rest[pos + marker.len()..];
            let end = after
                .find(['"', '\'', '\r', '\n', '\t', ' '])
                .unwrap_or(after.len());
            let rel = after[..end].trim_matches(['\\', '/']);
            let low = rel.to_ascii_lowercase();
            let is_js = low.ends_with(".js") || low.ends_with(".cjs") || low.ends_with(".mjs");
            if is_js && !rel.contains('%') && !rel.split(['/', '\\']).any(|s| s == "..") {
                let candidate = dir.join(rel);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            rest = &after[end..];
        }
    }
    None
}

#[cfg(windows)]
fn quote_cmd_token(token: &str) -> Result<String, PluginError> {
    if token.contains(['\r', '\n', '\0']) {
        return Err(PluginError::invalid_input("批处理参数包含非法控制字符"));
    }
    let escaped = token.replace('"', "\\\"").replace('%', "\"^%\"");
    Ok(format!("\"{escaped}\""))
}

#[cfg(windows)]
fn build_spawn_command(
    req: &StdioRequest,
    env_pairs: &[(OsString, OsString)],
) -> Result<Command, PluginError> {
    let (path_val, pathext_val) = (
        lookup_env(env_pairs, "PATH"),
        lookup_env(env_pairs, "PATHEXT"),
    );
    let resolved = resolve_windows_executable(&req.command, path_val, pathext_val);
    if is_batch_command(&resolved.to_string_lossy()) {
        if req.args.iter().any(|a| a.contains(['\r', '\n', '\0'])) {
            return Err(PluginError::invalid_input(
                "stdio args 数量、长度或字符无效",
            ));
        }
        if let Some(script) = extract_node_shim_script(&resolved) {
            let node_exe = resolved
                .parent()
                .map(|p| p.join("node.exe"))
                .filter(|p| p.is_file())
                .unwrap_or_else(|| resolve_windows_executable("node.exe", path_val, pathext_val));
            if node_exe.is_file() {
                let mut cmd = Command::new(node_exe);
                cmd.arg(script).args(&req.args);
                return Ok(cmd);
            }
        }
        let comspec = lookup_env(env_pairs, "COMSPEC")
            .cloned()
            .unwrap_or_else(|| OsString::from("cmd.exe"));
        let mut parts = vec![quote_cmd_token(&resolved.to_string_lossy())?];
        for arg in &req.args {
            parts.push(quote_cmd_token(arg)?);
        }
        let mut cmd = Command::new(comspec);
        cmd.args(["/d", "/s", "/c"])
            .raw_arg(format!("\"{}\"", parts.join(" ")));
        return Ok(cmd);
    }
    let mut cmd = Command::new(resolved);
    cmd.args(&req.args);
    Ok(cmd)
}

#[cfg(not(windows))]
fn build_spawn_command(
    req: &StdioRequest,
    _env_pairs: &[(OsString, OsString)],
) -> Result<Command, PluginError> {
    let mut cmd = Command::new(&req.command);
    cmd.args(&req.args);
    Ok(cmd)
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

    fn is_alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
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

struct SpawnedProcess {
    guard: ChildGuard,
    stdin: ChildStdin,
    reader: LineReader,
    stderr: StderrTail,
}

fn spawn_stdio_process(req: &StdioRequest) -> Result<SpawnedProcess, PluginError> {
    let env_pairs = collect_effective_env(&req.env);
    let mut command = build_spawn_command(req, &env_pairs)?;
    command.env_clear();
    for (key, value) in env_pairs {
        command.env(key, value);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    zenpie_x::process::configure_tokio_no_window(&mut command);

    let mut guard = ChildGuard::new(
        command
            .spawn()
            .map_err(|e| PluginError::internal(format!("启动 stdio 子进程失败：{e}")))?,
    );
    let Some(c) = guard.child.as_mut() else {
        return Err(PluginError::internal("stdio 子进程句柄不可用"));
    };
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (c.stdin.take(), c.stdout.take(), c.stderr.take())
    else {
        return Err(PluginError::internal("stdio 子进程管道不可用"));
    };
    Ok(SpawnedProcess {
        guard,
        stdin,
        reader: LineReader::new(stdout),
        stderr: StderrTail::spawn(stderr),
    })
}

struct LiveSession {
    proc: SpawnedProcess,
    init_responses: Vec<Value>,
    next_rpc_id: u64,
    last_used: Instant,
}

impl LiveSession {
    async fn shutdown(self, graceful: bool) {
        self.proc
            .guard
            .shutdown(Some(self.proc.stdin), graceful)
            .await;
    }
}

type SessionSlot = Arc<tokio::sync::Mutex<Option<LiveSession>>>;

struct StdioPool {
    slots: Mutex<BTreeMap<String, SessionSlot>>,
    reaper_running: AtomicBool,
}

static STDIO_POOL: LazyLock<StdioPool> = LazyLock::new(|| StdioPool {
    slots: Mutex::new(BTreeMap::new()),
    reaper_running: AtomicBool::new(false),
});

async fn reap_if_stale(arc: &SessionSlot) -> Option<Instant> {
    let mut guard = arc.try_lock().ok()?;
    let sess = guard.as_mut()?;
    if !sess.proc.guard.is_alive() || sess.last_used.elapsed() >= IDLE_SESSION_TTL {
        drop_slot(&mut guard, true).await;
        None
    } else {
        Some(sess.last_used)
    }
}

async fn drop_slot(slot: &mut Option<LiveSession>, graceful: bool) {
    if let Some(old) = slot.take() {
        old.shutdown(graceful).await;
    }
}

impl StdioPool {
    fn slot(&self, key: &str) -> SessionSlot {
        let mut map = lock_sync(&self.slots);
        Arc::clone(
            map.entry(key.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(None))),
        )
    }

    async fn evict_if_full(&self, keep_key: &str) {
        let snapshot: Vec<SessionSlot> = {
            let map = lock_sync(&self.slots);
            if map.len() <= MAX_POOLED_SESSIONS {
                return;
            }
            map.iter()
                .filter(|(k, _)| k.as_str() != keep_key)
                .map(|(_, v)| Arc::clone(v))
                .collect()
        };
        let mut active = Vec::new();
        for arc in snapshot {
            if let Some(ts) = reap_if_stale(&arc).await {
                active.push((ts, arc));
            }
        }
        if active.len() >= MAX_POOLED_SESSIONS {
            active.sort_by_key(|(ts, _)| *ts);
            let to_drop = active.len() + 1 - MAX_POOLED_SESSIONS;
            for (_, arc) in active.into_iter().take(to_drop) {
                if let Ok(mut guard) = arc.try_lock() {
                    drop_slot(&mut guard, true).await;
                }
            }
        }
    }

    fn ensure_reaper(&self) {
        if self
            .reaper_running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        tokio::spawn(async {
            loop {
                tokio::time::sleep(REAPER_INTERVAL).await;
                let entries: Vec<SessionSlot> =
                    lock_sync(&STDIO_POOL.slots).values().cloned().collect();
                for arc in entries {
                    let _ = reap_if_stale(&arc).await;
                }
                let mut map = lock_sync(&STDIO_POOL.slots);
                map.retain(|_, arc| {
                    Arc::strong_count(arc) > 1 || arc.try_lock().map_or(true, |g| g.is_some())
                });
                if map.is_empty() {
                    STDIO_POOL.reaper_running.store(false, Ordering::Release);
                    break;
                }
            }
        });
    }
}

pub(crate) async fn call(req: StdioRequest) -> Result<Value, PluginError> {
    let env_for_redact = req.env.clone();
    let outcome = if req.is_poolable() {
        call_pooled(req).await
    } else {
        call_oneshot(req).await
    };
    outcome.map_err(|mut err| {
        err.message = redact_env_values(&err.message, &env_for_redact);
        err
    })
}

async fn call_oneshot(req: StdioRequest) -> Result<Value, PluginError> {
    let budget = req.timeout_budget(false);
    let mut proc = spawn_stdio_process(&req)?;
    let outcome = match timeout(
        budget,
        run_steps(&mut proc.reader, &mut proc.stdin, &req.steps),
    )
    .await
    {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(err)) => Err(proc.stderr.attach(err)),
        Err(_) => Err(timeout_error(budget, &proc.stderr)),
    };
    proc.guard.shutdown(Some(proc.stdin), outcome.is_ok()).await;
    outcome
}

fn rewrite_step_id(step: &StdioStep, next_id: &mut u64) -> (Value, Option<(Value, Value)>) {
    let mut write = step.write.clone();
    let id_map = step.expect_id.as_ref().map(|expected_id| {
        let internal_id = Value::from(*next_id);
        *next_id = next_id.saturating_add(1);
        if let Some(obj) = write.as_object_mut() {
            obj.insert("id".to_string(), internal_id.clone());
        }
        (internal_id, expected_id.clone())
    });
    (write, id_map)
}

async fn run_pooled_tail_steps(
    session: &mut LiveSession,
    init_steps: &[StdioStep],
    tail_steps: &[StdioStep],
) -> Result<Value, (PluginError, bool)> {
    let mut responses = Vec::with_capacity(session.init_responses.len() + tail_steps.len());
    let mut init_iter = session.init_responses.iter();
    for step in init_steps {
        if let Some(expected) = &step.expect_id
            && let Some(cached) = init_iter.next()
        {
            let mut resp = cached.clone();
            if let Some(obj) = resp.as_object_mut() {
                obj.insert("id".to_string(), expected.clone());
            }
            responses.push(resp);
        }
    }
    for (idx, step) in tail_steps.iter().enumerate() {
        let (write_msg, id_map) = rewrite_step_id(step, &mut session.next_rpc_id);
        if let Err(err) = write_frame(&mut session.proc.stdin, &write_msg).await {
            return Err((err, idx == 0));
        }
        if let Some((internal_id, caller_id)) = id_map {
            let mut resp = read_response(
                &mut session.proc.reader,
                &mut session.proc.stdin,
                &internal_id,
            )
            .await
            .map_err(|err| (err, false))?;
            if let Some(obj) = resp.as_object_mut() {
                obj.insert("id".to_string(), caller_id);
            }
            responses.push(resp);
        }
    }
    Ok(json!({ "responses": responses }))
}

async fn call_pooled(req: StdioRequest) -> Result<Value, PluginError> {
    let key = req.session_key();
    let slot_arc = STDIO_POOL.slot(&key);
    let mut slot = slot_arc.lock().await;
    let (init_steps, tail_steps) = req.steps.split_at(req.init_steps);

    if slot.as_mut().is_some_and(|s| !s.proc.guard.is_alive()) {
        drop_slot(&mut slot, false).await;
    }
    if let Some(sess) = slot.as_mut() {
        let warm_budget = req.timeout_budget(true);
        let warm_res = timeout(
            warm_budget,
            run_pooled_tail_steps(sess, init_steps, tail_steps),
        )
        .await;
        match warm_res {
            Ok(Ok(val)) => {
                sess.last_used = Instant::now();
                if !sess.proc.guard.is_alive() {
                    drop_slot(&mut slot, true).await;
                }
                return Ok(val);
            }
            Ok(Err((err, retryable))) => {
                let stderr = sess.proc.stderr.clone();
                drop_slot(&mut slot, false).await;
                if !retryable {
                    return Err(stderr.attach(err));
                }
            }
            Err(_) => {
                let stderr = sess.proc.stderr.clone();
                drop_slot(&mut slot, false).await;
                return Err(timeout_error(warm_budget, &stderr));
            }
        }
    }

    STDIO_POOL.evict_if_full(&key).await;
    let budget = req.timeout_budget(false);
    let mut proc = spawn_stdio_process(&req)?;
    let cold_stderr = proc.stderr.clone();
    let cold_res = timeout(budget, async {
        let init_responses = run_steps_vec(&mut proc.reader, &mut proc.stdin, init_steps).await?;
        let mut session = LiveSession {
            proc,
            init_responses,
            next_rpc_id: 100,
            last_used: Instant::now(),
        };
        let tail = run_pooled_tail_steps(&mut session, init_steps, tail_steps).await;
        Ok::<_, PluginError>((session, tail))
    })
    .await;

    match cold_res {
        Ok(Ok((mut session, Ok(val)))) => {
            session.last_used = Instant::now();
            if session.proc.guard.is_alive() {
                *slot = Some(session);
                STDIO_POOL.ensure_reaper();
            } else {
                session.shutdown(true).await;
            }
            Ok(val)
        }
        Ok(Ok((session, Err((err, _))))) => {
            let stderr = session.proc.stderr.clone();
            session.shutdown(false).await;
            Err(stderr.attach(err))
        }
        Ok(Err(err)) => Err(cold_stderr.attach(err)),
        Err(_) => Err(timeout_error(budget, &cold_stderr)),
    }
}

async fn run_steps_vec(
    reader: &mut LineReader,
    stdin: &mut ChildStdin,
    steps: &[StdioStep],
) -> Result<Vec<Value>, PluginError> {
    let mut responses = Vec::new();
    for step in steps {
        write_frame(stdin, &step.write).await?;
        if let Some(expected_id) = &step.expect_id {
            responses.push(read_response(reader, stdin, expected_id).await?);
        }
    }
    Ok(responses)
}

async fn run_steps(
    reader: &mut LineReader,
    stdin: &mut ChildStdin,
    steps: &[StdioStep],
) -> Result<Value, PluginError> {
    Ok(json!({ "responses": run_steps_vec(reader, stdin, steps).await? }))
}

async fn write_frame(stdin: &mut ChildStdin, value: &Value) -> Result<(), PluginError> {
    let mut bytes = zenpie_x::json::to_vec(value)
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
    chunk: Box<[u8]>,
    scan_from: usize,
}

impl LineReader {
    fn new(stdout: ChildStdout) -> Self {
        Self {
            stdout,
            buf: Vec::with_capacity(16 * 1024),
            chunk: vec![0u8; 16 * 1024].into_boxed_slice(),
            scan_from: 0,
        }
    }

    async fn next_json(&mut self) -> Result<Value, PluginError> {
        loop {
            if let Some(rel) = self.buf[self.scan_from..].iter().position(|&b| b == b'\n') {
                let pos = self.scan_from + rel;
                let end = pos - usize::from(pos > 0 && self.buf[pos - 1] == b'\r');
                let trimmed = self.buf[..end].trim_ascii_start();
                let parsed = (trimmed.first() == Some(&b'{')).then(|| {
                    zenpie_x::json::from_slice(trimmed).map_err(|e| {
                        PluginError::internal(format!("stdio 子进程返回非 JSON 行：{e}"))
                    })
                });
                self.buf.drain(..=pos);
                self.scan_from = 0;
                if self.buf.is_empty() && self.buf.capacity() > 64 * 1024 {
                    self.buf.shrink_to(16 * 1024);
                }
                if let Some(res) = parsed {
                    return res;
                }
                continue;
            }
            self.scan_from = self.buf.len();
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
        if let Some(method) = value.get("method").and_then(Value::as_str)
            && let Some(id) = value.get("id")
            && !id.is_null()
        {
            let reply = if method == "ping" {
                json!({"jsonrpc": "2.0", "id": id, "result": {}})
            } else {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not supported by stdio bridge"}})
            };
            write_frame(stdin, &reply).await?;
        }
    }
}

#[cfg(test)]
mod tests;
