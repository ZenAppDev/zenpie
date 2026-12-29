use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;
use wasmi::{
    Engine, Func, Linker, Memory, Module, ResumableCall, ResumableCallHostTrap, Store,
    StoreLimitsBuilder, TypedFunc, Val,
};
use zenpie_abi::core::{
    EXPORT_ALLOC, EXPORT_FREE, EXPORT_MEMORY, MAX_MESSAGE_BYTES, STATUS_NONE, unpack_ptr_len,
};
use zenpie_x::json::{Value, json};

use super::body::{ActiveWriters, BodyTable};
use super::imports::{AbiViolation, HostState, Op, PluginEnv, Suspend, encode_headers, lock};
use super::mcp_stdio;
use crate::bus::{ErrorCode, PluginError};

#[derive(Debug, Clone)]
pub(crate) struct CancelToken {
    tx: Arc<watch::Sender<bool>>,
}

impl CancelToken {
    pub(crate) fn new() -> Self {
        let (tx, _rx) = watch::channel(false);
        Self { tx: Arc::new(tx) }
    }

    pub(crate) fn cancel(&self) {
        self.tx.send_replace(true);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        *self.tx.borrow()
    }

    pub(crate) async fn cancelled(&self) {
        let mut rx = self.tx.subscribe();
        if *rx.borrow_and_update() {
            return;
        }
        let _ = rx.wait_for(|&v| v).await;
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CallOptions {
    pub deadline: Instant,
    pub stream_deadline: Instant,
    pub fuel_slice: u64,
    pub max_call_fuel: u64,
    pub stream_idle_timeout: Duration,
    pub no_writer_grace: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CallError {
    Timeout,
    Trap(String),
    Busy,
    MissingExport(String),
    Instantiate(String),
    Cancelled,
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout => f.write_str("插件调用超时"),
            Self::Trap(v0) => write!(f, "插件陷阱：{v0}"),
            Self::Busy => f.write_str("插件实例池已满"),
            Self::MissingExport(v0) => write!(f, "插件没有导出 `{v0}`"),
            Self::Instantiate(v0) => write!(f, "实例化失败：{v0}"),
            Self::Cancelled => f.write_str("调用方已取消"),
        }
    }
}

impl std::error::Error for CallError {}

impl CallError {
    pub fn into_plugin_error(self) -> PluginError {
        let code = match self {
            Self::Timeout => ErrorCode::Timeout,
            Self::Busy | Self::Cancelled => ErrorCode::Refused,
            Self::MissingExport(_) => ErrorCode::Unsupported,
            Self::Trap(_) | Self::Instantiate(_) => ErrorCode::Internal,
        };
        PluginError::new(code, self.to_string())
    }
}

#[derive(Debug)]
pub(crate) enum ReturnPayload {
    Json(Value),
    Bytes(Vec<u8>),
}

pub(crate) struct StreamingCont {
    trap: ResumableCallHostTrap,
    opts: CallOptions,
    fuel_used: u64,
}

struct DriveState<'a> {
    opts: CallOptions,
    streaming: bool,
    fuel_used: u64,
    last_slice: u64,
    cancel: &'a CancelToken,
    plugin_cancel: &'a CancelToken,
}

pub(crate) enum CallOutcome {
    Done(Option<ReturnPayload>),
    Streaming {
        value: Value,
        cont: Box<StreamingCont>,
    },
}

pub(crate) struct Instance {
    pub(crate) store: Store<HostState>,
    instance: wasmi::Instance,
    funcs: HashMap<String, Func>,
    alloc: TypedFunc<(i32, i32), i32>,
    free: TypedFunc<(i32, i32, i32), ()>,
    memory: Memory,
    runtime_fuel: u64,
}

