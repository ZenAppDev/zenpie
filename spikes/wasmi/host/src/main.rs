//! wasmi spike 宿主侧：按 docs/specs/core-wasm-abi.md 实现最小宿主，并输出实测数据。
//!
//! 跑法：先在 ../guest 编出 artifacts/guest-{small,fat}.wasm（见 ../README.md），再 `cargo run --release`。

use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use wasmi::errors::HostError;
use wasmi::{
    Caller, CompilationMode, Config, Engine, Error, Instance, Linker, Memory, Module,
    ResumableCall, Store, StoreLimits, StoreLimitsBuilder, TypedFunc, Val,
};

const NONE: i64 = i64::MIN;
const HOST: &str = "zenpie:plugin/host@0.1.0";
const ABI: &str = "zenpie:abi@0.1";
const ALLOWED_IMPORT_MODULES: [&str; 3] = [HOST, "zenpie:plugin/host-local-probe@0.1.0", ABI];

// ============================================================ 宿主状态

/// 挂起信号：宿主函数返回它，wasmi 产生可恢复的 HostTrap（core-wasm-abi.md §5.4）。
#[derive(Debug)]
struct Suspend;
impl fmt::Display for Suspend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("suspend")
    }
}
impl HostError for Suspend {}

/// ABI 违规：按陷阱处理（§5.5）。
#[derive(Debug)]
struct AbiViolation(String);
impl fmt::Display for AbiViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ABI 违规：{}", self.0)
    }
}
impl HostError for AbiViolation {}

fn violation(msg: impl Into<String>) -> Error {
    Error::host(AbiViolation(msg.into()))
}

/// 挂起后由驱动器在 tokio 上异步完成的操作。
enum Op {
    Sleep,
    HttpSend { url: String },
    ReadChunk { body: u32, ptr: u32, cap: u32 },
    WriteChunk { writer: u32, data: Vec<u8> },
    Return(Vec<u8>),
}

enum Body {
    /// 模拟网络：每次读取吐出一个网络分片（预生成、共享，避免把造数据的成本算进 ABI）
    Upstream(std::sync::Arc<Vec<Vec<u8>>>, usize, VecDeque<Vec<u8>>),
    Pipe(mpsc::Receiver<Vec<u8>>),
}

struct HostState {
    memory: Option<Memory>,
    limits: StoreLimits,
    inbox: Option<Vec<u8>>,
    pending: Option<Op>,
    bodies: HashMap<u32, Body>,
    writers: HashMap<u32, mpsc::Sender<Vec<u8>>>,
    next_handle: u32,
    logs: Vec<String>,
    sse: std::sync::Arc<Vec<Vec<u8>>>,
    search: std::sync::Arc<Vec<Vec<u8>>>,
}

impl HostState {
    fn new() -> Self {
        Self {
            memory: None,
            limits: StoreLimitsBuilder::new().memory_size(64 << 20).build(),
            inbox: None,
            pending: None,
            bodies: HashMap::new(),
            writers: HashMap::new(),
            next_handle: 1,
            logs: Vec::new(),
            sse: Default::default(),
            search: std::sync::Arc::new(
                fake_search_body()
                    .chunks(4096)
                    .map(|c| c.to_vec())
                    .collect(),
            ),
        }
    }
    fn handle(&mut self) -> u32 {
        self.next_handle += 1;
        self.next_handle
    }
    fn put_inbox(&mut self, bytes: Vec<u8>) -> i64 {
        let n = bytes.len() as i64;
        self.inbox = Some(bytes);
        n
    }
}

fn read_mem(caller: &Caller<'_, HostState>, ptr: i32, len: i32) -> Result<Vec<u8>, Error> {
    let mem = caller
        .data()
        .memory
        .ok_or_else(|| violation("缺少 memory 导出"))?;
    let mut buf = vec![0u8; len as u32 as usize];
    mem.read(caller, ptr as u32 as usize, &mut buf)
        .map_err(|e| violation(format!("越界读：{e}")))?;
    Ok(buf)
}

fn read_json(caller: &Caller<'_, HostState>, ptr: i32, len: i32) -> Result<Value, Error> {
    let bytes = read_mem(caller, ptr, len)?;
    serde_json::from_slice(&bytes).map_err(|e| violation(format!("参数不是合法 JSON：{e}")))
}

fn suspend(caller: &mut Caller<'_, HostState>, op: Op) -> Result<i64, Error> {
    caller.data_mut().pending = Some(op);
    Err(Error::host(Suspend))
}

// ============================================================ 链接器（宿主导入实现）

