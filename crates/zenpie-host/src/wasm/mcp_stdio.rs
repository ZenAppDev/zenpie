//! 受 `capabilities.mcp_stdio` 控制的 stdio MCP 客户端。
//!
//! 每次调用启动一个短生命周期子进程，依次完成 initialize、initialized 通知与目标请求。
//! 不经过 shell；超时或 Future 被取消时 `kill_on_drop` 清理进程。

use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

use crate::bus::PluginError;

const STDIO_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ARGS: usize = 128;
const MAX_ENV: usize = 64;
const MAX_TEXT_BYTES: usize = 16 * 1024;

/// 插件请求宿主执行的一次 stdio JSON-RPC 调用。
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct StdioRequest {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    method: String,
    #[serde(default)]
    params: Value,
}

impl StdioRequest {
    pub(crate) fn parse(value: &Value) -> Result<Self, PluginError> {
        let req: Self = serde_json::from_value(value.clone())
            .map_err(|e| PluginError::invalid_input(format!("stdio MCP 请求无效：{e}")))?;
        req.validate()?;
        Ok(req)
    }

    fn validate(&self) -> Result<(), PluginError> {
        if self.command.trim().is_empty()
            || self.command.len() > 4096
            || self.command.contains('\0')
        {
            return Err(PluginError::invalid_input(
                "stdio command 为空、过长或包含 NUL",
            ));
        }
        if self.args.len() > MAX_ARGS
            || self
                .args
                .iter()
                .any(|a| a.len() > MAX_TEXT_BYTES || a.contains('\0'))
        {
            return Err(PluginError::invalid_input(
                "stdio args 数量、长度或字符无效",
            ));
        }
        if self.env.len() > MAX_ENV
            || self.env.iter().any(|(name, value)| {
                !valid_env_name(name) || value.len() > MAX_TEXT_BYTES || value.contains('\0')
            })
        {
            return Err(PluginError::invalid_input(
                "stdio env 数量、名称、长度或字符无效",
            ));
        }
        if self.method.trim().is_empty() || self.method.len() > 128 {
            return Err(PluginError::invalid_input("stdio JSON-RPC method 无效"));
        }
        Ok(())
    }
}

fn valid_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(crate) async fn call(req: StdioRequest) -> Result<Value, PluginError> {
    match timeout(STDIO_TIMEOUT, call_inner(req)).await {
        Ok(result) => result,
        Err(_) => Err(PluginError::new(
            crate::bus::ErrorCode::Timeout,
            "stdio MCP 调用超过 30 秒",
        )),
    }
}

struct ChildGuard {
    child: Child,
    armed: bool,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child, armed: true }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.armed
            && let Some(pid) = self.child.id()
        {
            zenpie_x::process::force_terminate_process_group(pid);
        }
        let _ = self.child.start_kill();
        let _ = self.child.try_wait();
    }
}

async fn call_inner(req: StdioRequest) -> Result<Value, PluginError> {
    let mut command = Command::new(&req.command);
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
    let mut child = ChildGuard::new(
        command
            .spawn()
            .map_err(|e| PluginError::internal(format!("启动 stdio MCP 失败：{e}")))?,
    );
    let mut stdin = child
        .child
        .stdin
        .take()
        .ok_or_else(|| PluginError::internal("stdio MCP stdin 不可用"))?;
    let mut reader = LineReader::new(
        child
            .child
            .stdout
            .take()
            .ok_or_else(|| PluginError::internal("stdio MCP stdout 不可用"))?,
    );

    write_frame(
        &mut stdin,
        &json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
            "protocolVersion":"2025-06-18",
            "capabilities":{},
            "clientInfo":{"name":"zenpie-mcp-hub","version":env!("CARGO_PKG_VERSION")}
        }}),
    )
    .await?;
    let init = read_response(&mut reader, &mut stdin, 0).await?;
    if let Some(err) = init.get("error") {
        return Err(rpc_error("initialize", err));
    }
    write_frame(
        &mut stdin,
        &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )
    .await?;
    write_frame(
        &mut stdin,
        &json!({"jsonrpc":"2.0","id":1,"method":req.method,"params":req.params}),
    )
    .await?;
    let response = read_response(&mut reader, &mut stdin, 1).await?;
    if let Some(err) = response.get("error") {
        return Err(rpc_error("请求", err));
    }
    let result = response.get("result").cloned().unwrap_or(Value::Null);
    drop(stdin);
    if matches!(
        timeout(Duration::from_millis(100), child.child.wait()).await,
        Ok(Ok(_))
    ) {
        child.armed = false;
    }
    Ok(result)
}