impl Instance {
    pub(crate) fn new(
        engine: &Engine,
        linker: &Linker<HostState>,
        module: &Module,
        env: Arc<PluginEnv>,
        memory_limit: usize,
        runtime_fuel: u64,
    ) -> Result<Self, CallError> {
        let limits = StoreLimitsBuilder::new()
            .memory_size(memory_limit)
            .memories(1)
            .tables(1)
            .table_elements(100_000)
            .instances(1)
            .build();
        let state = HostState {
            env,
            memory: None,
            limits,
            inbox: None,
            pending: None,
            scope: None,
        };
        let mut store = Store::new(engine, state);
        store.limiter(|s| &mut s.limits);
        let inst_err = |e: wasmi::Error| CallError::Instantiate(e.to_string());
        store.set_fuel(runtime_fuel).map_err(inst_err)?;
        let instance = linker
            .instantiate_and_start(&mut store, module)
            .map_err(inst_err)?;
        let memory = instance
            .get_memory(&store, EXPORT_MEMORY)
            .ok_or_else(|| CallError::Instantiate("缺少 memory 导出".into()))?;
        store.data_mut().memory = Some(memory);
        let alloc = instance
            .get_typed_func(&store, EXPORT_ALLOC)
            .map_err(inst_err)?;
        let free = instance
            .get_typed_func(&store, EXPORT_FREE)
            .map_err(inst_err)?;
        Ok(Self {
            store,
            instance,
            funcs: HashMap::new(),
            alloc,
            free,
            memory,
            runtime_fuel,
        })
    }

    pub(crate) fn memory_size(&self) -> usize {
        self.memory.data_size(&self.store)
    }

    fn trap(e: impl ToString) -> CallError {
        CallError::Trap(e.to_string())
    }

    fn write_args(&mut self, args: &[u8]) -> Result<i32, CallError> {
        self.store.set_fuel(self.runtime_fuel).map_err(Self::trap)?;
        let len = i32::try_from(args.len()).map_err(|_| Self::trap("参数过大"))?;
        let ptr = self
            .alloc
            .call(&mut self.store, (len, 1))
            .map_err(Self::trap)?;
        if ptr == 0 && len != 0 {
            return Err(Self::trap("zenpie_alloc 返回 0"));
        }
        self.memory
            .write(&mut self.store, ptr as u32 as usize, args)
            .map_err(Self::trap)?;
        Ok(ptr)
    }

    fn take_return(&mut self, packed: i64) -> Result<Vec<u8>, CallError> {
        let (ptr, len) = unpack_ptr_len(packed);
        let len_usize = len as usize;
        if len_usize > MAX_MESSAGE_BYTES {
            return Err(Self::trap(format!(
                "返回值 {len_usize} 字节超过上限 {MAX_MESSAGE_BYTES}"
            )));
        }
        let end = (ptr as usize)
            .checked_add(len_usize)
            .ok_or_else(|| Self::trap("返回值指针长度溢出"))?;
        if end > self.memory.data_size(&self.store) {
            return Err(Self::trap("返回值越界：超出线性内存范围"));
        }
        let mut buf = vec![0u8; len_usize];
        self.memory
            .read(&self.store, ptr as usize, &mut buf)
            .map_err(|e| Self::trap(format!("返回值越界：{e}")))?;
        self.store.set_fuel(self.runtime_fuel).map_err(Self::trap)?;
        self.free
            .call(&mut self.store, (ptr as i32, len as i32, 1))
            .map_err(Self::trap)?;
        Ok(buf)
    }

    fn finalize_call(&mut self, out: &[Val]) -> Result<Option<ReturnPayload>, CallError> {
        self.store.data_mut().inbox = None;
        let Val::I64(packed) = out[0] else {
            return Err(Self::trap("导出返回值类型不是 i64"));
        };
        if self.store.data().scope.as_ref().is_some_and(|s| s.returned) {
            return if packed != 0 {
                Err(Self::trap("ABI 违规：调用过 return 后导出又返回非 0"))
            } else {
                Ok(None)
            };
        }
        if packed == 0 {
            return Ok(None);
        }
        self.take_return(packed)
            .map(|b| Some(ReturnPayload::Bytes(b)))
    }