fn build_linker(engine: &Engine) -> Linker<HostState> {
    let mut l = Linker::<HostState>::new(engine);

    // ---- JSON 约定（§5.2）
    l.func_wrap(
        HOST,
        "log",
        |c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let v = read_json(&c, p, n)?;
            let mut c = c;
            c.data_mut()
                .logs
                .push(v["message"].as_str().unwrap_or_default().to_owned());
            Ok(0)
        },
    )
    .unwrap();
    l.func_wrap(
        HOST,
        "settings",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let _ = read_json(&c, p, n)?;
            let out = br#"{"ok":{"region":"us","max_results":5}}"#.to_vec();
            Ok(c.data_mut().put_inbox(out))
        },
    )
    .unwrap();
    l.func_wrap(
        HOST,
        "sleep-ms",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let _ = read_json(&c, p, n)?;
            suspend(&mut c, Op::Sleep)
        },
    )
    .unwrap();
    l.func_wrap(
        HOST,
        "http-send",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<i64, Error> {
            let v = read_json(&c, p, n)?;
            let url = v["req"]["url"]
                .as_str()
                .ok_or_else(|| violation("缺少 req.url"))?
                .to_owned();
            suspend(&mut c, Op::HttpSend { url })
        },
    )
    .unwrap();

    // ---- 数据面原始字节约定（§5.3）
    l.func_wrap(
        HOST,
        "body-read-chunk",
        |mut c: Caller<'_, HostState>, b: i32, p: i32, cap: i32| -> Result<i64, Error> {
            suspend(
                &mut c,
                Op::ReadChunk {
                    body: b as u32,
                    ptr: p as u32,
                    cap: cap as u32,
                },
            )
        },
    )
    .unwrap();
    l.func_wrap(
        HOST,
        "body-new-pipe",
        |mut c: Caller<'_, HostState>| -> i64 {
            let (tx, rx) = mpsc::channel(16);
            let s = c.data_mut();
            let (r, w) = (s.handle(), s.handle());
            s.bodies.insert(r, Body::Pipe(rx));
            s.writers.insert(w, tx);
            ((r as i64) << 32) | w as i64
        },
    )
    .unwrap();
    l.func_wrap(HOST, "body-write-chunk", |mut c: Caller<'_, HostState>, w: i32, p: i32, n: i32| -> Result<i64, Error> {
        let data = read_mem(&c, p, n)?;
        let tx = c.data().writers.get(&(w as u32)).cloned().ok_or_else(|| violation("未知写句柄"))?;
        match tx.try_send(data) {
            Ok(()) => Ok(0),
            // 下游消费慢：挂起等待，形成背压
            Err(mpsc::error::TrySendError::Full(data)) => suspend(&mut c, Op::WriteChunk { writer: w as u32, data }),
            Err(mpsc::error::TrySendError::Closed(_)) => {
                let err = br#"{"code":"refused","message":"downstream closed","retry-after-ms":null}"#.to_vec();
                Ok(-c.data_mut().put_inbox(err))
            }
        }
    })
    .unwrap();
    l.func_wrap(
        HOST,
        "body-finish",
        |mut c: Caller<'_, HostState>, w: i32, _p: i32, _n: i32| {
            c.data_mut().writers.remove(&(w as u32));
        },
    )
    .unwrap();
    l.func_wrap(HOST, "body-drop", |mut c: Caller<'_, HostState>, b: i32| {
        c.data_mut().bodies.remove(&(b as u32));
    })
    .unwrap();

    // ---- ABI 运行时（§5.2 收件箱、提前返回）
    l.func_wrap(
        ABI,
        "take",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<(), Error> {
            let data = c
                .data_mut()
                .inbox
                .take()
                .ok_or_else(|| violation("收件箱为空"))?;
            if data.len() != n as u32 as usize {
                return Err(violation("take 长度与收件箱不符"));
            }
            let mem = c.data().memory.unwrap();
            mem.write(&mut c, p as u32 as usize, &data)
                .map_err(|e| violation(format!("越界写：{e}")))
        },
    )
    .unwrap();
    l.func_wrap(
        ABI,
        "return",
        |mut c: Caller<'_, HostState>, p: i32, n: i32| -> Result<(), Error> {
            let bytes = read_mem(&c, p, n)?;
            c.data_mut().pending = Some(Op::Return(bytes));
            Err(Error::host(Suspend))
        },
    )
    .unwrap();
    l
}

// ============================================================ 插件实例与驱动器

struct Plugin {
    store: Store<HostState>,
    instance: Instance,
    alloc: TypedFunc<(i32, i32), i32>,
    free: TypedFunc<(i32, i32, i32), ()>,
}

impl Plugin {
    fn new(engine: &Engine, linker: &Linker<HostState>, module: &Module) -> Self {
        let mut store = Store::new(engine, HostState::new());
        store.limiter(|s| &mut s.limits);
        store.set_fuel(u64::MAX / 2).unwrap();
        let instance = linker
            .instantiate_and_start(&mut store, module)
            .expect("实例化失败");
        let memory = instance
            .get_memory(&store, "memory")
            .expect("缺少 memory 导出");
        store.data_mut().memory = Some(memory);
        let alloc = instance.get_typed_func(&store, "zenpie_alloc").unwrap();
        let free = instance.get_typed_func(&store, "zenpie_free").unwrap();
        Self {
            store,
            instance,
            alloc,
            free,
        }
    }
}

#[derive(Clone, Copy)]
struct CallOpts {
    /// 每个 fuel 分片的大小；用完后让出 tokio 线程再续
    slice: u64,
    /// 墙钟超时
    deadline: Duration,
}

