//! wasmi spike 的插件侧：手写一份最小 SDK 胶水，严格按 docs/specs/core-wasm-abi.md 实现。
//!
//! 真实 SDK 会由 `zenpie_plugin::export_plugin!` 生成这些胶水；这里手写，是为了验证 ABI 本身。

use serde_json::{Value, json};
use std::alloc::{Layout, alloc, dealloc};

// ---------------------------------------------------------------- §2 自定义段

const ABI_JSON: &str = r#"{"abi":"0.1","wit":"zenpie:plugin@0.1.0","worlds":["provider-plugin","websearch-plugin","observer-plugin"],"sdk":"zenpie-spike-guest/0.0.0"}"#;

#[unsafe(link_section = "zenpie:abi")]
#[used]
static ZENPIE_ABI: [u8; ABI_JSON.len()] = {
    let src = ABI_JSON.as_bytes();
    let mut out = [0u8; ABI_JSON.len()];
    let mut i = 0;
    while i < src.len() {
        out[i] = src[i];
        i += 1;
    }
    out
};

// ---------------------------------------------------------------- §3 导入

#[link(wasm_import_module = "zenpie:plugin/host@0.1.0")]
unsafe extern "C" {
    #[link_name = "log"]
    fn host_log(ptr: *const u8, len: usize) -> i64;
    #[link_name = "settings"]
    fn host_settings(ptr: *const u8, len: usize) -> i64;
    #[link_name = "sleep-ms"]
    fn host_sleep_ms(ptr: *const u8, len: usize) -> i64;
    #[link_name = "http-send"]
    fn host_http_send(ptr: *const u8, len: usize) -> i64;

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
}

#[link(wasm_import_module = "zenpie:abi@0.1")]
unsafe extern "C" {
    #[link_name = "take"]
    fn abi_take(ptr: *mut u8, len: usize);
    #[link_name = "return"]
    fn abi_return(ptr: *const u8, len: usize);
}

const NONE: i64 = i64::MIN;

// ---------------------------------------------------------------- §1 运行时导出

#[unsafe(no_mangle)]
pub extern "C" fn zenpie_alloc(size: usize, align: usize) -> *mut u8 {
    if size == 0 {
        return align as *mut u8;
    }
    match Layout::from_size_align(size, align) {
        Ok(layout) => unsafe { alloc(layout) },
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn zenpie_free(ptr: *mut u8, size: usize, align: usize) {
    if size == 0 {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(size, align) {
        unsafe { dealloc(ptr, layout) }
    }
}

// ---------------------------------------------------------------- 胶水

/// 接管宿主经 zenpie_alloc(n, 1) 写入的参数缓冲区（所有权转交插件，§6）。
fn take_args(ptr: *mut u8, len: usize) -> Value {
    let bytes = unsafe { Vec::from_raw_parts(ptr, len, len) };
    serde_json::from_slice(&bytes).expect("ABI 违规：参数不是合法 JSON")
}

/// 把返回载荷交给宿主：高 32 位指针、低 32 位长度，宿主复制后调用 zenpie_free（§5.1）。
fn ret(value: &Value) -> i64 {
    let bytes = serde_json::to_vec(value).unwrap().into_boxed_slice();
    let len = bytes.len();
    let ptr = Box::into_raw(bytes) as *mut u8;
    (((ptr as u32) as i64) << 32) | len as i64
}

/// 从收件箱取回 n 字节（§5.2）。
fn take(n: i64) -> Vec<u8> {
    let n = n as usize;
    let mut buf = Vec::with_capacity(n);
    unsafe {
        abi_take(buf.as_mut_ptr(), n);
        buf.set_len(n);
    }
    buf
}

/// JSON 约定的宿主导入：参数对象 → 完整 WIT 返回值 JSON。
fn call_json(f: unsafe extern "C" fn(*const u8, usize) -> i64, args: &Value) -> Option<Value> {
    let bytes = serde_json::to_vec(args).unwrap();
    let n = unsafe { f(bytes.as_ptr(), bytes.len()) };
    (n > 0).then(|| serde_json::from_slice(&take(n)).unwrap())
}

fn ok_value(envelope: Value) -> Value {
    match envelope {
        Value::Object(mut map) if map.contains_key("ok") => map.remove("ok").unwrap(),
        other => panic!("宿主返回错误：{other}"),
    }
}

fn log(message: &str) {
    let args = json!({"level": 2, "target": "spike", "message": message, "fields": {}});
    call_json(host_log, &args);
}

fn init() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // §5.5：panic = abort 即陷阱，先把信息交给宿主再中止。
        std::panic::set_hook(Box::new(|info| log(&format!("panic: {info}"))));
    });
}

