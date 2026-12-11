//! wasmi spike 宿主侧：按 docs/architecture/03-plugin-abi.md 实现最小宿主，并输出实测数据。
//!
//! 跑法：先在 ../guest 编出 artifacts/guest-{small,fat}.wasm（见 ../README.md），再 `cargo run --release`。

mod bench_stream_fuel;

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
#[expect(dead_code, reason = "字段只在 Debug 输出里使用")]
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

    bench_stream_fuel::run_m6_to_m12(&mut p, &eng, &linker, &module, &small, &fat).await;
}