impl Default for CallOpts {
    fn default() -> Self {
        Self {
            slice: 10_000_000,
            deadline: Duration::from_secs(15),
        }
    }
}

#[derive(Default, Debug)]
struct CallStats {
    fuel: u64,
    suspends: u64,
    slices: u64,
}

#[derive(Debug)]
#[allow(dead_code, reason = "字段只在 Debug 输出里使用")]
enum CallError {
    Trap(String),
    /// 超时终止；附带已执行的 fuel 分片数
    Timeout(u64),
}

type Early = oneshot::Sender<(Vec<u8>, Option<mpsc::Receiver<Vec<u8>>>)>;

/// 调用一个导出：分配参数 → call_resumable → 处理挂起 / fuel 分片 → 取回返回值（§5.1）。
async fn call_export(
    p: &mut Plugin,
    name: &str,
    args: &[u8],
    opts: CallOpts,
    mut early: Option<Early>,
) -> Result<(Option<Vec<u8>>, CallStats), CallError> {
    let mut st = CallStats::default();
    let start = Instant::now();
    let store = &mut p.store;
    store.set_fuel(u64::MAX / 2).unwrap();
    let ptr = p
        .alloc
        .call(&mut *store, (args.len() as i32, 1))
        .map_err(|e| CallError::Trap(e.to_string()))?;
    let mem = store.data().memory.unwrap();
    mem.write(&mut *store, ptr as u32 as usize, args).unwrap();

    let func = p
        .instance
        .get_func(&*store, name)
        .ok_or_else(|| CallError::Trap(format!("缺少导出 {name}")))?;
    let mut out = [Val::I64(0)];
    store.set_fuel(opts.slice).unwrap();
    let mut rc = func.call_resumable(
        &mut *store,
        &[Val::I32(ptr), Val::I32(args.len() as i32)],
        &mut out,
    );
    loop {
        match rc {
            Ok(ResumableCall::Finished) => {
                st.fuel += opts.slice - store.get_fuel().unwrap();
                break;
            }
            Ok(ResumableCall::HostTrap(h)) => {
                st.fuel += opts.slice - store.get_fuel().unwrap();
                if h.host_error().downcast_ref::<Suspend>().is_none() {
                    return Err(CallError::Trap(h.host_error().to_string()));
                }
                st.suspends += 1;
                let op = store.data_mut().pending.take().expect("挂起但没有待办操作");
                let r = run_op(store, op, &mut early).await;
                store.set_fuel(opts.slice).unwrap();
                let inputs: Vec<Val> = r.map(|v| vec![Val::I64(v)]).unwrap_or_default();
                rc = h.resume(&mut *store, &inputs, &mut out);
            }
            Ok(ResumableCall::OutOfFuel(f)) => {
                st.fuel += opts.slice - store.get_fuel().unwrap();
                st.slices += 1;
                if start.elapsed() > opts.deadline {
                    return Err(CallError::Timeout(st.slices)); // 实例作废（§5.5）
                }
                tokio::task::yield_now().await;
                store.set_fuel(opts.slice).unwrap();
                rc = f.resume(&mut *store, &mut out);
            }
            Err(e) => return Err(CallError::Trap(e.to_string())),
        }
    }
    store.data_mut().inbox = None;
    let r = match out[0] {
        Val::I64(r) => r as u64,
        _ => unreachable!(),
    };
    if r == 0 {
        return Ok((None, st));
    }
    let (rp, rn) = ((r >> 32) as u32, (r & 0xFFFF_FFFF) as u32);
    let mut buf = vec![0u8; rn as usize];
    mem.read(&*store, rp as usize, &mut buf)
        .map_err(|e| CallError::Trap(e.to_string()))?;
    store.set_fuel(u64::MAX / 2).unwrap();
    p.free
        .call(&mut *store, (rp as i32, rn as i32, 1))
        .map_err(|e| CallError::Trap(e.to_string()))?;
    Ok((Some(buf), st))
}

