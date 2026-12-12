//! 宿主导入实现与链接器（core-wasm-abi.md §5.2 / §5.3 / §5.6）。
//!
//! 所有导入都是同步函数：能立即完成的直接返回；需要异步 IO 的（`sleep-ms`、`http-send`、
//! `body-read-chunk`、写满的 `body-write-chunk`、`bus-invoke`、`return`）把待办操作记到
//! [`HostState::pending`] 后返回 [`Suspend`]，由驱动器（`instance.rs`）在 tokio 上完成再恢复。
//!
//! **能力授权在这里判定**（§7 第 5 条）：未授权的调用不陷阱，而是返回 `capability-denied`，
//! 与 `zenpie-plugin::testing` 的越权用例预期一致。

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use serde_json::{Value, json};
use tokio::sync::mpsc::error::TrySendError;
use wasmi::errors::HostError;
use wasmi::{Caller, Engine, Error, Linker, Memory, StoreLimits};
use zenpie_abi::core::{
    ABI_MODULE, CURRENT, GENERATIONS, HOST_MODULE, LOCAL_PROBE_MODULE, MAX_MESSAGE_BYTES,
    STATUS_NONE,
};

use super::body::{Body, BodyTable};
use super::services::{HostServices, KeyOutcome, LogRecord, OutboundRequest, validate_storage_key};
use crate::Capabilities;
use crate::bus::{CallContext, ErrorCode, PluginError};

/// 挂起信号：宿主导入返回它，`wasmi` 产生可恢复的 host trap（§5.4）。
#[derive(Debug)]
pub(crate) struct Suspend;

impl fmt::Display for Suspend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("suspend")
    }
}

impl HostError for Suspend {}

/// ABI 违规：一律按陷阱处理，不尝试容错（§5.5）。
#[derive(Debug)]
pub(crate) struct AbiViolation(pub(crate) String);

impl fmt::Display for AbiViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ABI 违规：{}", self.0)
    }
}

impl HostError for AbiViolation {}

fn violation(msg: impl Into<String>) -> Error {
    Error::host(AbiViolation(msg.into()))
}

/// 插件在宿主侧的静态身份：id、已确认的能力与可用服务。
pub(crate) struct PluginEnv {
    pub(crate) plugin_id: String,
    pub(crate) caps: Capabilities,
    pub(crate) is_provider: bool,
    pub(crate) services: HostServices,
}

/// 一次导出调用的作用域。
pub(crate) struct CallScope {
    pub(crate) ctx: CallContext,
    pub(crate) bodies: Arc<Mutex<BodyTable>>,
    pub(crate) returned: bool,
}

/// 驱动器异步完成的操作。
pub(crate) enum Op {
    Sleep(Duration),
    Http(OutboundRequest),
    ReadChunk {
        body: u32,
        ptr: u32,
        cap: u32,
    },
    WriteChunk {
        writer: u32,
        data: Bytes,
    },
    Bus {
        slot: String,
        method: String,
        payload: Vec<u8>,
    },
    BrowserCall {
        conn_id: String,
        payload: Value,
        timeout: Duration,
    },
    BrowserExtControl {
        cmd: Value,
    },
    Return(Vec<u8>),
}

/// `Store` 的宿主数据。
pub(crate) struct HostState {
    pub(crate) env: Arc<PluginEnv>,
    pub(crate) memory: Option<Memory>,
    pub(crate) limits: StoreLimits,
    pub(crate) inbox: Option<Vec<u8>>,
    pub(crate) pending: Option<Op>,
    pub(crate) scope: Option<CallScope>,
}

impl HostState {
    pub(crate) fn put_inbox(&mut self, bytes: Vec<u8>) -> i64 {
        let n = bytes.len() as i64;
        self.inbox = Some(bytes);
        n
    }

    pub(crate) fn put_json(&mut self, value: &Value) -> i64 {
        self.put_inbox(serde_json::to_vec(value).unwrap_or_default())
    }

    /// 数据面 `ERR(n)`：错误 JSON 放进收件箱，返回 `-n`。
    pub(crate) fn put_err(&mut self, err: &PluginError) -> i64 {
        -self.put_json(&err.to_wire())
    }