    fn arm_fuel_slice(&mut self, opts: CallOptions, fuel_used: u64) -> Result<u64, CallError> {
        let remaining = opts.max_call_fuel.saturating_sub(fuel_used);
        if remaining == 0 {
            return Err(CallError::Trap(format!(
                "单次调用累计燃料超过上限 {}",
                opts.max_call_fuel
            )));
        }
        let slice = opts.fuel_slice.min(remaining).max(1);
        self.store.set_fuel(slice).map_err(Self::trap)?;
        Ok(slice)
    }

    fn charge_fuel(&self, slice: u64, fuel_used: &mut u64) {
        let left = self.store.get_fuel().unwrap_or(0);
        let spent = slice.saturating_sub(left).max(1);
        *fuel_used = fuel_used.saturating_add(spent);
    }

    pub(crate) async fn call_inline(
        &mut self,
        export: &str,
        args: &[u8],
        opts: CallOptions,
        cancel: &CancelToken,
        plugin_cancel: &CancelToken,
    ) -> Result<CallOutcome, CallError> {
        let func: Func = if let Some(&cached) = self.funcs.get(export) {
            cached
        } else {
            let f = self
                .instance
                .get_func(&self.store, export)
                .ok_or_else(|| CallError::MissingExport(export.to_string()))?;
            self.funcs.insert(export.to_string(), f);
            f
        };
        let ptr = self.write_args(args)?;
        let len = args.len() as i32;
        let mut out = [Val::I64(0)];
        let slice = self.arm_fuel_slice(opts, 0)?;
        let rc = func.call_resumable(&mut self.store, &[Val::I32(ptr), Val::I32(len)], &mut out);
        self.drive_loop(
            rc,
            &mut out,
            DriveState {
                opts,
                streaming: false,
                fuel_used: 0,
                last_slice: slice,
                cancel,
                plugin_cancel,
            },
        )
        .await
    }

    pub(crate) async fn resume_streaming(
        &mut self,
        cont: StreamingCont,
        cancel: &CancelToken,
        plugin_cancel: &CancelToken,
    ) -> Result<Option<ReturnPayload>, CallError> {
        if cancel.is_cancelled() || plugin_cancel.is_cancelled() {
            return Err(CallError::Cancelled);
        }
        let mut out = [Val::I64(0)];
        let slice = self.arm_fuel_slice(cont.opts, cont.fuel_used)?;
        let rc = cont.trap.resume(&mut self.store, &[], &mut out);
        match self
            .drive_loop(
                rc,
                &mut out,
                DriveState {
                    opts: cont.opts,
                    streaming: true,
                    fuel_used: cont.fuel_used,
                    last_slice: slice,
                    cancel,
                    plugin_cancel,
                },
            )
            .await?
        {
            CallOutcome::Done(payload) => Ok(payload),
            CallOutcome::Streaming { .. } => Err(Self::trap("ABI 违规：重复调用 return")),
        }
    }

