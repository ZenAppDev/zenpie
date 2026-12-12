//! Wasm 端运行时胶水（`wasm32-unknown-unknown`），严格按 Core Wasm ABI 规范实现
//! （[`docs/architecture/03-plugin-abi.md`](../../../docs/architecture/03-plugin-abi.md) §4）。
//!
//! 作者不直接碰指针：
//! - ABI `1.0` 插件使用 [`crate::abi_section!`]、[`crate::export!`] 与 [`host`]；
//! - ABI `1.1` 插件（如 `protocol-plugin`）使用 [`crate::abi_section_1_1!`]、[`crate::export_1_1!`] 与 [`v1_1::host`]；
//! - ABI `1.2` 插件（如声明 `browser_relay` 的 `tools-plugin`）使用 [`crate::abi_section_1_2!`]、[`crate::export_1_2!`] 与 [`v1_2::host`]。
//!
//! 之所以用显式模块而非 Cargo feature 区分 `1.0`/`1.1`/`1.2`，是为了避免同一 workspace 同时构建
//! 不同 ABI 代插件时触发 Cargo 特性统一导致旧插件被意外升级成新代导入导出。
//! **异步语义**：宿主导入在 Wasm 端都是同步阻塞调用（宿主侧用 resumable 挂起实现异步，§5.4），
//! 所以这里的 API 全部是同步函数，不存在并发执行。

#![expect(
    unsafe_code,
    reason = "FFI 边界：线性内存指针与宿主导入只能经 unsafe 访问"
)]

use std::alloc::{Layout, alloc, dealloc};

use serde_json::{Value, json};

use crate::PluginError;

const STATUS_NONE: i64 = i64::MIN;

// ---------------------------------------------------------------- §1 运行时导出

/// 分配（§1）：宿主经它在插件内存里放参数。
#[unsafe(no_mangle)]
pub extern "C" fn zenpie_alloc(size: usize, align: usize) -> *mut u8 {
    if size == 0 {
        return align.max(1) as *mut u8;
    }
    match Layout::from_size_align(size, align.max(1)) {
        // SAFETY: size > 0，布局合法。
        Ok(layout) => unsafe { alloc(layout) },
        Err(_) => std::ptr::null_mut(),
    }
}

/// 释放（§1）：宿主复制完返回值后调用。
#[unsafe(no_mangle)]
pub extern "C" fn zenpie_free(ptr: *mut u8, size: usize, align: usize) {
    if size == 0 || ptr.is_null() {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(size, align.max(1)) {
        // SAFETY: ptr 来自 zenpie_alloc 或导出返回值（同一布局）。
        unsafe { dealloc(ptr, layout) }
    }
}

/// 接管宿主经 `zenpie_alloc(n, 1)` 写入的参数缓冲区（所有权转交插件，§6）。
///
/// # Safety
/// `ptr`/`len` 必须来自宿主按 §5.1 写入的参数缓冲区。
pub unsafe fn take_args(ptr: *mut u8, len: usize) -> Value {
    if len == 0 {
        return Value::Null;
    }
    // SAFETY: 宿主经 zenpie_alloc(len, 1) 分配，布局与 Vec<u8>(cap = len) 一致。
    let bytes = unsafe { Vec::from_raw_parts(ptr, len, len) };
    serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("ABI 违规：参数不是合法 JSON：{e}"))
}

/// 把返回载荷交给宿主：高 32 位指针、低 32 位长度（§5.1）。
pub fn ret(value: &Value) -> i64 {
    let bytes = serde_json::to_vec(value)
        .unwrap_or_default()
        .into_boxed_slice();
    let len = bytes.len();
    let ptr = Box::into_raw(bytes) as *mut u8;
    (((ptr as u32) as i64) << 32) | len as i64
}

macro_rules! define_browser_imports {
    (false, $host_mod:literal) => {};
    (true, $host_mod:literal) => {
        #[link(wasm_import_module = $host_mod)]
        unsafe extern "C" {
            #[link_name = "browser-list"]
            fn host_browser_list(ptr: *const u8, len: usize) -> i64;
            #[link_name = "browser-call"]
            fn host_browser_call(ptr: *const u8, len: usize) -> i64;
            #[link_name = "browser-ext-control"]
            fn host_browser_ext_control(ptr: *const u8, len: usize) -> i64;
        }
    };
}

macro_rules! define_browser_wrappers {
    (false) => {};
    (true) => {
        /// 查询当前调用方可见的已连接浏览器扩展实例（ABI `1.2`，须声明 `capabilities.browser_relay = true`）。
        pub fn browser_list(scope: &Value) -> Result<Value, PluginError> {
            call_result(host_browser_list, &json!({"scope": scope}))
        }

        /// 向指定浏览器扩展连接发送 JSON 载荷并挂起等待回包（ABI `1.2`，须声明 `capabilities.browser_relay = true`）。
        pub fn browser_call(
            conn_id: &str,
            payload: &Value,
            timeout_ms: u32,
        ) -> Result<Value, PluginError> {
            call_result(
                host_browser_call,
                &json!({"conn-id": conn_id, "payload": payload, "timeout-ms": timeout_ms}),
            )
        }

        /// 查询或控制宿主浏览器扩展资产部署状态（ABI `1.2`，须声明 `capabilities.browser_relay = true`）。
        pub fn browser_ext_control(cmd: &Value) -> Result<Value, PluginError> {
            call_result(host_browser_ext_control, &json!({"cmd": cmd}))
        }
    };
}