async fn run_op(store: &mut Store<HostState>, op: Op, early: &mut Option<Early>) -> Option<i64> {
    match op {
        Op::Sleep => {
            tokio::task::yield_now().await;
            Some(0)
        }
        Op::HttpSend { url } => {
            tokio::task::yield_now().await; // 模拟网络往返的挂起点
            let s = store.data_mut();
            let chunks = if url.contains("search") {
                s.search.clone()
            } else {
                s.sse.clone()
            };
            let h = s.handle();
            s.bodies
                .insert(h, Body::Upstream(chunks, 0, VecDeque::new()));
            let env = serde_json::to_vec(&json!({"ok": {"status": 200, "headers": [], "body": h}}))
                .unwrap();
            Some(s.put_inbox(env))
        }
        Op::ReadChunk { body, ptr, cap } => {
            tokio::task::yield_now().await; // 每个网络分片都算一次挂起：按最坏情况计
            let chunk = match store.data_mut().bodies.get_mut(&body) {
                Some(Body::Upstream(all, i, rest)) => rest.pop_front().or_else(|| {
                    let c = all.get(*i).cloned();
                    *i += 1;
                    c
                }),
                Some(Body::Pipe(rx)) => rx.recv().await,
                None => None,
            };
            let Some(mut chunk) = chunk else {
                return Some(NONE);
            };
            if chunk.len() > cap as usize {
                let rest = chunk.split_off(cap as usize);
                if let Some(Body::Upstream(_, _, q)) = store.data_mut().bodies.get_mut(&body) {
                    q.push_front(rest);
                }
            }
            let mem = store.data().memory.unwrap();
            mem.write(&mut *store, ptr as usize, &chunk).unwrap();
            Some(chunk.len() as i64)
        }
        Op::WriteChunk { writer, data } => {
            let tx = store.data().writers.get(&writer).cloned();
            match tx {
                Some(tx) if tx.send(data).await.is_ok() => Some(0),
                _ => Some(-store.data_mut().put_inbox(
                    br#"{"code":"refused","message":"closed","retry-after-ms":null}"#.to_vec(),
                )),
            }
        }
        Op::Return(bytes) => {
            let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            let pipe = v["ok"]["body"].as_u64().and_then(|h| {
                match store.data_mut().bodies.remove(&(h as u32)) {
                    Some(Body::Pipe(rx)) => Some(rx),
                    _ => None,
                }
            });
            if let Some(tx) = early.take() {
                let _ = tx.send((bytes, pipe));
            }
            None
        }
    }
}

// ============================================================ 假上游数据

fn fake_search_body() -> Vec<u8> {
    let results: Vec<Value> = (0..10)
        .map(|i| {
            json!({
                "title": format!("Result {i}: zenpie plugin runtime benchmark"),
                "url": format!("https://example.com/articles/{i}"),
                "content": "lorem ipsum dolor sit amet consectetur ".repeat(40),
                "score": 0.9 - i as f64 * 0.05,
            })
        })
        .collect();
    serde_json::to_vec(&json!({"query": "zenpie", "results": results})).unwrap()
}

fn sse_event(i: usize) -> Vec<u8> {
    let data = json!({
        "id": "chatcmpl-9x8y7z", "object": "chat.completion.chunk", "created": 1_765_000_000u64,
        "model": "gpt-4o-2024-08-06",
        "choices": [{"index": 0, "delta": {"content": format!(" token{i}")}, "finish_reason": null}],
    });
    format!("data: {data}\n\n").into_bytes()
}

/// 与 guest 同逻辑的原生实现，用来算解释器的倍率。
fn native_transform(data: &str) -> Option<Vec<u8>> {
    let v: Value = serde_json::from_str(data).ok()?;
    let text = v["choices"][0]["delta"]["content"]
        .as_str()
        .unwrap_or_default();
    let out = json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}});
    let mut buf = b"event: content_block_delta\ndata: ".to_vec();
    serde_json::to_writer(&mut buf, &out).ok()?;
    buf.extend_from_slice(b"\n\n");
    Some(buf)
}

fn native_search(body: &[u8]) -> Vec<u8> {
    let upstream: Value = serde_json::from_slice(body).unwrap();
    let items: Vec<Value> = upstream["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let snippet: String = r["content"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(200)
                .collect();
            json!({"title": r["title"], "url": r["url"], "snippet": snippet})
        })
        .collect();
    serde_json::to_vec(&json!({"ok": {"query": "zenpie", "items": items}})).unwrap()
}

// ============================================================ 统计工具

fn stats(mut v: Vec<f64>) -> (f64, f64, f64) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    (p(0.5), p(0.95), v[v.len() - 1])
}

fn us(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

fn engine(mode: CompilationMode) -> Engine {
    let mut c = Config::default();
    c.consume_fuel(true).compilation_mode(mode);
    Engine::new(&c)
}

fn rss_kb() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output();
    out.ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(0)
}

