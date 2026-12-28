use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::mpsc::error::TrySendError;
use wasmi::errors::HostError;
use wasmi::{Caller, Engine, Error, Linker, Memory, StoreLimits};
use zenpie_abi::core::{
    ABI_MODULE, HOST_MODULE, LOCAL_PROBE_MODULE, MAX_MESSAGE_BYTES, STATUS_NONE,
};
use zenpie_x::json::{Value, json};

use super::body::{Body, BodyTable, TryNextChunk};
use super::mcp_stdio::StdioRequest;
use super::services::{
    HostServices, KeyOutcome, LocalProbe, LogRecord, OutboundRequest, PluginStorage,
    VOLATILE_KEY_PREFIX, validate_storage_key,
};
use crate::Capabilities;
use crate::bus::{CallContext, ErrorCode, PluginError};

#[derive(Debug)]
pub(crate) struct Suspend;

impl fmt::Display for Suspend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("suspend")
    }
}

impl HostError for Suspend {}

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

pub(crate) struct PluginEnv {
    pub(crate) plugin_id: String,
    pub(crate) caps: Capabilities,
    pub(crate) is_mcp: bool,
    pub(crate) services: HostServices,
}

pub(crate) struct CallScope {
    pub(crate) ctx: CallContext,
    pub(crate) bodies: Arc<Mutex<BodyTable>>,
    pub(crate) leased_keys: Arc<Mutex<Vec<(String, String)>>>,
    pub(crate) returned: bool,
}

pub(crate) enum Op {
    Sleep(Duration),
    Http(OutboundRequest),
    McpStdio(StdioRequest),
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
    Return(Value),
}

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
        self.put_inbox(zenpie_x::json::to_vec(value).unwrap_or_default())
    }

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

pub(crate) fn read_mem_slice<'a>(
    caller: &'a Caller<'_, HostState>,
    ptr: i32,
    len: i32,
) -> Result<&'a [u8], Error> {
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
    let start = ptr as u32 as usize;
    let end = start
        .checked_add(len)
        .ok_or_else(|| violation("越界读：偏移溢出"))?;
    mem.data(caller)
        .get(start..end)
        .ok_or_else(|| violation("越界读：超出线性内存范围"))
}

fn read_json(caller: &Caller<'_, HostState>, ptr: i32, len: i32) -> Result<Value, Error> {
    zenpie_x::json::from_slice(read_mem_slice(caller, ptr, len)?)
        .map_err(|e| violation(format!("参数不是合法 JSON：{e}")))
}

fn read_str(caller: &Caller<'_, HostState>, ptr: i32, len: i32) -> Result<String, Error> {
    std::str::from_utf8(read_mem_slice(caller, ptr, len)?)
        .map(str::to_owned)
        .map_err(|_| violation("参数不是合法 UTF-8"))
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
            let value = zenpie_x::base64::decode_standard(str_field(h, "value")?)
                .map_err(|e| violation(format!("header value 不是 Base64：{e}")))?;
            Ok((name, value))
        })
        .collect()
}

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
                json!({ "name": name, "value": zenpie_x::base64::encode_standard(value) })
            })
            .collect(),
    )
}

macro_rules! json_fn {
    ($linker:expr, $module:expr, $name:expr, |mut $c:ident, $args:ident| $body:block) => {{
        let handler: fn(Caller<'_, HostState>, i32, i32) -> Result<i64, Error> = |mut $c, p, n| {
            let $args = read_json(&$c, p, n)?;
            $body
        };
        $linker.func_wrap($module, $name, handler)?;
    }};
    ($linker:expr, $module:expr, $name:expr, |$c:ident, $args:ident| $body:block) => {{
        let handler: fn(Caller<'_, HostState>, i32, i32) -> Result<i64, Error> = |$c, p, n| {
            let $args = read_json(&$c, p, n)?;
            $body
        };
        $linker.func_wrap($module, $name, handler)?;
    }};
}

macro_rules! probe_fn {
    ($linker:expr, $name:expr, $key:expr, |$env:ident, $pr:ident, $val:ident, $args:ident| $body:expr) => {
        json_fn!($linker, LOCAL_PROBE_MODULE, $name, |mut c, $args| {
            let $val = str_field(&$args, $key)?.to_string();
            let $env = Arc::clone(&c.data().env);
            let envelope = probe(&$env, &mut |$pr| $body);
            Ok(c.data_mut().put_json(&envelope))
        });
    };
}