/// body-read-chunk：OK(n) 为写入字节数，NONE 为流结束，负数为错误（§5.3）。
fn read_chunk(body: u32, buf: &mut [u8]) -> Option<usize> {
    let r = unsafe { host_body_read_chunk(body, buf.as_mut_ptr(), buf.len()) };
    match r {
        NONE => None,
        n if n >= 0 => Some(n as usize),
        n => panic!(
            "body-read-chunk 失败：{}",
            String::from_utf8_lossy(&take(-n))
        ),
    }
}

fn write_chunk(writer: u32, data: &[u8]) {
    let r = unsafe { host_body_write_chunk(writer, data.as_ptr(), data.len()) };
    if r < 0 {
        panic!(
            "body-write-chunk 失败：{}",
            String::from_utf8_lossy(&take(-r))
        );
    }
}

fn read_all(body: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    while let Some(n) = read_chunk(body, &mut buf) {
        out.extend_from_slice(&buf[..n]);
    }
    unsafe { host_body_drop(body) };
    out
}

// ---------------------------------------------------------------- 导出：observer

#[unsafe(export_name = "zenpie:plugin/observer@0.1.0#flush")]
pub extern "C" fn observer_flush(ptr: *mut u8, len: usize) -> i64 {
    init();
    let _ = take_args(ptr, len);
    ret(&json!({"ok": null}))
}

#[unsafe(export_name = "zenpie:plugin/observer@0.1.0#on-event")]
pub extern "C" fn observer_on_event(ptr: *mut u8, len: usize) -> i64 {
    init();
    let args = take_args(ptr, len);
    let n = args["payload"].as_object().map(|m| m.len()).unwrap_or(0);
    std::hint::black_box(n);
    ret(&json!({"ok": null}))
}

// ---------------------------------------------------------------- 导出：websearch（请求-响应型）

#[unsafe(export_name = "zenpie:plugin/websearch@0.1.0#search")]
pub extern "C" fn websearch_search(ptr: *mut u8, len: usize) -> i64 {
    init();
    let args = take_args(ptr, len);
    let query = args["query"]["query"]
        .as_str()
        .unwrap_or_default()
        .to_owned();

    let req = json!({"req": {
        "method": "POST",
        "url": "https://api.example.com/search",
        "headers": [],
        "body": null,
        "timeout-ms": 10000,
    }});
    let resp = ok_value(call_json(host_http_send, &req).unwrap());
    let body = resp["body"].as_u64().unwrap() as u32;
    let upstream: Value = serde_json::from_slice(&read_all(body)).unwrap();

    // 典型的结果裁剪：只保留标题、链接与摘要前 200 字符
    let items: Vec<Value> = upstream["results"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|r| {
                    let snippet: String = r["content"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .take(200)
                        .collect();
                    json!({"title": r["title"], "url": r["url"], "snippet": snippet})
                })
                .collect()
        })
        .unwrap_or_default();
    ret(&json!({"ok": {"query": query, "items": items}}))
}

// ---------------------------------------------------------------- 导出：provider.call（流式改写 + 提前返回）

/// OpenAI chat.completion.chunk → 另一种 SSE 方言（模拟协议转换的典型工作量）。
fn transform_event(data: &str) -> Option<Vec<u8>> {
    if data == "[DONE]" {
        return Some(b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_vec());
    }
    let v: Value = serde_json::from_str(data).ok()?;
    let text = v["choices"][0]["delta"]["content"]
        .as_str()
        .unwrap_or_default();
    let out = json!({
        "type": "content_block_delta",
        "index": 0,
        "delta": {"type": "text_delta", "text": text},
    });
    let mut buf = b"event: content_block_delta\ndata: ".to_vec();
    serde_json::to_writer(&mut buf, &out).ok()?;
    buf.extend_from_slice(b"\n\n");
    Some(buf)
}