fn rpc_error(stage: &str, err: &Value) -> PluginError {
    PluginError::internal(format!(
        "stdio MCP {stage}失败：{}",
        err.get("message")
            .and_then(Value::as_str)
            .unwrap_or("未知 JSON-RPC 错误")
    ))
}

async fn write_frame(stdin: &mut ChildStdin, value: &Value) -> Result<(), PluginError> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|e| PluginError::internal(format!("编码 stdio JSON-RPC 失败：{e}")))?;
    bytes.push(b'\n');
    stdin
        .write_all(&bytes)
        .await
        .map_err(|e| PluginError::internal(format!("写入 stdio MCP 失败：{e}")))?;
    stdin
        .flush()
        .await
        .map_err(|e| PluginError::internal(format!("刷新 stdio MCP 失败：{e}")))
}

struct LineReader {
    stdout: ChildStdout,
    buf: Vec<u8>,
}

impl LineReader {
    fn new(stdout: ChildStdout) -> Self {
        Self {
            stdout,
            buf: Vec::with_capacity(16 * 1024),
        }
    }

    async fn next_json(&mut self) -> Result<Value, PluginError> {
        loop {
            if let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
                let mut end = pos;
                if end > 0 && self.buf[end - 1] == b'\r' {
                    end -= 1;
                }
                let line = &self.buf[..end];
                if line.iter().all(u8::is_ascii_whitespace) || line.first() != Some(&b'{') {
                    self.buf.drain(..=pos);
                    continue;
                }
                let parsed = serde_json::from_slice(line)
                    .map_err(|e| PluginError::internal(format!("stdio MCP 返回非 JSON 行：{e}")));
                self.buf.drain(..=pos);
                return parsed;
            }
            if self.buf.len() >= MAX_LINE_BYTES {
                return Err(PluginError::internal("stdio MCP 单行响应超过 8 MiB"));
            }
            let mut chunk = [0u8; 16 * 1024];
            let n = self
                .stdout
                .read(&mut chunk)
                .await
                .map_err(|e| PluginError::internal(format!("读取 stdio MCP 失败：{e}")))?;
            if n == 0 {
                return Err(PluginError::internal("stdio MCP 在响应前退出"));
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }
}

async fn read_response(
    reader: &mut LineReader,
    stdin: &mut ChildStdin,
    expected_id: u64,
) -> Result<Value, PluginError> {
    loop {
        let value = reader.next_json().await?;
        if value.get("id").and_then(Value::as_u64) == Some(expected_id) {
            return Ok(value);
        }
        if value.get("method").is_some()
            && let Some(id) = value.get("id")
        {
            write_frame(
                stdin,
                &json!({"jsonrpc":"2.0","id":id,"error":{
                    "code":-32601,"message":"ZenPie stdio bridge does not implement this server request"
                }}),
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
        for line in stdin.lock().lines() {
            let line = line.expect("fixture stdin");
            let req: Value = serde_json::from_str(&line).expect("fixture request");
            let Some(id) = req.get("id").cloned() else {
                continue;
            };
            let method = req["method"].as_str().unwrap_or_default();
            let result = match method {
                "initialize" => json!({"protocolVersion":"2025-06-18","capabilities":{}}),
                "tools/list" => json!({"tools":[{
                    "name":"ping",
                    "description":std::env::var("FIXTURE_TOKEN").unwrap_or_default(),
                    "inputSchema":{"type":"object"}
                }]}),
                _ => {
                    let response = json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"unknown"}});
                    writeln!(stdout, "{response}").expect("fixture response");
                    stdout.flush().expect("fixture flush");
                    continue;
                }
            };
            let response = json!({"jsonrpc":"2.0","id":id,"result":result});
            writeln!(stdout, "{response}").expect("fixture response");
            stdout.flush().expect("fixture flush");
            if method == "tools/list" {
                std::process::exit(0);
            }
        }
    }

    #[tokio::test]
    async fn stdio_rpc_passes_args_env_and_returns_result() {
        let req = StdioRequest {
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
                ("FIXTURE_TOKEN".into(), "env-visible".into()),
            ]),
            method: "tools/list".into(),
            params: json!({}),
        };
        let result = call(req).await.expect("stdio tools/list");
        assert_eq!(result["tools"][0]["name"], "ping");
        assert_eq!(result["tools"][0]["description"], "env-visible");
    }
}