    async fn drive_loop(
        &mut self,
        mut rc: Result<ResumableCall, wasmi::Error>,
        out: &mut [Val],
        state: DriveState<'_>,
    ) -> Result<CallOutcome, CallError> {
        let DriveState {
            opts,
            streaming,
            mut fuel_used,
            mut last_slice,
            cancel,
            plugin_cancel,
        } = state;
        let mut last_progress = Instant::now();
        let mut no_writer_deadline: Option<Instant> = None;
        loop {
            match rc {
                Ok(ResumableCall::Finished) => {
                    return self.finalize_call(out).map(CallOutcome::Done);
                }
                Ok(ResumableCall::HostTrap(trap)) => {
                    self.charge_fuel(last_slice, &mut fuel_used);
                    if trap.host_error().downcast_ref::<Suspend>().is_none() {
                        let msg = match trap.host_error().downcast_ref::<AbiViolation>() {
                            Some(v) => v.to_string(),
                            None => trap.host_error().to_string(),
                        };
                        return Err(CallError::Trap(msg));
                    }
                    let op = self
                        .store
                        .data_mut()
                        .pending
                        .take()
                        .ok_or_else(|| Self::trap("挂起但没有待办操作"))?;
                    if let Op::Return(value) = op {
                        if streaming {
                            return Err(Self::trap("ABI 违规：重复调用 return"));
                        }
                        return Ok(CallOutcome::Streaming {
                            value,
                            cont: Box::new(StreamingCont {
                                trap,
                                opts,
                                fuel_used,
                            }),
                        });
                    }
                    if cancel.is_cancelled() || plugin_cancel.is_cancelled() {
                        return Err(CallError::Cancelled);
                    }
                    let streaming_writers = if streaming {
                        self.store
                            .data()
                            .scope
                            .as_ref()
                            .map(|s| lock(&s.bodies).active_writers_compact())
                            .unwrap_or(ActiveWriters::None)
                    } else {
                        ActiveWriters::None
                    };
                    let limit = if streaming {
                        let now = Instant::now();
                        let mut lim = (now + opts.stream_idle_timeout).min(opts.stream_deadline);
                        if streaming_writers.is_empty() {
                            let nw = *no_writer_deadline
                                .get_or_insert_with(|| now + opts.no_writer_grace);
                            lim = lim.min(nw);
                        } else {
                            no_writer_deadline = None;
                        }
                        lim
                    } else {
                        opts.deadline
                    };
                    let op_fut = tokio::time::timeout_at(limit, run_op(&mut self.store, op));
                    let r = tokio::select! {
                        biased;
                        () = cancel.cancelled() => {
                            return Err(CallError::Cancelled);
                        }
                        () = plugin_cancel.cancelled() => {
                            return Err(CallError::Cancelled);
                        }
                        () = streaming_writers.wait_all_closed(), if streaming && !streaming_writers.is_empty() => {
                            return Err(CallError::Cancelled);
                        }
                        res = op_fut => match res {
                            Ok(inner) => inner?,
                            Err(_) => {
                                if no_writer_deadline.is_some_and(|nw| Instant::now() >= nw) {
                                    return Err(CallError::Cancelled);
                                }
                                return Err(CallError::Timeout);
                            }
                        },
                    };
                    last_progress = Instant::now();
                    last_slice = self.arm_fuel_slice(opts, fuel_used)?;
                    rc = trap.resume(&mut self.store, &[Val::I64(r)], out);
                }
                Ok(ResumableCall::OutOfFuel(more)) => {
                    self.charge_fuel(last_slice, &mut fuel_used);
                    if cancel.is_cancelled() || plugin_cancel.is_cancelled() {
                        return Err(CallError::Cancelled);
                    }
                    let now = Instant::now();
                    if streaming {
                        let writers_empty = self
                            .store
                            .data()
                            .scope
                            .as_ref()
                            .is_none_or(|s| lock(&s.bodies).active_writers_compact().is_empty());
                        if writers_empty {
                            let nw = *no_writer_deadline
                                .get_or_insert_with(|| now + opts.no_writer_grace);
                            if now >= nw {
                                return Err(CallError::Cancelled);
                            }
                        } else {
                            no_writer_deadline = None;
                        }
                        if now >= opts.stream_deadline
                            || now.duration_since(last_progress) > opts.stream_idle_timeout
                        {
                            return Err(CallError::Timeout);
                        }
                    } else if now >= opts.deadline {
                        return Err(CallError::Timeout);
                    }
                    last_slice = self.arm_fuel_slice(opts, fuel_used)?;
                    tokio::task::yield_now().await;
                    rc = more.resume(&mut self.store, out);
                }
                Err(e) => return Err(Self::trap(e)),
            }
        }
    }
}

fn bodies_of(store: &Store<HostState>) -> Result<Arc<Mutex<BodyTable>>, CallError> {
    store
        .data()
        .scope
        .as_ref()
        .map(|s| Arc::clone(&s.bodies))
        .ok_or_else(|| CallError::Trap("缺少调用作用域".into()))
}