    pub(crate) fn bodies(&self) -> Result<Arc<Mutex<BodyTable>>, Error> {
        self.scope
            .as_ref()
            .map(|s| Arc::clone(&s.bodies))
            .ok_or_else(|| violation("导出调用作用域之外调用了宿主导入"))
    }
}

pub(crate) fn lock(table: &Mutex<BodyTable>) -> std::sync::MutexGuard<'_, BodyTable> {
    table.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ok_env(value: Value) -> Value {
    json!({ "ok": value })
}

fn err_env(err: &PluginError) -> Value {
    json!({ "err": err.to_wire() })
}

fn unsupported(what: &str) -> PluginError {
    PluginError::new(ErrorCode::Unsupported, format!("宿主未提供 {what}"))
}

pub(crate) fn read_mem(
    caller: &Caller<'_, HostState>,
    ptr: i32,
    len: i32,
) -> Result<Vec<u8>, Error> {
    let len = len as u32 as usize;
    if len > MAX_MESSAGE_BYTES {
        return Err(violation(format!(
            "消息 {len} 字节超过上限 {MAX_MESSAGE_BYTES}"
        )));
    }
    let mem = caller
        .data()
        .memory
        .ok_or_else(|| violation("缺少 memory 导出"))?;
    let mut buf = vec![0u8; len];
    mem.read(caller, ptr as u32 as usize, &mut buf)
        .map_err(|e| violation(format!("越界读：{e}")))?;
    Ok(buf)
}

fn read_json(caller: &Caller<'_, HostState>, ptr: i32, len: i32) -> Result<Value, Error> {
    let bytes = read_mem(caller, ptr, len)?;
    serde_json::from_slice(&bytes).map_err(|e| violation(format!("参数不是合法 JSON：{e}")))
}

fn read_str(caller: &Caller<'_, HostState>, ptr: i32, len: i32) -> Result<String, Error> {
    String::from_utf8(read_mem(caller, ptr, len)?).map_err(|_| violation("参数不是合法 UTF-8"))
}

fn field<'a>(args: &'a Value, name: &str) -> Result<&'a Value, Error> {
    args.get(name)
        .ok_or_else(|| violation(format!("缺少参数 `{name}`")))
}

fn str_field<'a>(args: &'a Value, name: &str) -> Result<&'a str, Error> {
    field(args, name)?
        .as_str()
        .ok_or_else(|| violation(format!("参数 `{name}` 必须是字符串")))
}

fn suspend(caller: &mut Caller<'_, HostState>, op: Op) -> Result<i64, Error> {
    caller.data_mut().pending = Some(op);
    Err(Error::host(Suspend))
}

fn decode_headers(value: &Value) -> Result<Vec<(String, Vec<u8>)>, Error> {
    let Some(list) = value.as_array() else {
        return Ok(Vec::new());
    };
    list.iter()
        .map(|h| {
            let name = str_field(h, "name")?.to_string();
            let value = base64::engine::general_purpose::STANDARD
                .decode(str_field(h, "value")?)
                .map_err(|e| violation(format!("header value 不是 Base64：{e}")))?;
            Ok((name, value))
        })
        .collect()
}

/// 由宿主负责、插件不得自设的请求头：改写虚拟主机或制造请求走私。
const RESERVED_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "upgrade",
    "proxy-authorization",
    "te",
    "trailer",
    "keep-alive",
];

fn reserved_header(headers: &[(String, Vec<u8>)]) -> Option<&str> {
    headers
        .iter()
        .map(|(n, _)| n.as_str())
        .find(|n| RESERVED_HEADERS.iter().any(|r| r.eq_ignore_ascii_case(n)))
}

pub(crate) fn encode_headers(headers: &[(String, Vec<u8>)]) -> Value {
    Value::Array(
        headers
            .iter()
            .map(|(name, value)| {
                json!({
                    "name": name,
                    "value": base64::engine::general_purpose::STANDARD.encode(value),
                })
            })
            .collect(),
    )
}