pub(crate) fn build_linker(engine: &Engine) -> Result<Linker<HostState>, Error> {
    let mut l = Linker::<HostState>::new(engine);

    json_fn!(l, HOST_MODULE, "log", |c, args| {
        let level = field(&args, "level")?.as_u64().unwrap_or(2).min(4) as u8;
        let target = args.get("target").and_then(Value::as_str).unwrap_or("");
        let raw = str_field(&args, "message")?;
        let env = &c.data().env;
        let message: std::borrow::Cow<'_, str> = match &env.services.keypools {
            Some(pools) => pools.redact_cow(raw),
            None => std::borrow::Cow::Borrowed(raw),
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
                target: target.to_string(),
                message: message.into_owned(),
            });
        }
        Ok(0)
    });

    json_fn!(l, HOST_MODULE, "settings", |mut c, args| {
        let module_id = str_field(&args, "module-id")?;
        let scope_id = args.get("scope-id").and_then(Value::as_str);
        let env = Arc::clone(&c.data().env);
        let result = match &env.services.settings {
            Some(s) => s.settings(&env.plugin_id, module_id, scope_id),
            None => Ok(Value::Object(Default::default())),
        };
        let envelope = result.map_or_else(|e| err_env(&e), ok_env);
        Ok(c.data_mut().put_json(&envelope))
    });

    json_fn!(l, HOST_MODULE, "emit", |c, args| {
        let module_id = str_field(&args, "module-id")?;
        let event = field(&args, "event")?.clone();
        let env = &c.data().env;
        if let Some(sink) = &env.services.events {
            sink.emit(&env.plugin_id, module_id, event);
        }
        Ok(0)
    });

    json_fn!(l, HOST_MODULE, "sleep-ms", |mut c, args| {
        let ms = field(&args, "ms")?
            .as_u64()
            .ok_or_else(|| violation("ms 必须是整数"))?;
        suspend(&mut c, Op::Sleep(Duration::from_millis(ms)))
    });

    json_fn!(l, HOST_MODULE, "http-send", |mut c, args| {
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
        let reserved = reserved_header(&headers)
            .map(|h| PluginError::invalid_input(format!("请求头 `{h}` 由宿主管理，插件不得设置")));
        let granted = env
            .services
            .host_grants
            .as_ref()
            .map(|g| g.granted_hosts(&env.plugin_id))
            .unwrap_or_default();
        let checked = env.services.http_policy.check(&url, &env.caps, &granted);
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
                let h32 = u32::try_from(h).map_err(|_| violation(format!("非法请求体句柄 {h}")))?;
                let table = c.data().bodies()?;
                let body = lock(&table).take(h32);
                Some(body.ok_or_else(|| violation(format!("未知请求体句柄 {h}")))?)
            }
            None => None,
        };
        let proxy_override = c
            .data()
            .scope
            .as_ref()
            .and_then(|s| s.ctx.proxy_override().cloned());
        suspend(
            &mut c,
            Op::Http(OutboundRequest {
                method,
                url,
                headers,
                body,
                timeout,
                proxy_override,
            }),
        )
    });

    json_fn!(l, HOST_MODULE, "mcp-stdio-call", |mut c, args| {
        let mut args = args;
        if !c.data().env.is_mcp || !c.data().env.caps.mcp_stdio {
            let err = PluginError::capability_denied(
                "仅声明 capabilities.mcp_stdio = true 的 mcp 槽位可调用 stdio MCP",
            );
            return Ok(c.data_mut().put_json(&err_env(&err)));
        }
        if !c.data().env.services.allow_stdio_mcp {
            let err = unsupported("stdio MCP（远程无头需显式 --allow-stdio-mcp）");
            return Ok(c.data_mut().put_json(&err_env(&err)));
        }
        let req_val = args
            .as_object_mut()
            .and_then(|o| o.remove("req"))
            .ok_or_else(|| violation("缺少参数 `req`"))?;
        let req = match StdioRequest::parse(req_val) {
            Ok(req) => req,
            Err(err) => return Ok(c.data_mut().put_json(&err_env(&err))),
        };
        suspend(&mut c, Op::McpStdio(req))
    });

    json_fn!(l, HOST_MODULE, "keypool-acquire", |mut c, args| {
        let pool_id = str_field(&args, "pool-id")?.to_string();
        let env = Arc::clone(&c.data().env);
        let envelope = match &env.services.keypools {
            Some(pools) => match pools.acquire(&env.plugin_id, &pool_id) {
                Ok(lease) => {
                    if let Some(scope) = c.data().scope.as_ref() {
                        scope
                            .leased_keys
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((pool_id, lease.key_id.clone()));
                    }
                    ok_env(json!({ "key-id": lease.key_id, "secret": lease.secret }))
                }
                Err(e) => err_env(&e),
            },
            None => err_env(&unsupported("keypool")),
        };
        Ok(c.data_mut().put_json(&envelope))
    });

    json_fn!(l, HOST_MODULE, "keypool-report", |c, args| {
        let pool_id = str_field(&args, "pool-id")?;
        let key_id = str_field(&args, "key-id")?;
        let outcome = KeyOutcome::from_wire(field(&args, "outcome")?);
        let env = &c.data().env;
        if let Some(pools) = &env.services.keypools {
            pools.report(&env.plugin_id, pool_id, key_id, outcome);
        }
        Ok(0)
    });

    json_fn!(l, HOST_MODULE, "bus-invoke", |mut c, args| {
        let slot = str_field(&args, "slot")?.to_string();
        let method = str_field(&args, "method")?.to_string();
        let payload = zenpie_x::json::to_vec(field(&args, "payload")?).unwrap_or_default();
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
    });

    l.func_wrap(
        HOST_MODULE,
        "body-from-bytes",
        |c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i32, Error> {
            let data = Bytes::copy_from_slice(read_mem_slice(&c, p, n)?);
            let table = c.data().bodies()?;
            Ok(lock(&table)
                .insert(Body::from_bytes(data))
                .map_err(|e| violation(e.message))? as i32)
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "body-read-chunk",
        |mut c: Caller<'_, HostState>, b: i32, p: i32, cap: i32| -> Result<i64, Error> {
            if cap <= 0 {
                return Err(violation("body-read-chunk 的缓冲区容量必须为正"));
            }
            let (body_handle, cap_usize) = (b as u32, cap as usize);
            let fast = {
                let table = c.data().bodies()?;
                let mut guard = lock(&table);
                let Some(mut stream) = guard.take(body_handle) else {
                    drop(guard);
                    let err = PluginError::invalid_input(format!("未知读句柄 {body_handle}"));
                    return Ok(c.data_mut().put_err(&err));
                };
                let outcome = loop {
                    match stream.try_next_chunk() {
                        TryNextChunk::Item(Ok(c)) if c.is_empty() => continue,
                        other => break other,
                    }
                };
                match outcome {
                    TryNextChunk::Item(Ok(mut chunk)) => {
                        if chunk.len() > cap_usize {
                            let rest = chunk.split_off(cap_usize);
                            stream = stream.push_front(rest);
                        }
                        guard.put_back(body_handle, stream);
                        Ok(Some(chunk))
                    }
                    TryNextChunk::Item(Err(e)) => {
                        guard.put_back(body_handle, stream);
                        Err(e)
                    }
                    TryNextChunk::Closed => {
                        guard.put_back(body_handle, stream);
                        Ok(None)
                    }
                    TryNextChunk::Pending => {
                        guard.put_back(body_handle, stream);
                        drop(guard);
                        return suspend(
                            &mut c,
                            Op::ReadChunk {
                                body: body_handle,
                                ptr: p as u32,
                                cap: cap as u32,
                            },
                        );
                    }
                }
            };
            match fast {
                Ok(None) => Ok(STATUS_NONE),
                Err(e) => Ok(c.data_mut().put_err(&e)),
                Ok(Some(chunk)) => {
                    let mem = c.data().memory.ok_or_else(|| violation("缺少 memory"))?;
                    mem.write(&mut c, p as usize, &chunk)
                        .map_err(|e| violation(format!("body-read-chunk 越界写：{e}")))?;
                    Ok(chunk.len() as i64)
                }
            }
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
            let data = Bytes::copy_from_slice(read_mem_slice(&c, p, n)?);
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
                Err(_) => Ok(c
                    .data_mut()
                    .put_err(&PluginError::new(ErrorCode::Refused, "下游已关闭"))),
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
            Ok(
                match storage_guard(&env, &key).and_then(|s| s.read(&env.plugin_id, &key)) {
                    Ok(Some(v)) if v.is_empty() => 0,
                    Ok(Some(v)) => c.data_mut().put_inbox(v),
                    Ok(None) => STATUS_NONE,
                    Err(e) => c.data_mut().put_err(&e),
                },
            )
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "storage-write",
        |mut c: Caller<'_, HostState>, kp: i32, kl: i32, dp: i32, dl: i32| -> Result<i64, Error> {
            let key = read_str(&c, kp, kl)?;
            let env = Arc::clone(&c.data().env);
            let outcome = {
                let data = read_mem_slice(&c, dp, dl)?;
                storage_guard(&env, &key).and_then(|s| s.write(&env.plugin_id, &key, data))
            };
            Ok(outcome.map_or_else(|e| c.data_mut().put_err(&e), |()| 0))
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "storage-delete",
        |mut c: Caller<'_, HostState>, kp: i32, kl: i32| -> Result<i64, Error> {
            let key = read_str(&c, kp, kl)?;
            let env = Arc::clone(&c.data().env);
            let outcome = storage_guard(&env, &key).and_then(|s| s.delete(&env.plugin_id, &key));
            Ok(outcome.map_or_else(|e| c.data_mut().put_err(&e), |()| 0))
        },
    )?;

    l.func_wrap(
        HOST_MODULE,
        "asset-read",
        |mut c: Caller<'_, HostState>, pp: i32, pl: i32| -> Result<i64, Error> {
            let rel = read_str(&c, pp, pl)?;
            let env = Arc::clone(&c.data().env);
            Ok(match read_plugin_asset(&env, &rel) {
                Ok(Some(v)) if v.is_empty() => 0,
                Ok(Some(v)) => c.data_mut().put_inbox(v),
                Ok(None) => STATUS_NONE,
                Err(e) => c.data_mut().put_err(&e),
            })
        },
    )?;

    probe_fn!(l, "path-exists", "virtual-path", |env, pr, path, _args| {
        pr.path_exists(&env.caps, &path).map(Value::Bool)
    });
    probe_fn!(
        l,
        "read-text-file",
        "virtual-path",
        |env, pr, path, args| {
            let max = args
                .get("max-bytes")
                .and_then(Value::as_u64)
                .unwrap_or(64 * 1024)
                .min(MAX_MESSAGE_BYTES as u64) as u32;
            pr.read_text_file(&env.caps, &path, max)
                .map(|o| o.map_or(Value::Null, Value::String))
        }
    );
    probe_fn!(l, "list-dir", "virtual-path", |env, pr, path, _args| {
        pr.list_dir(&env.caps, &path).map(|v| json!(v))
    });
    probe_fn!(l, "probe-binary", "binary-name", |env, pr, name, _args| {
        pr.probe_binary(&env.caps, &name)
            .map(|o| o.unwrap_or(Value::Null))
    });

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
            let value: Value = zenpie_x::json::from_slice(read_mem_slice(&c, p, n)?)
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
            c.data_mut().pending = Some(Op::Return(value));
            Err(Error::host(Suspend))
        },
    )?;

    Ok(l)
}

