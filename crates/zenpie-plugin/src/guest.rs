#![expect(
    unsafe_code,
    reason = "FFI 边界：线性内存指针与宿主导入只能经 unsafe 访问"
)]

use std::alloc::{Layout, alloc, dealloc};

use serde_json::{Value, json};

use crate::PluginError;
use crate::abi::{STATUS_NONE, pack_ptr_len, unpack_ptr_len};

#[unsafe(no_mangle)]
pub extern "C" fn zenpie_alloc(size: usize, align: usize) -> *mut u8 {
    if size == 0 {
        return align.max(1) as *mut u8;
    }
    match Layout::from_size_align(size, align.max(1)) {
        Ok(layout) => unsafe { alloc(layout) },
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn zenpie_free(ptr: *mut u8, size: usize, align: usize) {
    if size == 0 || ptr.is_null() {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(size, align.max(1)) {
        unsafe { dealloc(ptr, layout) }
    }
}

pub unsafe fn take_args(ptr: *mut u8, len: usize) -> Value {
    if len == 0 {
        return Value::Null;
    }
    let bytes = unsafe { Vec::from_raw_parts(ptr, len, len) };
    serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("ABI 违规：参数不是合法 JSON：{e}"))
}

pub fn ret(value: &Value) -> i64 {
    let bytes = serde_json::to_vec(value)
        .unwrap_or_default()
        .into_boxed_slice();
    let len = bytes.len();
    let ptr = Box::into_raw(bytes) as *mut u8;
    pack_ptr_len(ptr as u32, len as u32)
}

macro_rules! define_guest_abi {
    ($mod_name:ident, $host_mod:literal, $probe_mod:literal, $abi_mod:literal) => {
        pub mod $mod_name {
            use super::*;

            #[link(wasm_import_module = $host_mod)]
            unsafe extern "C" {
                #[link_name = "log"]
                fn host_log(ptr: *const u8, len: usize) -> i64;
                #[link_name = "settings"]
                fn host_settings(ptr: *const u8, len: usize) -> i64;
                #[link_name = "emit"]
                fn host_emit(ptr: *const u8, len: usize) -> i64;
                #[link_name = "sleep-ms"]
                fn host_sleep_ms(ptr: *const u8, len: usize) -> i64;
                #[link_name = "http-send"]
                fn host_http_send(ptr: *const u8, len: usize) -> i64;
                #[link_name = "mcp-stdio-call"]
                fn host_mcp_stdio_call(ptr: *const u8, len: usize) -> i64;
                #[link_name = "body-from-bytes"]
                fn host_body_from_bytes(ptr: *const u8, len: usize) -> u32;
                #[link_name = "body-read-chunk"]
                fn host_body_read_chunk(body: u32, buf: *mut u8, cap: usize) -> i64;
                #[link_name = "body-new-pipe"]
                fn host_body_new_pipe() -> i64;
                #[link_name = "body-write-chunk"]
                fn host_body_write_chunk(writer: u32, ptr: *const u8, len: usize) -> i64;
                #[link_name = "body-finish"]
                fn host_body_finish(writer: u32, err_ptr: *const u8, err_len: usize);
                #[link_name = "body-drop"]
                fn host_body_drop(body: u32);
                #[link_name = "keypool-acquire"]
                fn host_keypool_acquire(ptr: *const u8, len: usize) -> i64;
                #[link_name = "keypool-report"]
                fn host_keypool_report(ptr: *const u8, len: usize) -> i64;
                #[link_name = "bus-invoke"]
                fn host_bus_invoke(ptr: *const u8, len: usize) -> i64;
                #[link_name = "storage-read"]
                fn host_storage_read(kp: *const u8, kl: usize) -> i64;
                #[link_name = "storage-write"]
                fn host_storage_write(kp: *const u8, kl: usize, dp: *const u8, dl: usize) -> i64;
                #[link_name = "storage-delete"]
                fn host_storage_delete(kp: *const u8, kl: usize) -> i64;
                #[link_name = "asset-read"]
                fn host_asset_read(pp: *const u8, pl: usize) -> i64;
            }

            #[link(wasm_import_module = $probe_mod)]
            unsafe extern "C" {
                #[link_name = "path-exists"]
                fn probe_path_exists(ptr: *const u8, len: usize) -> i64;
                #[link_name = "read-text-file"]
                fn probe_read_text_file(ptr: *const u8, len: usize) -> i64;
                #[link_name = "list-dir"]
                fn probe_list_dir(ptr: *const u8, len: usize) -> i64;
                #[link_name = "probe-binary"]
                fn probe_probe_binary(ptr: *const u8, len: usize) -> i64;
            }

            #[link(wasm_import_module = $abi_mod)]
            unsafe extern "C" {
                #[link_name = "take"]
                fn abi_take(ptr: *mut u8, len: usize);
                #[link_name = "return"]
                fn abi_return(ptr: *const u8, len: usize);
            }

            pub fn init() {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| {
                    std::panic::set_hook(Box::new(|info| host::log(4, &format!("panic: {info}"))));
                });
            }

            pub unsafe fn dispatch(
                ptr: *mut u8,
                len: usize,
                handler: fn(Value) -> Option<Value>,
            ) -> i64 {
                init();
                let args = unsafe { take_args(ptr, len) };
                match handler(args) {
                    Some(v) => ret(&v),
                    None => 0,
                }
            }

            fn take(n: i64) -> Vec<u8> {
                let n = n as usize;
                let mut buf = vec![0u8; n];
                unsafe { abi_take(buf.as_mut_ptr(), n) };
                buf
            }

            fn call_json(
                f: unsafe extern "C" fn(*const u8, usize) -> i64,
                args: &Value,
            ) -> Option<Value> {
                let bytes = serde_json::to_vec(args).unwrap_or_default();
                let n = unsafe { f(bytes.as_ptr(), bytes.len()) };
                (n > 0).then(|| serde_json::from_slice(&take(n)).unwrap_or(Value::Null))
            }

            fn call_result(
                f: unsafe extern "C" fn(*const u8, usize) -> i64,
                args: &Value,
            ) -> Result<Value, PluginError> {
                crate::unwrap_result(call_json(f, args).unwrap_or(Value::Null))
            }

            fn status(r: i64) -> Result<Option<usize>, PluginError> {
                match r {
                    STATUS_NONE => Ok(None),
                    n if n >= 0 => Ok(Some(n as usize)),
                    n => Err(PluginError::from_json(
                        &serde_json::from_slice(&take(-n)).unwrap_or(Value::Null),
                    )),
                }
            }

            pub mod host {
                use super::*;

                pub fn log(level: u8, message: &str) {
                    let args = json!({"level": level, "target": "plugin", "message": message, "fields": {}});
                    call_json(host_log, &args);
                }

                pub fn settings(
                    module_id: &str,
                    scope_id: Option<&str>,
                ) -> Result<Value, PluginError> {
                    call_result(
                        host_settings,
                        &json!({"module-id": module_id, "scope-id": scope_id}),
                    )
                }

                pub fn emit(module_id: &str, event: &Value) {
                    call_json(host_emit, &json!({"module-id": module_id, "event": event}));
                }

                pub fn sleep_ms(ms: u64) {
                    call_json(host_sleep_ms, &json!({"ms": ms}));
                }

                pub fn http_send(req: &Value) -> Result<Value, PluginError> {
                    call_result(host_http_send, &json!({"req": req}))
                }

                pub fn mcp_stdio_call(req: &Value) -> Result<Value, PluginError> {
                    call_result(host_mcp_stdio_call, &json!({"req": req}))
                }

                pub fn body_from_bytes(data: &[u8]) -> u32 {
                    unsafe { host_body_from_bytes(data.as_ptr(), data.len()) }
                }

                pub fn body_read_chunk(
                    body: u32,
                    buf: &mut [u8],
                ) -> Result<Option<usize>, PluginError> {
                    status(unsafe { host_body_read_chunk(body, buf.as_mut_ptr(), buf.len()) })
                }

                pub fn body_read_all(body: u32) -> Result<Vec<u8>, PluginError> {
                    let mut out = Vec::new();
                    let mut buf = vec![0u8; 16 * 1024];
                    loop {
                        match body_read_chunk(body, &mut buf) {
                            Ok(Some(n)) => out.extend_from_slice(&buf[..n]),
                            Ok(None) => {
                                body_drop(body);
                                return Ok(out);
                            }
                            Err(e) => {
                                body_drop(body);
                                return Err(e);
                            }
                        }
                    }
                }

                pub fn body_new_pipe() -> (u32, u32) {
                    let r = unsafe { host_body_new_pipe() };
                    unpack_ptr_len(r)
                }

                pub fn body_write_chunk(writer: u32, data: &[u8]) -> Result<(), PluginError> {
                    status(unsafe { host_body_write_chunk(writer, data.as_ptr(), data.len()) })
                        .map(|_| ())
                }

                pub fn body_finish(writer: u32, err: Option<&PluginError>) {
                    let bytes =
                        err.map(|e| serde_json::to_vec(&e.to_json()).unwrap_or_default());
                    let (p, n) = bytes
                        .as_ref()
                        .map_or((std::ptr::null(), 0), |b| (b.as_ptr(), b.len()));
                    unsafe { host_body_finish(writer, p, n) }
                }

                pub fn body_drop(body: u32) {
                    unsafe { host_body_drop(body) }
                }

                pub fn keypool_acquire(pool_id: &str) -> Result<(String, String), PluginError> {
                    let v = call_result(host_keypool_acquire, &json!({"pool-id": pool_id}))?;
                    let field = |k: &str| {
                        v.get(k)
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string()
                    };
                    Ok((field("key-id"), field("secret")))
                }

                pub fn keypool_report(
                    pool_id: &str,
                    key_id: &str,
                    outcome: &str,
                    retry_after_ms: Option<u64>,
                ) {
                    let args = json!({
                        "pool-id": pool_id,
                        "key-id": key_id,
                        "outcome": {"outcome": outcome, "retry-after-ms": retry_after_ms},
                    });
                    call_json(host_keypool_report, &args);
                }

                pub fn bus_invoke(
                    slot: &str,
                    method: &str,
                    payload: &Value,
                ) -> Result<Value, PluginError> {
                    call_result(
                        host_bus_invoke,
                        &json!({"slot": slot, "method": method, "payload": payload}),
                    )
                }

                pub fn storage_read(key: &str) -> Result<Option<Vec<u8>>, PluginError> {
                    match status(unsafe { host_storage_read(key.as_ptr(), key.len()) })? {
                        None => Ok(None),
                        Some(0) => Ok(Some(Vec::new())),
                        Some(n) => Ok(Some(take(n as i64))),
                    }
                }

                pub fn storage_write(key: &str, data: &[u8]) -> Result<(), PluginError> {
                    status(unsafe {
                        host_storage_write(key.as_ptr(), key.len(), data.as_ptr(), data.len())
                    })
                    .map(|_| ())
                }

                pub fn storage_delete(key: &str) -> Result<(), PluginError> {
                    status(unsafe { host_storage_delete(key.as_ptr(), key.len()) }).map(|_| ())
                }

                pub fn asset_read(path: &str) -> Result<Option<Vec<u8>>, PluginError> {
                    match status(unsafe { host_asset_read(path.as_ptr(), path.len()) })? {
                        None => Ok(None),
                        Some(0) => Ok(Some(Vec::new())),
                        Some(n) => Ok(Some(take(n as i64))),
                    }
                }

                pub fn path_exists(virtual_path: &str) -> Result<bool, PluginError> {
                    call_result(probe_path_exists, &json!({"virtual-path": virtual_path}))
                        .map(|v| v.as_bool().unwrap_or(false))
                }

                pub fn read_text_file(
                    virtual_path: &str,
                    max_bytes: u32,
                ) -> Result<Option<String>, PluginError> {
                    call_result(
                        probe_read_text_file,
                        &json!({"virtual-path": virtual_path, "max-bytes": max_bytes}),
                    )
                    .map(|v| v.as_str().map(str::to_string))
                }

                pub fn list_dir(virtual_path: &str) -> Result<Vec<String>, PluginError> {
                    call_result(probe_list_dir, &json!({"virtual-path": virtual_path})).map(|v| {
                        v.as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(|s| s.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default()
                    })
                }

                pub fn probe_binary(binary_name: &str) -> Result<Option<Value>, PluginError> {
                    call_result(probe_probe_binary, &json!({"binary-name": binary_name}))
                        .map(|v| (!v.is_null()).then_some(v))
                }

                pub fn early_return(value: &Value) {
                    let bytes = serde_json::to_vec(value).unwrap_or_default();
                    unsafe { abi_return(bytes.as_ptr(), bytes.len()) }
                }
            }
        }
    };
}

define_guest_abi!(
    v1_0,
    "zenpie:plugin/host@1.0.0",
    "zenpie:plugin/host-local-probe@1.0.0",
    "zenpie:abi@1.0"
);

define_guest_abi!(
    v1_1,
    "zenpie:plugin/host@1.1.0",
    "zenpie:plugin/host-local-probe@1.1.0",
    "zenpie:abi@1.1"
);

pub use v1_0::{dispatch, host, init};