// ============================================================ 实测

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let small = std::fs::read("../artifacts/guest-small.wasm").expect("先编 guest，见 README");
    let fat =
        std::fs::read("../artifacts/guest-fat.wasm").expect("先编 guest --features fat，见 README");
    println!(
        "# wasmi spike 实测（wasmi 2.0.5，{}，{}）\n",
        std::env::consts::OS,
        std::env::consts::ARCH
    );

    // ---------------- M0 Stage 4 校验演示：自定义段 + 导入白名单
    println!("## M0 Stage 4 静态校验（零代码执行）\n");
    let eng = engine(CompilationMode::LazyTranslation);
    let t = Instant::now();
    let module = Module::new(&eng, &small).unwrap();
    let abi: Vec<String> = module
        .custom_sections()
        .filter(|s| s.name() == "zenpie:abi")
        .map(|s| String::from_utf8_lossy(s.data()).into_owned())
        .collect();
    let mut bad = Vec::new();
    let mut imports = Vec::new();
    for imp in module.imports() {
        imports.push(format!("{}::{}", imp.module(), imp.name()));
        if !ALLOWED_IMPORT_MODULES.contains(&imp.module()) {
            bad.push(imp.module().to_owned());
        }
    }
    let has_start = false; // wasmi 不暴露 start 段，真实实现用 wasmparser 预扫（见报告）
    println!("- zenpie:abi 段：{} 个，内容 {:?}", abi.len(), abi.first());
    println!("- 导入（{} 个）：{}", imports.len(), imports.join(", "));
    println!(
        "- 白名单外导入模块：{:?}；start 段：{has_start}；含编译耗时 {:.0} µs\n",
        bad,
        us(t.elapsed())
    );

    // ---------------- M1 Module::new 编译耗时
    println!("## M1 Module::new 耗时（20 次，中位 / p95 / 最大，ms）\n");
    println!("| 模块 | 大小 | Eager | LazyTranslation | Lazy |\n| --- | --- | --- | --- | --- |");
    for (label, bytes) in [("guest-small", &small), ("guest-fat", &fat)] {
        let mut row = format!("| {label} | {} KB |", bytes.len() / 1024);
        for mode in [
            CompilationMode::Eager,
            CompilationMode::LazyTranslation,
            CompilationMode::Lazy,
        ] {
            let eng = engine(mode);
            let samples: Vec<f64> = (0..20)
                .map(|_| {
                    let t = Instant::now();
                    std::hint::black_box(Module::new(&eng, bytes).unwrap());
                    t.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            let (m, p95, max) = stats(samples);
            row += &format!(" {m:.2} / {p95:.2} / {max:.2} |");
        }
        println!("{row}");
    }
    println!();

    // ---------------- M2 实例化与首调用
    println!("## M2 实例化与冷启动首调用（200 次，µs）\n");
    println!(
        "| 模式 | 实例化 中位 / p95 | 首次 flush 调用 中位 / p95 | 实例化后线性内存 |\n| --- | --- | --- | --- |"
    );
    for (label, mode) in [
        ("Eager", CompilationMode::Eager),
        ("LazyTranslation", CompilationMode::LazyTranslation),
    ] {
        let eng = engine(mode);
        let linker = build_linker(&eng);
        let mut inst = Vec::new();
        let mut first = Vec::new();
        let mut mem_kb = 0;
        for _ in 0..200 {
            // 每轮新编译，确保 LazyTranslation 的首调用包含翻译成本
            let module = Module::new(&eng, &small).unwrap();
            let t = Instant::now();
            let mut p = Plugin::new(&eng, &linker, &module);
            inst.push(us(t.elapsed()));
            mem_kb = p.store.data().memory.unwrap().data_size(&p.store) / 1024;
            let t = Instant::now();
            call_export(
                &mut p,
                "zenpie:plugin/observer@0.1.0#flush",
                b"{}",
                CallOpts::default(),
                None,
            )
            .await
            .unwrap();
            first.push(us(t.elapsed()));
        }
        let (a, b, _) = stats(inst);
        let (c, d, _) = stats(first);
        println!("| {label} | {a:.1} / {b:.1} | {c:.1} / {d:.1} | {mem_kb} KB |");
    }
    println!();

    // 后续实测统一用 LazyTranslation（wasmi 默认）
    let eng = engine(CompilationMode::LazyTranslation);
    let linker = build_linker(&eng);
    let module = Module::new(&eng, &small).unwrap();
    let mut p = Plugin::new(&eng, &linker, &module);

    // ---------------- M3 导出往返
    println!("## M3 导出调用往返（热实例，µs/次）\n");
    println!("| 调用 | 参数大小 | 中位 | p95 | fuel/次 |\n| --- | --- | --- | --- | --- |");
    let small_payload =
        serde_json::to_vec(&json!({"event-type": "req", "payload": {"a": 1}})).unwrap();
    let mid: serde_json::Map<String, Value> = (0..40)
        .map(|i| (format!("k{i}"), json!("v".repeat(20))))
        .collect();
    let mid_payload = serde_json::to_vec(&json!({"event-type": "req", "payload": mid})).unwrap();
    let big: serde_json::Map<String, Value> = (0..600)
        .map(|i| (format!("k{i}"), json!("v".repeat(20))))
        .collect();
    let big_payload = serde_json::to_vec(&json!({"event-type": "req", "payload": big})).unwrap();
    for (label, name, args) in [
        (
            "observer.flush",
            "zenpie:plugin/observer@0.1.0#flush",
            b"{}".to_vec(),
        ),
        (
            "observer.on-event",
            "zenpie:plugin/observer@0.1.0#on-event",
            small_payload,
        ),
        (
            "observer.on-event",
            "zenpie:plugin/observer@0.1.0#on-event",
            mid_payload,
        ),
        (
            "observer.on-event",
            "zenpie:plugin/observer@0.1.0#on-event",
            big_payload,
        ),
    ] {
        let mut v = Vec::new();
        let mut fuel = 0;
        for _ in 0..5000 {
            let t = Instant::now();
            let (_, st) = call_export(&mut p, name, &args, CallOpts::default(), None)
                .await
                .unwrap();
            v.push(us(t.elapsed()));
            fuel = st.fuel;
        }
        let (m, p95, _) = stats(v);
        println!(
            "| {label} | {} B | {m:.2} | {p95:.2} | {fuel} |",
            args.len()
        );
    }
    println!();

    // ---------------- M4 导入往返
    println!("## M4 宿主导入往返（单次导出内循环 10 000 次）\n");
    for (label, sleep) in [
        ("settings（同步，JSON + take）", false),
        ("sleep-ms（每次挂起 + 恢复）", true),
    ] {
        let args = serde_json::to_vec(&json!({"n": 10_000, "sleep": sleep})).unwrap();
        let t = Instant::now();
        let (_, st) = call_export(
            &mut p,
            "zenpie:spike#bench-json-imports",
            &args,
            CallOpts::default(),
            None,
        )
        .await
        .unwrap();
        let per = us(t.elapsed()) / 10_000.0;
        println!(
            "- {label}：{per:.2} µs/次（含插件侧 JSON 序列化与解析），挂起 {} 次，fuel/次 {}",
            st.suspends,
            st.fuel / 10_000
        );
    }
    println!();

    // ---------------- M5 请求-响应型插件
    println!(
        "## M5 websearch.search（上游 ~{} KB JSON，500 次）\n",
        fake_search_body().len() / 1024
    );
    let args = serde_json::to_vec(&json!({"query": {"query": "zenpie"}})).unwrap();
    let mut v = Vec::new();
    let mut fuel = 0;
    let mut susp = 0;
    for _ in 0..500 {
        let t = Instant::now();
        let (_, st) = call_export(
            &mut p,
            "zenpie:plugin/websearch@0.1.0#search",
            &args,
            CallOpts::default(),
            None,
        )
        .await
        .unwrap();
        v.push(us(t.elapsed()));
        fuel = st.fuel;
        susp = st.suspends;
    }
    let body = fake_search_body();
    let mut nv = Vec::new();
    for _ in 0..500 {
        let t = Instant::now();
        std::hint::black_box(native_search(&body));
        nv.push(us(t.elapsed()));
    }
    let (m, p95, _) = stats(v);
    let (nm, _, _) = stats(nv);
    println!("- wasmi：中位 {m:.1} µs，p95 {p95:.1} µs，fuel {fuel}，挂起 {susp} 次");
    println!("- 原生同逻辑：中位 {nm:.1} µs → 倍率 {:.1}x\n", m / nm);

    // ---------------- M6 流式改写
    let events = 2000;
    println!("## M6 provider.call 流式改写（{events} 个 SSE 事件，提前返回 + 背压管道）\n");
    p.store.data_mut().sse = std::sync::Arc::new((0..events).map(sse_event).collect());
    let args = serde_json::to_vec(&json!({"provider-id": "openai", "cred": {}, "req": {
        "method": "POST", "url": "https://api.openai.com/v1/chat/completions", "headers": [], "body": null, "timeout-ms": null}}))
    .unwrap();
    let mut rows = Vec::new();
    for _ in 0..5 {
        let (tx, rx) = oneshot::channel::<(Vec<u8>, Option<mpsc::Receiver<Vec<u8>>>)>();
        let start = Instant::now();
        let consumer = async move {
            let (_early, pipe) = rx.await.unwrap();
            let ttfb_head = start.elapsed();
            let mut pipe = pipe.unwrap();
            let mut first = None;
            let (mut n, mut bytes) = (0, 0);
            while let Some(c) = pipe.recv().await {
                first.get_or_insert(start.elapsed());
                n += 1;
                bytes += c.len();
            }
            (ttfb_head, first.unwrap(), n, bytes, start.elapsed())
        };
        let (res, (head, first, n, bytes, total)) = tokio::join!(
            call_export(
                &mut p,
                "zenpie:plugin/provider@0.1.0#call",
                &args,
                CallOpts::default(),
                Some(tx)
            ),
            consumer
        );
        let (_, st) = res.unwrap();
        rows.push((head, first, n, bytes, total, st));
    }
    let (head, first, n, bytes, total, st) = rows.pop().unwrap();
    // 基线 A：宿主直通（同样每块挂起一次、经同样的 channel）
    let chunks: Vec<Vec<u8>> = (0..events).map(sse_event).collect();
    let t = Instant::now();
    {
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(16);
        let prod = async {
            for c in chunks.iter().cloned() {
                tokio::task::yield_now().await;
                tx.send(c).await.unwrap();
            }
            drop(tx);
        };
        let cons = async { while rx.recv().await.is_some() {} };
        tokio::join!(prod, cons);
    }
    let passthrough = t.elapsed();
    // 基线 B：原生改写（同样的 transform 逻辑）
    let t = Instant::now();
    for c in &chunks {
        let s = std::str::from_utf8(c).unwrap().trim();
        std::hint::black_box(native_transform(s.strip_prefix("data: ").unwrap()));
    }
    let native = t.elapsed();
    println!(
        "- 响应头提前返回耗时 {:.0} µs，首个改写块到达 {:.0} µs",
        us(head),
        us(first)
    );
    println!(
        "- 共 {n} 块 / {} KB，总耗时 {:.1} ms → {:.2} µs/事件；fuel/事件 {}，挂起 {} 次",
        bytes / 1024,
        total.as_secs_f64() * 1e3,
        us(total) / events as f64,
        st.fuel / events as u64,
        st.suspends
    );
    println!(
        "- 基线·宿主直通：{:.2} µs/事件；基线·原生改写：{:.2} µs/事件",
        us(passthrough) / events as f64,
        us(native) / events as f64
    );
    println!(
        "- wasmi 改写相对直通的附加开销：{:.2} µs/事件\n",
        (us(total) - us(passthrough)) / events as f64
    );

    // ---------------- M7 fuel 标定
    println!("## M7 fuel 与墙钟换算（compute：JSON 序列化 + 解析）\n");
    let doc: serde_json::Map<String, Value> = (0..60)
        .map(|i| (format!("field_{i}"), json!({"n": i, "s": "x".repeat(16)})))
        .collect();
    for rounds in [100, 1000] {
        let args = serde_json::to_vec(&json!({"rounds": rounds, "doc": doc})).unwrap();
        let t = Instant::now();
        let (_, st) = call_export(
            &mut p,
            "zenpie:spike#compute",
            &args,
            CallOpts::default(),
            None,
        )
        .await
        .unwrap();
        let ms = t.elapsed().as_secs_f64() * 1e3;
        println!(
            "- rounds={rounds}：{ms:.1} ms，fuel {}，≈ {:.1} M fuel/ms",
            st.fuel,
            st.fuel as f64 / ms / 1e6
        );
    }
    // 单个大分片跑死循环：分片用尽即按超时终止，得到纯计算的 fuel 速率
    let mut spin = Plugin::new(&eng, &linker, &module);
    let spin_fuel = 300_000_000u64;
    let t = Instant::now();
    let r = call_export(
        &mut spin,
        "zenpie:spike#spin",
        b"{}",
        CallOpts {
            slice: spin_fuel,
            deadline: Duration::ZERO,
        },
        None,
    )
    .await;
    let ms = t.elapsed().as_secs_f64() * 1e3;
    println!(
        "- spin 死循环：{} M fuel 用时 {ms:.1} ms，≈ {:.1} M fuel/ms（结果 {:?}）\n",
        spin_fuel / 1_000_000,
        spin_fuel as f64 / ms / 1e6,
        r.err()
    );

    // ---------------- M8 fuel 分片抢占
    println!(
        "## M8 fuel 分片抢占（current_thread 运行时，spin 死循环 + 同线程另一实例每 1 ms 调一次 flush）\n"
    );
    println!(
        "| 分片 fuel | spin 被终止耗时（超时 200 ms） | 分片数 | 旁路任务 应醒→完成 中位 / p95 / 最大（µs） |\n| --- | --- | --- | --- |"
    );
    {
        // 基线：没有 spin 时旁路任务的「应醒→完成」延迟（主要是 tokio 定时器 1 ms 粒度）
        let mut other = Plugin::new(&eng, &linker, &module);
        let t = Instant::now();
        let mut lat = Vec::new();
        while t.elapsed() < Duration::from_millis(250) {
            let due = Instant::now() + Duration::from_millis(1);
            tokio::time::sleep_until(due.into()).await;
            call_export(
                &mut other,
                "zenpie:plugin/observer@0.1.0#flush",
                b"{}",
                CallOpts::default(),
                None,
            )
            .await
            .unwrap();
            lat.push(us(due.elapsed()));
        }
        let (m, p95, max) = stats(lat);
        println!("| 无 spin（基线） | — | — | {m:.0} / {p95:.0} / {max:.0} |");
    }
    for slice in [100_000u64, 1_000_000, 10_000_000, 1_000_000_000] {
        let mut spin = Plugin::new(&eng, &linker, &module);
        let mut other = Plugin::new(&eng, &linker, &module);
        let opts = CallOpts {
            slice,
            deadline: Duration::from_millis(200),
        };
        let t = Instant::now();
        let spin_fut = async {
            let r = call_export(&mut spin, "zenpie:spike#spin", b"{}", opts, None).await;
            (t.elapsed(), r)
        };
        // 旁路任务：每 1 ms 定时醒来调一次 flush；记录「应醒时刻 → 调用完成」的总延迟，
        // 其中包含被 spin 占住线程而推迟调度的时间。
        let probe = async {
            let mut lat = Vec::new();
            while t.elapsed() < Duration::from_millis(250) {
                let due = Instant::now() + Duration::from_millis(1);
                tokio::time::sleep_until(due.into()).await;
                call_export(
                    &mut other,
                    "zenpie:plugin/observer@0.1.0#flush",
                    b"{}",
                    CallOpts::default(),
                    None,
                )
                .await
                .unwrap();
                lat.push(us(due.elapsed()));
            }
            lat
        };
        let ((elapsed, r), lat) = tokio::join!(spin_fut, probe);
        let (verdict, slices) = match &r {
            Err(CallError::Timeout(n)) => ("Timeout".to_owned(), *n),
            other => (format!("{other:?}"), 0),
        };
        let (m, p95, max) = stats(lat);
        println!(
            "| {slice} | {:.1} ms（{verdict}） | {slices} | {m:.0} / {p95:.0} / {max:.0} |",
            elapsed.as_secs_f64() * 1e3
        );
    }
    println!();

    // ---------------- M9 panic 与实例作废
    println!("## M9 panic → 陷阱\n");
    let mut victim = Plugin::new(&eng, &linker, &module);
    let r = call_export(
        &mut victim,
        "zenpie:spike#panic",
        b"{}",
        CallOpts::default(),
        None,
    )
    .await;
    println!("- 调用结果：{:?}", r.err());
    println!(
        "- panic hook 经 log 导入带回的信息：{:?}",
        victim.store.data().logs.last()
    );
    let mut fresh = Plugin::new(&eng, &linker, &module);
    let ok = call_export(
        &mut fresh,
        "zenpie:plugin/observer@0.1.0#flush",
        b"{}",
        CallOpts::default(),
        None,
    )
    .await
    .is_ok();
    println!(
        "- 作废后从同一 Module 重新实例化并调用：{}\n",
        if ok { "成功" } else { "失败" }
    );

    // ---------------- M10 重入探针
    println!("## M10 重入探针：插件挂起期间宿主调用同一实例的 zenpie_alloc\n");
    let mut q = Plugin::new(&eng, &linker, &module);
    let args = serde_json::to_vec(&json!({"n": 1, "sleep": true})).unwrap();
    q.store.set_fuel(u64::MAX / 2).unwrap();
    let ptr = q.alloc.call(&mut q.store, (args.len() as i32, 1)).unwrap();
    let mem = q.store.data().memory.unwrap();
    mem.write(&mut q.store, ptr as usize, &args).unwrap();
    let func = q
        .instance
        .get_func(&q.store, "zenpie:spike#bench-json-imports")
        .unwrap();
    let mut out = [Val::I64(0)];
    let rc = func
        .call_resumable(
            &mut q.store,
            &[Val::I32(ptr), Val::I32(args.len() as i32)],
            &mut out,
        )
        .unwrap();
    match rc {
        ResumableCall::HostTrap(h) => {
            let re = q.alloc.call(&mut q.store, (64, 1));
            println!(
                "- 挂起期间调用 zenpie_alloc：{:?}",
                re.as_ref().map_err(|e| e.to_string())
            );
            q.store.data_mut().pending = None;
            let resumed = h.resume(&mut q.store, &[Val::I64(0)], &mut out);
            println!(
                "- 随后恢复原调用：{}",
                match resumed {
                    Ok(ResumableCall::Finished) => "正常完成".to_owned(),
                    Ok(_) => "再次挂起".to_owned(),
                    Err(e) => format!("失败：{e}"),
                }
            );
        }
        _ => println!("- 未按预期挂起"),
    }
    println!();

    // ---------------- M11 实例内存占用
    println!("## M11 实例内存占用（100 个实例，各调一次 flush）\n");
    let stack256 = std::fs::read("../artifacts/guest-small-stack256k.wasm").ok();
    for (label, bytes) in [
        ("默认栈 1 MiB", Some(small.clone())),
        ("-zstack-size=256 KiB", stack256),
    ] {
        let Some(bytes) = bytes else { continue };
        let m = Module::new(&eng, &bytes).unwrap();
        let before = rss_kb();
        let mut pool = Vec::new();
        let mut lin = 0;
        for _ in 0..100 {
            let mut x = Plugin::new(&eng, &linker, &m);
            call_export(
                &mut x,
                "zenpie:plugin/observer@0.1.0#flush",
                b"{}",
                CallOpts::default(),
                None,
            )
            .await
            .unwrap();
            lin += x.store.data().memory.unwrap().data_size(&x.store);
            pool.push(x);
        }
        let after = rss_kb();
        println!(
            "- {label}：线性内存 {} KB/实例；进程 RSS 增量 {} KB/实例",
            lin / 1024 / 100,
            after.saturating_sub(before) / 100
        );
        drop(pool);
    }
    println!();

    // ---------------- M12 大模块功能冒烟
    let eng = engine(CompilationMode::LazyTranslation);
    let linker = build_linker(&eng);
    let fat_module = Module::new(&eng, &fat).unwrap();
    let mut fp = Plugin::new(&eng, &linker, &fat_module);
    let args = serde_json::to_vec(
        &json!({"pattern": r"\btoken\d+\b", "text": "a token1 b token22 c tokenx"}),
    )
    .unwrap();
    let t = Instant::now();
    let (r, _) = call_export(
        &mut fp,
        "zenpie:spike#regex",
        &args,
        CallOpts::default(),
        None,
    )
    .await
    .unwrap();
    println!(
        "## M12 大模块冒烟\n\n- guest-fat regex 首调用（含懒翻译）：{:.0} µs，结果 {}",
        us(t.elapsed()),
        String::from_utf8_lossy(&r.unwrap())
    );
}