/// 构建链接器：注册全部宿主导入。授权在调用时判定，因此所有插件共用同一个链接器。
pub(crate) fn build_linker(engine: &Engine) -> Result<Linker<HostState>, Error> {
    let mut l = Linker::<HostState>::new(engine);

    // ------------------------------------------------ JSON 约定（§5.2）
    l.func_wrap(
        HOST_MODULE,
        "log",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let level = field(&args, "level")?.as_u64().unwrap_or(2).min(4) as u8;
            let target = args
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let raw = str_field(&args, "message")?;
            let env = Arc::clone(&c.data_mut().env);
            let message = match &env.services.keypools {
                Some(pools) => pools.redact(raw),
                None => raw.to_string(),
            };
            match level {
                0 | 1 => tracing::debug!(plugin = %env.plugin_id, %target, "{message}"),
                2 => tracing::info!(plugin = %env.plugin_id, %target, "{message}"),
                3 => tracing::warn!(plugin = %env.plugin_id, %target, "{message}"),
                _ => tracing::error!(plugin = %env.plugin_id, %target, "{message}"),
            }
            if let Some(sink) = &env.services.logs {
                sink.log(LogRecord {
                    plugin_id: env.plugin_id.clone(),
                    level,
                    target,
                    message,
                });
            }
            Ok(0)
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "settings",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let module_id = str_field(&args, "module-id")?;
            let scope_id = args.get("scope-id").and_then(Value::as_str);
            let env = Arc::clone(&c.data().env);
            let result = match &env.services.settings {
                Some(s) => s.settings(&env.plugin_id, module_id, scope_id),
                None => Ok(Value::Object(Default::default())),
            };
            let envelope = match result {
                Ok(v) => ok_env(v),
                Err(e) => err_env(&e),
            };
            Ok(c.data_mut().put_json(&envelope))
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "emit",
        |c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let module_id = str_field(&args, "module-id")?;
            let event = field(&args, "event")?.clone();
            let env = &c.data().env;
            if let Some(sink) = &env.services.events {
                sink.emit(&env.plugin_id, module_id, event);
            }
            Ok(0)
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "sleep-ms",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let ms = field(&args, "ms")?
                .as_u64()
                .ok_or_else(|| violation("ms 必须是整数"))?;
            suspend(&mut c, Op::Sleep(Duration::from_millis(ms)))
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "http-send",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let req = field(&args, "req")?;
            let url = str_field(req, "url")?.to_string();
            let method = str_field(req, "method")?.to_ascii_uppercase();
            let headers = decode_headers(req.get("headers").unwrap_or(&Value::Null))?;
            let timeout = req
                .get("timeout-ms")
                .and_then(Value::as_u64)
                .map(Duration::from_millis);
            let body_handle = req.get("body").and_then(Value::as_u64);

            let env = Arc::clone(&c.data().env);
            let reserved = reserved_header(&headers).map(|h| {
                PluginError::invalid_input(format!("请求头 `{h}` 由宿主管理，插件不得设置"))
            });
            let granted = env
                .services
                .host_grants
                .as_ref()
                .map(|g| g.granted_hosts(&env.plugin_id))
                .unwrap_or_default();
            let checked = if env.is_provider {
                env.services
                    .http_policy
                    .check_provider(&url, &env.caps, &granted)
            } else {
                env.services.http_policy.check(&url, &env.caps, &granted)
            };
            let denied = match (&env.services.http, checked) {
                _ if reserved.is_some() => reserved,
                (_, Err(e)) => Some(e),
                (None, Ok(())) => Some(unsupported("http-send")),
                (Some(_), Ok(())) => None,
            };
            if let Some(err) = denied {
                return Ok(c.data_mut().put_json(&err_env(&err)));
            }
            let body = match body_handle {
                Some(h) => {
                    let table = c.data().bodies()?;
                    let body = lock(&table).take(h as u32);
                    Some(body.ok_or_else(|| violation(format!("未知请求体句柄 {h}")))?)
                }
                None => None,
            };
            suspend(
                &mut c,
                Op::Http(OutboundRequest {
                    method,
                    url,
                    headers,
                    body,
                    timeout,
                }),
            )
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "keypool-acquire",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let pool_id = str_field(&args, "pool-id")?;
            let env = Arc::clone(&c.data().env);
            let envelope = match &env.services.keypools {
                Some(pools) => match pools.acquire(&env.plugin_id, pool_id) {
                    Ok(lease) => ok_env(json!({ "key-id": lease.key_id, "secret": lease.secret })),
                    Err(e) => err_env(&e),
                },
                None => err_env(&unsupported("keypool")),
            };
            Ok(c.data_mut().put_json(&envelope))
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "keypool-report",
        |c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let pool_id = str_field(&args, "pool-id")?;
            let key_id = str_field(&args, "key-id")?;
            let outcome = KeyOutcome::from_wire(field(&args, "outcome")?);
            let env = &c.data().env;
            if let Some(pools) = &env.services.keypools {
                pools.report(&env.plugin_id, pool_id, key_id, outcome);
            }
            Ok(0)
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "bus-invoke",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let slot = str_field(&args, "slot")?.to_string();
            let method = str_field(&args, "method")?.to_string();
            let payload = serde_json::to_vec(field(&args, "payload")?).unwrap_or_default();
            if c.data().env.services.bus.is_none() {
                return Ok(c.data_mut().put_json(&err_env(&unsupported("bus-invoke"))));
            }
            suspend(
                &mut c,
                Op::Bus {
                    slot,
                    method,
                    payload,
                },
            )
        },
    )?;

    // ------------------------------------------------ 数据面原始字节约定（§5.3）
    l.func_wrap(
        HOST_MODULE,
        "body-from-bytes",
        |c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i32, Error> {
            let data = read_mem(&c, p, n)?;
            let table = c.data().bodies()?;
            let h = lock(&table)
                .insert(Body::from_bytes(data))
                .map_err(|e| violation(e.message))?;
            Ok(h as i32)
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "body-read-chunk",
        |mut c: Caller<'_, HostState>, b: i32, p: i32, cap: i32| -> Result<i64, Error> {
            if cap <= 0 {
                return Err(violation("body-read-chunk 的缓冲区容量必须为正"));
            }
            suspend(
                &mut c,
                Op::ReadChunk {
                    body: b as u32,
                    ptr: p as u32,
                    cap: cap as u32,
                },
            )
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "body-new-pipe",
        |c: Caller<'_, HostState>| -> Result<i64, Error> {
            let table = c.data().bodies()?;
            let (r, w) = lock(&table).new_pipe().map_err(|e| violation(e.message))?;
            Ok(((r as i64) << 32) | w as i64)
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "body-write-chunk",
        |mut c: Caller<'_, HostState>, w: i32, p: i32, n: i32| -> Result<i64, Error> {
            let data = Bytes::from(read_mem(&c, p, n)?);
            let table = c.data().bodies()?;
            let Some(tx) = lock(&table).writer(w as u32) else {
                let err = PluginError::invalid_input(format!("未知写句柄 {w}"));
                return Ok(c.data_mut().put_err(&err));
            };
            match tx.try_send(Ok(data)) {
                Ok(()) => Ok(0),
                Err(TrySendError::Full(Ok(data))) => suspend(
                    &mut c,
                    Op::WriteChunk {
                        writer: w as u32,
                        data,
                    },
                ),
                Err(_) => {
                    let err = PluginError::new(ErrorCode::Refused, "下游已关闭");
                    Ok(c.data_mut().put_err(&err))
                }
            }
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "body-finish",
        |c: Caller<'_, HostState>, w: i32, p: i32, n: i32| -> Result<(), Error> {
            let err = if n == 0 {
                None
            } else {
                Some(PluginError::from_wire(&read_json(&c, p, n)?))
            };
            let table = c.data().bodies()?;
            lock(&table).finish(w as u32, err);
            Ok(())
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "body-drop",
        |c: Caller<'_, HostState>, b: i32| -> Result<(), Error> {
            let table = c.data().bodies()?;
            lock(&table).drop_body(b as u32);
            Ok(())
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "storage-read",
        |mut c: Caller<'_, HostState>, kp: i32, kl: i32| -> Result<i64, Error> {
            let key = read_str(&c, kp, kl)?;
            let env = Arc::clone(&c.data().env);
            let result = storage_guard(&env, &key).and_then(|s| s.read(&env.plugin_id, &key));
            Ok(match result {
                Ok(Some(v)) if v.is_empty() => 0,
                Ok(Some(v)) => c.data_mut().put_inbox(v),
                Ok(None) => STATUS_NONE,
                Err(e) => c.data_mut().put_err(&e),
            })
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "storage-write",
        |mut c: Caller<'_, HostState>, kp: i32, kl: i32, dp: i32, dl: i32| -> Result<i64, Error> {
            let key = read_str(&c, kp, kl)?;
            let data = read_mem(&c, dp, dl)?;
            let env = Arc::clone(&c.data().env);
            Ok(
                match storage_guard(&env, &key).and_then(|s| s.write(&env.plugin_id, &key, &data)) {
                    Ok(()) => 0,
                    Err(e) => c.data_mut().put_err(&e),
                },
            )
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "storage-delete",
        |mut c: Caller<'_, HostState>, kp: i32, kl: i32| -> Result<i64, Error> {
            let key = read_str(&c, kp, kl)?;
            let env = Arc::clone(&c.data().env);
            Ok(
                match storage_guard(&env, &key).and_then(|s| s.delete(&env.plugin_id, &key)) {
                    Ok(()) => 0,
                    Err(e) => c.data_mut().put_err(&e),
                },
            )
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "browser-list",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let scope = field(&args, "scope")?.clone();
            let env = Arc::clone(&c.data().env);
            let envelope = match browser_guard(&env).and_then(|b| b.list(&env.plugin_id, scope)) {
                Ok(v) => ok_env(v),
                Err(e) => err_env(&e),
            };
            Ok(c.data_mut().put_json(&envelope))
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "browser-call",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let conn_id = str_field(&args, "conn-id")?.to_string();
            let payload = field(&args, "payload")?.clone();
            let timeout_ms = field(&args, "timeout-ms")?
                .as_u64()
                .ok_or_else(|| violation("参数 `timeout-ms` 必须是整数"))?
                .clamp(100, 120_000);
            let env = Arc::clone(&c.data().env);
            if let Err(e) = browser_guard(&env) {
                let envelope = err_env(&e);
                return Ok(c.data_mut().put_json(&envelope));
            }
            suspend(
                &mut c,
                Op::BrowserCall {
                    conn_id,
                    payload,
                    timeout: Duration::from_millis(timeout_ms),
                },
            )
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "browser-ext-control",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let cmd = field(&args, "cmd")?.clone();
            let env = Arc::clone(&c.data().env);
            if let Err(e) = browser_guard(&env) {
                let envelope = err_env(&e);
                return Ok(c.data_mut().put_json(&envelope));
            }
            suspend(&mut c, Op::BrowserExtControl { cmd })
        },
    )?;

    // ------------------------------------------------ host-local-probe（仅 local-base 系列 world）
    l.func_wrap(
        LOCAL_PROBE_MODULE,
        "path-exists",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let path = str_field(&args, "virtual-path")?.to_string();
            let env = Arc::clone(&c.data().env);
            let envelope = probe(&env, |pr| pr.path_exists(&env.caps, &path).map(Value::Bool));
            Ok(c.data_mut().put_json(&envelope))
        },
    )?;
    l.func_wrap(
        LOCAL_PROBE_MODULE,
        "read-text-file",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let path = str_field(&args, "virtual-path")?.to_string();
            let max = args
                .get("max-bytes")
                .and_then(Value::as_u64)
                .unwrap_or(64 * 1024) as u32;
            let env = Arc::clone(&c.data().env);
            let envelope = probe(&env, |pr| {
                pr.read_text_file(&env.caps, &path, max)
                    .map(|o| o.map_or(Value::Null, Value::String))
            });
            Ok(c.data_mut().put_json(&envelope))
        },
    )?;
    l.func_wrap(
        LOCAL_PROBE_MODULE,
        "list-dir",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let path = str_field(&args, "virtual-path")?.to_string();
            let env = Arc::clone(&c.data().env);
            let envelope = probe(&env, |pr| pr.list_dir(&env.caps, &path).map(|v| json!(v)));
            Ok(c.data_mut().put_json(&envelope))
        },
    )?;
    l.func_wrap(
        LOCAL_PROBE_MODULE,
        "probe-binary",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let args = read_json(&c, p, n)?;
            let name = str_field(&args, "binary-name")?.to_string();
            let env = Arc::clone(&c.data().env);
            let envelope = probe(&env, |pr| {
                pr.probe_binary(&env.caps, &name)
                    .map(|o| o.unwrap_or(Value::Null))
            });
            Ok(c.data_mut().put_json(&envelope))
        },
    )?;

    // ------------------------------------------------ ABI 运行时（§5.2 收件箱、§5.6 提前返回）
    l.func_wrap(
        ABI_MODULE,
        "take",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<(), Error> {
            let data = c
                .data_mut()
                .inbox
                .take()
                .ok_or_else(|| violation("收件箱为空"))?;
            if data.len() != n as u32 as usize {
                return Err(violation(format!(
                    "take 长度 {n} 与收件箱 {} 不符",
                    data.len()
                )));
            }
            let mem = c
                .data()
                .memory
                .ok_or_else(|| violation("缺少 memory 导出"))?;
            mem.write(&mut c, p as u32 as usize, &data)
                .map_err(|e| violation(format!("越界写：{e}")))
        },
    )?;

    l.func_wrap(
        ABI_MODULE,
        "return",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<(), Error> {
            let bytes = read_mem(&c, p, n)?;
            serde_json::from_slice::<Value>(&bytes)
                .map_err(|e| violation(format!("return 载荷不是合法 JSON：{e}")))?;
            let scope = c
                .data_mut()
                .scope
                .as_mut()
                .ok_or_else(|| violation("调用作用域之外调用了 return"))?;
            if scope.returned {
                return Err(violation("同一次导出调用内第二次调用 return"));
            }
            scope.returned = true;
            c.data_mut().pending = Some(Op::Return(bytes));
            Err(Error::host(Suspend))
        },
    )?;

    // ------------------------------------------------ 兼容同主版本旧次版本代（core-wasm-abi.md §8 第 4 条）
    // 将当前代实现经 alias_module 挂到同主版本旧代模块名下（旧代尚未引入的新导入已在 Stage 4 静态校验拦截）。
    for g in GENERATIONS.iter().filter(|g| **g != CURRENT) {
        for (from, to) in [
            (HOST_MODULE, g.host_module),
            (LOCAL_PROBE_MODULE, g.local_probe_module),
            (ABI_MODULE, g.abi_module),
        ] {
            l.alias_module(from, to)?;
        }
    }

    Ok(l)
}