fn err_envelope(store: &mut Store<HostState>, err: &PluginError) -> i64 {
    let envelope = json!({ "err": err.to_wire() });
    store.data_mut().put_json(&envelope)
}

async fn run_op(store: &mut Store<HostState>, op: Op) -> Result<i64, CallError> {
    match op {
        Op::Sleep(d) => {
            tokio::time::sleep(d).await;
            Ok(0)
        }
        Op::Http(req) => {
            let http = store
                .data()
                .env
                .services
                .http
                .clone()
                .ok_or_else(|| CallError::Trap("http 服务缺失".into()))?;
            let started = Instant::now();
            let envelope = match http.send(req).await {
                Ok(resp) => {
                    let elapsed_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                    let table = bodies_of(store)?;
                    let inserted = lock(&table).insert(resp.body);
                    match inserted {
                        Ok(h) => json!({"ok": {
                            "status": resp.status,
                            "headers": encode_headers(&resp.headers),
                            "body": h,
                            "elapsed-ms": elapsed_ms,
                        }}),
                        Err(e) => json!({"err": e.to_wire()}),
                    }
                }
                Err(e) => json!({"err": e.to_wire()}),
            };
            Ok(store.data_mut().put_json(&envelope))
        }
        Op::McpStdio(req) => {
            let keypools = store.data().env.services.keypools.clone();
            let envelope = match mcp_stdio::call(req).await {
                Ok(result) => json!({"ok": result}),
                Err(mut e) => {
                    if let Some(pools) = &keypools {
                        e.message = pools.redact(&e.message);
                    }
                    json!({"err": e.to_wire()})
                }
            };
            Ok(store.data_mut().put_json(&envelope))
        }
        Op::ReadChunk { body, ptr, cap } => {
            let table = bodies_of(store)?;
            let Some(mut slot) = lock(&table).take_slot(body) else {
                let err = PluginError::invalid_input(format!("未知读句柄 {body}"));
                return Ok(store.data_mut().put_err(&err));
            };
            let chunk = match slot.body.read_prefix(cap as usize).await {
                None => {
                    lock(&table).put_back_slot(body, slot);
                    return Ok(STATUS_NONE);
                }
                Some(Err(e)) => {
                    lock(&table).put_back_slot(body, slot);
                    return Ok(store.data_mut().put_err(&e));
                }
                Some(Ok(c)) => c,
            };
            slot.lease.release(chunk.len());
            lock(&table).put_back_slot(body, slot);
            let mem = store
                .data()
                .memory
                .ok_or_else(|| CallError::Trap("缺少 memory".into()))?;
            mem.write(&mut *store, ptr as usize, &chunk)
                .map_err(|e| CallError::Trap(format!("body-read-chunk 越界写：{e}")))?;
            Ok(chunk.len() as i64)
        }
        Op::WriteChunk { writer, data } => {
            let table = bodies_of(store)?;
            let tx = lock(&table).writer(writer);
            match tx {
                Some(tx) if tx.send(data).await.is_ok() => Ok(0),
                _ => {
                    let err = PluginError::new(ErrorCode::Refused, "下游已关闭");
                    Ok(store.data_mut().put_err(&err))
                }
            }
        }
        Op::Bus {
            slot,
            method,
            payload,
        } => {
            let bus = store
                .data()
                .env
                .services
                .bus
                .clone()
                .ok_or_else(|| CallError::Trap("bus 服务缺失".into()))?;
            let ctx = store
                .data()
                .scope
                .as_ref()
                .map(|s| s.ctx.clone())
                .ok_or_else(|| CallError::Trap("缺少调用作用域".into()))?;
            match bus.invoke_raw_value(&ctx, &slot, &method, &payload).await {
                Ok(v) => Ok(store.data_mut().put_json(&json!({ "ok": v }))),
                Err(e) => Ok(err_envelope(store, &e.into_plugin_error())),
            }
        }
        Op::Return(_) => Err(CallError::Trap("return 不应进入异步操作".into())),
    }
}