fn read_plugin_asset(env: &PluginEnv, rel: &str) -> Result<Option<Vec<u8>>, PluginError> {
    const MAX_ASSET_BYTES: u64 = 2 * 1024 * 1024;
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains(['\\', ':'])
        || rel.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err(PluginError::invalid_input(format!(
            "无效的资源路径 `{rel}`"
        )));
    }
    let path = std::path::Path::new(rel);
    let mut has_normal = false;
    for comp in path.components() {
        match comp {
            std::path::Component::Normal(s) if !s.is_empty() => has_normal = true,
            _ => {
                return Err(PluginError::invalid_input(format!(
                    "无效的资源路径 `{rel}`"
                )));
            }
        }
    }
    if !has_normal {
        return Err(PluginError::invalid_input(format!(
            "无效的资源路径 `{rel}`"
        )));
    }
    let Some(assets_dir) = env.services.assets_dir.as_ref() else {
        return Ok(None);
    };
    let mut cur = assets_dir.clone();
    for comp in path.components() {
        cur.push(comp.as_os_str());
        let meta = match std::fs::symlink_metadata(&cur) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(PluginError::new(
                    ErrorCode::Internal,
                    format!("读取资源失败：{e}"),
                ));
            }
        };
        if meta.file_type().is_symlink() {
            return Err(PluginError::capability_denied(format!(
                "资源 `{rel}` 包含符号链接"
            )));
        }
    }
    let meta = match std::fs::symlink_metadata(&cur) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(PluginError::new(
                ErrorCode::Internal,
                format!("读取资源失败：{e}"),
            ));
        }
    };
    if !meta.is_file() {
        return Err(PluginError::capability_denied(format!(
            "资源 `{rel}` 不是普通文件"
        )));
    }
    if meta.len() > MAX_ASSET_BYTES {
        return Err(PluginError::invalid_input(format!(
            "资源 `{rel}` 超过 {MAX_ASSET_BYTES} 字节上限"
        )));
    }
    std::fs::read(&cur)
        .map(Some)
        .map_err(|e| PluginError::new(ErrorCode::Internal, format!("读取资源失败：{e}")))
}

fn storage_guard<'a>(
    env: &'a PluginEnv,
    key: &str,
) -> Result<&'a Arc<dyn PluginStorage>, PluginError> {
    validate_storage_key(key)?;
    if !env.caps.storage && !key.starts_with(VOLATILE_KEY_PREFIX) {
        return Err(PluginError::capability_denied(
            "插件未声明 capabilities.storage = true",
        ));
    }
    env.services
        .storage
        .as_ref()
        .ok_or_else(|| unsupported("storage"))
}

type LocalProbeCall<'a> = &'a mut dyn FnMut(&Arc<dyn LocalProbe>) -> Result<Value, PluginError>;

#[inline(never)]
fn probe(env: &PluginEnv, f: LocalProbeCall<'_>) -> Value {
    match env.services.local_probe.as_ref() {
        Some(pr) => f(pr).map_or_else(|e| err_env(&e), ok_env),
        None => err_env(&PluginError::capability_denied(
            "当前宿主不提供 host-local-probe",
        )),
    }
}