fn storage_guard<'a>(
    env: &'a PluginEnv,
    key: &str,
) -> Result<&'a Arc<dyn super::services::PluginStorage>, PluginError> {
    if !env.caps.storage {
        return Err(PluginError::capability_denied(
            "插件未声明 capabilities.storage = true",
        ));
    }
    validate_storage_key(key)?;
    env.services
        .storage
        .as_ref()
        .ok_or_else(|| unsupported("storage"))
}

fn browser_guard(
    env: &PluginEnv,
) -> Result<&Arc<dyn super::services::BrowserRelayService>, PluginError> {
    if !env.caps.browser_relay {
        return Err(PluginError::capability_denied(
            "插件未声明 capabilities.browser_relay = true",
        ));
    }
    env.services
        .browser
        .as_ref()
        .ok_or_else(|| unsupported("browser_relay"))
}

fn probe(
    env: &PluginEnv,
    f: impl FnOnce(&Arc<dyn super::services::LocalProbe>) -> Result<Value, PluginError>,
) -> Value {
    match env.services.local_probe.as_ref() {
        Some(pr) => match f(pr) {
            Ok(v) => ok_env(v),
            Err(e) => err_env(&e),
        },
        None => err_env(&PluginError::capability_denied(
            "当前宿主不提供 host-local-probe",
        )),
    }
}
