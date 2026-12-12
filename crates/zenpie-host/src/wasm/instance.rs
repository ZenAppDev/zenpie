//! 单个 Wasm 实例与 `call_resumable` 驱动器（core-wasm-abi.md §5.1、§5.4–§5.6）。
//!
//! - **fuel 只当分片计数器**：每次进入或恢复执行前设 [`CallOptions::fuel_slice`]，用尽时核对墙钟，
//!   未超时就让出 tokio 线程再续（§5.5、实测报告 M7/M8）。
//! - **挂起期间不执行任何插件代码**：异步操作完成后结果进收件箱，插件用 `take` 取回（§5.2）。
//! - **陷阱即作废**：驱动器返回错误时调用方必须丢弃整个实例，不再复用。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::time::Instant;
use wasmi::{
    Engine, Func, Linker, Memory, Module, ResumableCall, Store, StoreLimitsBuilder, TypedFunc, Val,
};
use zenpie_abi::core::{EXPORT_ALLOC, EXPORT_FREE, EXPORT_MEMORY, STATUS_NONE, unpack_ptr_len};

use super::body::BodyTable;
use super::imports::{AbiViolation, HostState, Op, PluginEnv, Suspend, encode_headers, lock};
use crate::bus::{ErrorCode, PluginError};

/// 一次导出调用的执行参数。
#[derive(Debug, Clone, Copy)]
pub struct CallOptions {
    /// 墙钟截止时间（提前返回之前适用，§5.6 第 4 条）。
    pub deadline: Instant,
    /// fuel 分片大小，默认 1 M（实测报告 M8）。
    pub fuel_slice: u64,
    /// 提前返回之后的「无进展超时」。
    pub stream_idle_timeout: Duration,
}

/// 导出调用失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CallError {
    /// 墙钟超时（含 fuel 分片边界与挂起点判定）。
    #[error("插件调用超时")]
    Timeout,
    /// 插件陷阱（`unreachable`、越界、栈溢出、panic）或 ABI 违规。
    #[error("插件陷阱：{0}")]
    Trap(String),
    /// 实例池已满且等待超时。
    #[error("插件实例池已满")]
    Busy,
    /// 插件没有这个导出。
    #[error("插件没有导出 `{0}`")]
    MissingExport(String),
    /// 实例化失败。
    #[error("实例化失败：{0}")]
    Instantiate(String),
}

impl CallError {
    /// 折叠成交还给调用方的 `plugin-error`（§5.5：超时类为 `timeout`，其余为 `internal`）。
    pub fn into_plugin_error(self) -> PluginError {
        let code = match self {
            CallError::Timeout => ErrorCode::Timeout,
            CallError::Busy => ErrorCode::Refused,
            CallError::MissingExport(_) => ErrorCode::Unsupported,
            CallError::Trap(_) | CallError::Instantiate(_) => ErrorCode::Internal,
        };
        PluginError::new(code, self.to_string())
    }
}

/// 提前返回（§5.6）或正常结束时交给调用方的返回载荷。
pub(crate) type EarlyTx = oneshot::Sender<Result<Option<Vec<u8>>, CallError>>;