macro_rules! define_guest_abi {
    ($mod_name:ident, $host_mod:literal, $probe_mod:literal, $abi_mod:literal, $has_browser:tt) => {
        /// 对应 ABI 代的 Wasm 端宿主导入与分发入口。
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
            }

            define_browser_imports!($has_browser, $host_mod);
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

            /// 首次导出调用时安装 panic hook：陷阱之前先把 panic 信息经 `log` 交给宿主（§5.5）。
            pub fn init() {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| {
                    std::panic::set_hook(Box::new(|info| host::log(4, &format!("panic: {info}"))));
                });
            }

            /// 导出函数的统一入口：`handler` 返回完整的 WIT 返回值 JSON；`None` 表示无返回值或已提前返回。
            ///
            /// # Safety
            /// 只能由导出宏生成的导出函数调用，`ptr`/`len` 为宿主传入的参数缓冲区。
            pub unsafe fn dispatch(
                ptr: *mut u8,
                len: usize,
                handler: fn(Value) -> Option<Value>,
            ) -> i64 {
                init();
                // SAFETY: 见函数说明。
                let args = unsafe { take_args(ptr, len) };
                match handler(args) {
                    Some(v) => ret(&v),
                    None => 0,
                }
            }

            fn take(n: i64) -> Vec<u8> {
                let n = n as usize;
                let mut buf = vec![0u8; n];
                // SAFETY: 缓冲区长度与收件箱一致（§5.2 第 3 条）。
                unsafe { abi_take(buf.as_mut_ptr(), n) };
                buf
            }

            fn call_json(
                f: unsafe extern "C" fn(*const u8, usize) -> i64,
                args: &Value,
            ) -> Option<Value> {
                let bytes = serde_json::to_vec(args).unwrap_or_default();
                // SAFETY: 指针指向本函数持有的有效缓冲区，宿主只读。
                let n = unsafe { f(bytes.as_ptr(), bytes.len()) };
                (n > 0).then(|| serde_json::from_slice(&take(n)).unwrap_or(Value::Null))
            }

            fn call_result(
                f: unsafe extern "C" fn(*const u8, usize) -> i64,
                args: &Value,
            ) -> Result<Value, PluginError> {
                crate::unwrap_result(call_json(f, args).unwrap_or(Value::Null))
            }

            /// 数据面状态字（§5.3）→ `Ok(Some(n))` / `Ok(None)` / `Err`。
            fn status(r: i64) -> Result<Option<usize>, PluginError> {
                match r {
                    STATUS_NONE => Ok(None),
                    n if n >= 0 => Ok(Some(n as usize)),
                    n => Err(PluginError::from_json(
                        &serde_json::from_slice(&take(-n)).unwrap_or(Value::Null),
                    )),
                }
            }

            /// 宿主能力的安全封装（WIT `interface host` 与 `host-local-probe`）。
            pub mod host {
                use super::*;

                /// 日志。`level`：0=trace 1=debug 2=info 3=warn 4=error。
                pub fn log(level: u8, message: &str) {
                    let args = json!({"level": level, "target": "plugin", "message": message, "fields": {}});
                    call_json(host_log, &args);
                }

                /// 读取设置。
                pub fn settings(
                    module_id: &str,
                    scope_id: Option<&str>,
                ) -> Result<Value, PluginError> {
                    call_result(
                        host_settings,
                        &json!({"module-id": module_id, "scope-id": scope_id}),
                    )
                }

                /// 发布事件。
                pub fn emit(module_id: &str, event: &Value) {
                    call_json(host_emit, &json!({"module-id": module_id, "event": event}));
                }

                /// 受控休眠（挂起插件，不阻塞宿主线程）。
                pub fn sleep_ms(ms: u64) {
                    call_json(host_sleep_ms, &json!({"ms": ms}));
                }

                /// 经宿主发 HTTP；`req` 为 WIT `http-request` 对象，返回 `http-response` 对象（`body` 为句柄）。
                pub fn http_send(req: &Value) -> Result<Value, PluginError> {
                    call_result(host_http_send, &json!({"req": req}))
                }

                /// 字节 → 句柄。
                pub fn body_from_bytes(data: &[u8]) -> u32 {
                    // SAFETY: 宿主只读该缓冲区。
                    unsafe { host_body_from_bytes(data.as_ptr(), data.len()) }
                }

                /// 读一块；`Ok(None)` 为流结束。
                pub fn body_read_chunk(
                    body: u32,
                    buf: &mut [u8],
                ) -> Result<Option<usize>, PluginError> {
                    // SAFETY: 宿主只在 [buf, buf+len) 内写。
                    status(unsafe { host_body_read_chunk(body, buf.as_mut_ptr(), buf.len()) })
                }

                /// 读完整条流并释放句柄（出错时同样释放句柄，避免宿主侧句柄泄漏）。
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

                /// 新建管道，返回 `(读句柄, 写句柄)`。
                pub fn body_new_pipe() -> (u32, u32) {
                    // SAFETY: 无指针参数。
                    let r = unsafe { host_body_new_pipe() };
                    ((r >> 32) as u32, r as u32)
                }

                /// 写一块；管道满时挂起（背压）。
                pub fn body_write_chunk(writer: u32, data: &[u8]) -> Result<(), PluginError> {
                    // SAFETY: 宿主只读该缓冲区。
                    status(unsafe { host_body_write_chunk(writer, data.as_ptr(), data.len()) })
                        .map(|_| ())
                }

                /// 结束写端；`err` 非空时下游收到带错误的流结尾。
                pub fn body_finish(writer: u32, err: Option<&PluginError>) {
                    let bytes =
                        err.map(|e| serde_json::to_vec(&e.to_json()).unwrap_or_default());
                    let (p, n) = bytes
                        .as_ref()
                        .map_or((std::ptr::null(), 0), |b| (b.as_ptr(), b.len()));
                    // SAFETY: 宿主只读该缓冲区。
                    unsafe { host_body_finish(writer, p, n) }
                }

                /// 释放读句柄。
                pub fn body_drop(body: u32) {
                    // SAFETY: 无指针参数。
                    unsafe { host_body_drop(body) }
                }

                /// 从宿主 KeyPool 领一把 Key，返回 `(key_id, secret)`。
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

                /// 回报 Key 使用结果：`outcome` 为 `ok` / `rate-limited` / `transient-error` / `unauthorized`。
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

                /// 经能力槽位总线调用另一个槽位（须在 `use_slots` 中声明）。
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

                /// 读隔离存储；键不存在返回 `None`。
                pub fn storage_read(key: &str) -> Result<Option<Vec<u8>>, PluginError> {
                    // SAFETY: 宿主只读该缓冲区。
                    match status(unsafe { host_storage_read(key.as_ptr(), key.len()) })? {
                        None => Ok(None),
                        Some(0) => Ok(Some(Vec::new())),
                        Some(n) => Ok(Some(take(n as i64))),
                    }
                }

                /// 写隔离存储。
                pub fn storage_write(key: &str, data: &[u8]) -> Result<(), PluginError> {
                    // SAFETY: 宿主只读两段缓冲区。
                    status(unsafe {
                        host_storage_write(key.as_ptr(), key.len(), data.as_ptr(), data.len())
                    })
                    .map(|_| ())
                }

                /// 删除隔离存储中的键。
                pub fn storage_delete(key: &str) -> Result<(), PluginError> {
                    // SAFETY: 宿主只读该缓冲区。
                    status(unsafe { host_storage_delete(key.as_ptr(), key.len()) }).map(|_| ())
                }

                define_browser_wrappers!($has_browser);
                /// 本地只读探测：路径是否存在（仅 `skills` / `agent` 插件）。
                pub fn path_exists(virtual_path: &str) -> Result<bool, PluginError> {
                    call_result(probe_path_exists, &json!({"virtual-path": virtual_path}))
                        .map(|v| v.as_bool().unwrap_or(false))
                }

                /// 本地只读探测：读文本文件。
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

                /// 本地只读探测：列目录。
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

                /// 本地只读探测：在 `PATH` 中定位二进制。
                pub fn probe_binary(binary_name: &str) -> Result<Option<Value>, PluginError> {
                    call_result(probe_probe_binary, &json!({"binary-name": binary_name}))
                        .map(|v| (!v.is_null()).then_some(v))
                }

                /// 提前返回（§5.6）：先把完整返回值交给宿主，函数随后必须以 `None` 结束。
                pub fn early_return(value: &Value) {
                    let bytes = serde_json::to_vec(value).unwrap_or_default();
                    // SAFETY: 宿主复制后即返回，缓冲区在调用期间有效。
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
    "zenpie:abi@1.0",
    false
);

define_guest_abi!(
    v1_1,
    "zenpie:plugin/host@1.1.0",
    "zenpie:plugin/host-local-probe@1.1.0",
    "zenpie:abi@1.1",
    false
);

define_guest_abi!(
    v1_2,
    "zenpie:plugin/host@1.2.0",
    "zenpie:plugin/host-local-probe@1.2.0",
    "zenpie:abi@1.2",
    true
);
/// 默认导出 ABI `1.0` 入口，保持全部存量 `1.0` 插件源码零改动兼容。
pub use v1_0::{dispatch, host, init};