#[unsafe(export_name = "zenpie:plugin/provider@0.1.0#call")]
pub extern "C" fn provider_call(ptr: *mut u8, len: usize) -> i64 {
    init();
    let args = take_args(ptr, len);
    let req = json!({"req": args["req"]});
    let resp = ok_value(call_json(host_http_send, &req).unwrap());
    let upstream = resp["body"].as_u64().unwrap() as u32;

    // 1. 建管道，先把响应头与读端交还宿主（提前返回），宿主即可开始向客户端推流
    let pipe = unsafe { host_body_new_pipe() };
    let (reader, writer) = ((pipe >> 32) as u32, pipe as u32);
    let early = serde_json::to_vec(&json!({"ok": {
        "status": 200,
        "headers": [{"name": "content-type", "value": "dGV4dC9ldmVudC1zdHJlYW0="}],
        "body": reader,
    }}))
    .unwrap();
    unsafe { abi_return(early.as_ptr(), early.len()) };

    // 2. 逐块读上游、按 SSE 事件切分、转换、写管道
    let mut buf = vec![0u8; 16 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    while let Some(n) = read_chunk(upstream, &mut buf) {
        pending.extend_from_slice(&buf[..n]);
        while let Some(pos) = pending.windows(2).position(|w| w == b"\n\n") {
            let event: Vec<u8> = pending.drain(..pos + 2).collect();
            let line = std::str::from_utf8(&event).unwrap_or_default().trim();
            if let Some(data) = line.strip_prefix("data: ") {
                if let Some(out) = transform_event(data) {
                    write_chunk(writer, &out);
                }
            }
        }
    }
    unsafe {
        host_body_drop(upstream);
        host_body_finish(writer, std::ptr::null(), 0);
    }
    0 // 已经提前返回过，这里必须返回 0
}

// ---------------------------------------------------------------- spike 专用导出（不在 WIT 内）

/// 连续调用 n 次 JSON 导入，测「导入 + take」往返开销；sleep = true 时每次都挂起。
#[unsafe(export_name = "zenpie:spike#bench-json-imports")]
pub extern "C" fn bench_json_imports(ptr: *mut u8, len: usize) -> i64 {
    init();
    let args = take_args(ptr, len);
    let n = args["n"].as_u64().unwrap_or(1);
    let sleep = args["sleep"].as_bool().unwrap_or(false);
    let call = json!({"module-id": "spike", "scope-id": null});
    let mut total = 0usize;
    for _ in 0..n {
        let v = if sleep {
            call_json(host_sleep_ms, &json!({"ms": 0}))
        } else {
            call_json(host_settings, &call)
        };
        total += v.map(|v| v.to_string().len()).unwrap_or(0);
    }
    ret(&json!({"ok": total}))
}

/// 死循环：验证 fuel 分片能打断纯计算并保持其他任务的响应。
#[unsafe(export_name = "zenpie:spike#spin")]
pub extern "C" fn spin(ptr: *mut u8, len: usize) -> i64 {
    init();
    let _ = take_args(ptr, len);
    let mut x: u64 = 0;
    loop {
        x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
    }
}

/// 纯计算基准：JSON 序列化 + 反序列化 rounds 轮，用于标定 fuel 与墙钟的换算。
#[unsafe(export_name = "zenpie:spike#compute")]
pub extern "C" fn compute(ptr: *mut u8, len: usize) -> i64 {
    init();
    let args = take_args(ptr, len);
    let rounds = args["rounds"].as_u64().unwrap_or(1);
    let doc = args["doc"].clone();
    let mut acc = 0usize;
    for _ in 0..rounds {
        let s = serde_json::to_string(&doc).unwrap();
        let v: Value = serde_json::from_str(&s).unwrap();
        acc += v.as_object().map(|m| m.len()).unwrap_or(0) + s.len();
    }
    ret(&json!({"ok": acc}))
}

#[unsafe(export_name = "zenpie:spike#panic")]
pub extern "C" fn do_panic(ptr: *mut u8, len: usize) -> i64 {
    init();
    let _ = take_args(ptr, len);
    panic!("spike 故意触发的 panic");
}

#[cfg(feature = "fat")]
#[unsafe(export_name = "zenpie:spike#regex")]
pub extern "C" fn do_regex(ptr: *mut u8, len: usize) -> i64 {
    init();
    let args = take_args(ptr, len);
    let re = regex::Regex::new(args["pattern"].as_str().unwrap()).unwrap();
    let hits = re.find_iter(args["text"].as_str().unwrap()).count();
    ret(&json!({"ok": hits}))
}