/// 一个已实例化的插件实例。
pub(crate) struct Instance {
    pub(crate) store: Store<HostState>,
    instance: wasmi::Instance,
    alloc: TypedFunc<(i32, i32), i32>,
    free: TypedFunc<(i32, i32, i32), ()>,
    memory: Memory,
    /// 运行时自带函数（分配、释放）的 fuel 预算：它们不该跑很久，超了就是插件有问题。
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
        // 无 start 段已在 Stage 4 校验过，实例化不会执行插件代码。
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
            alloc,
            free,
            memory,
            runtime_fuel,
        })
    }

    /// 当前线性内存字节数。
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
        let mut buf = vec![0u8; len as usize];
        self.memory
            .read(&self.store, ptr as usize, &mut buf)
            .map_err(|e| Self::trap(format!("返回值越界：{e}")))?;
        self.store.set_fuel(self.runtime_fuel).map_err(Self::trap)?;
        self.free
            .call(&mut self.store, (ptr as i32, len as i32, 1))
            .map_err(Self::trap)?;
        Ok(buf)
    }

    /// 调用一个导出，驱动到结束。`early` 在提前返回（§5.6）或结束时被消费。
    ///
    /// 返回 `Ok(None)` 表示返回值已经经 `early` 交付（无返回值或提前返回）。
    pub(crate) async fn call(
        &mut self,
        export: &str,
        args: &[u8],
        opts: CallOptions,
        early: &mut Option<EarlyTx>,
    ) -> Result<Option<Vec<u8>>, CallError> {
        let func: Func = self
            .instance
            .get_func(&self.store, export)
            .ok_or_else(|| CallError::MissingExport(export.to_string()))?;
        let ptr = self.write_args(args)?;
        let len = args.len() as i32;

        let mut out = [Val::I64(0)];
        let mut streaming = false;
        let mut last_progress = Instant::now();
        self.store.set_fuel(opts.fuel_slice).map_err(Self::trap)?;
        let mut rc =
            func.call_resumable(&mut self.store, &[Val::I32(ptr), Val::I32(len)], &mut out);

        loop {
            match rc {
                Ok(ResumableCall::Finished) => break,
                Ok(ResumableCall::HostTrap(trap)) => {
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
                    let inputs: Vec<Val> = match op {
                        Op::Return(bytes) => {
                            if let Some(tx) = early.take() {
                                let _ = tx.send(Ok(Some(bytes)));
                            }
                            streaming = true;
                            last_progress = Instant::now();
                            Vec::new()
                        }
                        other => {
                            let limit = if streaming {
                                Instant::now() + opts.stream_idle_timeout
                            } else {
                                opts.deadline
                            };
                            let r = tokio::time::timeout_at(limit, run_op(&mut self.store, other))
                                .await
                                .map_err(|_| CallError::Timeout)??;
                            last_progress = Instant::now();
                            vec![Val::I64(r)]
                        }
                    };
                    self.store.set_fuel(opts.fuel_slice).map_err(Self::trap)?;
                    rc = trap.resume(&mut self.store, &inputs, &mut out);
                }
                Ok(ResumableCall::OutOfFuel(more)) => {
                    let now = Instant::now();
                    let expired = if streaming {
                        now.duration_since(last_progress) > opts.stream_idle_timeout
                    } else {
                        now >= opts.deadline
                    };
                    if expired {
                        return Err(CallError::Timeout);
                    }
                    tokio::task::yield_now().await;
                    self.store.set_fuel(opts.fuel_slice).map_err(Self::trap)?;
                    rc = more.resume(&mut self.store, &mut out);
                }
                Err(e) => return Err(Self::trap(e)),
            }
        }

        self.store.data_mut().inbox = None;
        let packed = match out[0] {
            Val::I64(v) => v,
            _ => return Err(Self::trap("导出返回值类型不是 i64")),
        };
        let returned = self.store.data().scope.as_ref().is_some_and(|s| s.returned);
        if returned {
            if packed != 0 {
                return Err(Self::trap("ABI 违规：调用过 return 后导出又返回非 0"));
            }
            return Ok(None);
        }
        if packed == 0 {
            return Ok(None);
        }
        self.take_return(packed).map(Some)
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

/// 异步完成一个挂起操作，返回交给插件的 i64。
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
                    match lock(&table).insert(resp.body) {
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
        Op::ReadChunk { body, ptr, cap } => {
            let table = bodies_of(store)?;
            let taken = lock(&table).take(body);
            let Some(mut stream) = taken else {
                let err = PluginError::invalid_input(format!("未知读句柄 {body}"));
                return Ok(store.data_mut().put_err(&err));
            };
            let next = stream.next_chunk().await;
            let mut chunk = match next {
                None => {
                    lock(&table).put_back(body, stream);
                    return Ok(STATUS_NONE);
                }
                Some(Err(e)) => {
                    lock(&table).put_back(body, stream);
                    return Ok(store.data_mut().put_err(&e));
                }
                Some(Ok(c)) => c,
            };
            if chunk.is_empty() {
                // 空块不能用 OK(0) 表达（§5.3 要求 n >= 1），直接读下一块。
                lock(&table).put_back(body, stream);
                return Box::pin(run_op(store, Op::ReadChunk { body, ptr, cap })).await;
            }
            if chunk.len() > cap as usize {
                let rest: Bytes = chunk.split_off(cap as usize);
                stream = stream.push_front(rest);
            }
            lock(&table).put_back(body, stream);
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
                Some(tx) if tx.send(Ok(data)).await.is_ok() => Ok(0),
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
            let envelope = match bus.invoke_raw(&ctx, &slot, &method, &payload).await {
                Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                    Ok(v) => json!({ "ok": v }),
                    Err(_) => {
                        json!({"err": PluginError::internal("总线返回的不是合法 JSON").to_wire()})
                    }
                },
                Err(e) => json!({"err": e.into_plugin_error().to_wire()}),
            };
            Ok(store.data_mut().put_json(&envelope))
        }
        Op::BrowserCall {
            conn_id,
            payload,
            timeout,
        } => {
            let plugin_id = store.data().env.plugin_id.clone();
            let browser = store
                .data()
                .env
                .services
                .browser
                .clone()
                .ok_or_else(|| CallError::Trap("browser 服务缺失".into()))?;
            let envelope = match browser.call(&plugin_id, conn_id, payload, timeout).await {
                Ok(v) => json!({ "ok": v }),
                Err(e) => json!({ "err": e.to_wire() }),
            };
            Ok(store.data_mut().put_json(&envelope))
        }
        Op::BrowserExtControl { cmd } => {
            let plugin_id = store.data().env.plugin_id.clone();
            let browser = store
                .data()
                .env
                .services
                .browser
                .clone()
                .ok_or_else(|| CallError::Trap("browser 服务缺失".into()))?;
            let envelope = match browser.ext_control(&plugin_id, cmd).await {
                Ok(v) => json!({ "ok": v }),
                Err(e) => json!({ "err": e.to_wire() }),
            };
            Ok(store.data_mut().put_json(&envelope))
        }
        Op::Return(_) => Err(CallError::Trap("return 不应进入异步操作".into())),
    }
}
