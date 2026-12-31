mod body;
mod imports;
mod instance;
mod mcp_stdio;
mod net;
mod services;
mod validate;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;
use wasmi::{CompilationMode, Config, CustomFuelCosts, Engine, Linker, Module};
use zenpie_abi::core;
use zenpie_core::config::{DEFAULT_PROTOCOL_MAX_INSTANCES, MAX_PROTOCOL_MAX_INSTANCES};
use zenpie_x::json::Value;

pub use body::{
    Body, BodyTable, MAX_CALL_BUFFERED_BYTES, MAX_LIVE_HANDLES, PIPE_CAPACITY, TryNextChunk,
    live_body_handles,
};
pub use instance::{CallError, CallOptions};
pub use net::ReqwestTransport;
pub use services::{
    DirStorage, EventSink, FsLocalProbe, HostGrants, HostKeyPools, HostServices, HttpPolicy,
    HttpTransport, InboundResponse, KeyLease, KeyOutcome, KeyPoolRegistry, KeyPoolReportHook,
    LocalProbe, LogRecord, LogSink, MAX_VOLATILE_BYTES_PER_PLUGIN, MAX_VOLATILE_KEYS_PER_PLUGIN,
    MAX_VOLATILE_VALUE_BYTES, MemorySettings, OutboundRequest, PersistedKeyHealth, PluginStorage,
    SettingsProvider, VOLATILE_CAS_MAGIC, VOLATILE_KEY_PREFIX, validate_storage_key,
};
pub use validate::{AbiSection, LoadError, validate_module};

use crate::bus::{BoxFuture, BusError, CallContext, ErrorCode, PluginError, SlotHandler};
use crate::{Manifest, Slot};
use imports::{CallScope, HostState, PluginEnv, lock};
use instance::{CallOutcome, CancelToken, Instance, ReturnPayload};

const WASM_PAGE: u64 = 64 * 1024;

pub const DEFAULT_IDLE_RECLAIM: Duration = Duration::from_secs(30);
pub const MAX_POOLED_INSTANCE_MEMORY_BYTES: usize = 8 * 1024 * 1024;
pub const DEFAULT_LAZY_MODULE_EVICT_AFTER: Duration = Duration::from_secs(120);
pub const DEFAULT_MAX_STREAM_DURATION: Duration = Duration::from_secs(30 * 60);
pub const DEFAULT_MAX_CALL_FUEL: u64 = 10_000_000_000;
pub const DEFAULT_STREAM_NO_WRITER_GRACE: Duration = Duration::from_millis(250);
const MAX_IDLE_INSTANCES: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeConfig {
    pub fuel_slice: u64,
    pub max_call_fuel: u64,
    pub runtime_fuel: u64,
    pub default_call_timeout: Duration,
    pub max_call_timeout: Duration,
    pub provider_call_timeout: Duration,
    pub tools_call_timeout: Duration,
    pub stream_idle_timeout: Duration,
    pub max_stream_duration: Duration,
    pub stream_no_writer_grace: Duration,
    pub default_memory_mb: u32,
    pub max_memory_mb: u32,
    pub max_instances: usize,
    pub protocol_max_instances: usize,
    pub default_idle_reclaim: Duration,
    pub max_pooled_instance_memory_bytes: usize,
    pub lazy_module_evict_after: Duration,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            fuel_slice: 50_000_000,
            max_call_fuel: DEFAULT_MAX_CALL_FUEL,
            runtime_fuel: 50_000_000,
            default_call_timeout: Duration::from_secs(15),
            max_call_timeout: Duration::from_secs(120),
            provider_call_timeout: Duration::from_secs(600),
            tools_call_timeout: Duration::from_secs(60),
            stream_idle_timeout: Duration::from_secs(60),
            max_stream_duration: DEFAULT_MAX_STREAM_DURATION,
            stream_no_writer_grace: DEFAULT_STREAM_NO_WRITER_GRACE,
            default_memory_mb: 64,
            max_memory_mb: 256,
            max_instances: 8,
            protocol_max_instances: DEFAULT_PROTOCOL_MAX_INSTANCES,
            default_idle_reclaim: DEFAULT_IDLE_RECLAIM,
            max_pooled_instance_memory_bytes: MAX_POOLED_INSTANCE_MEMORY_BYTES,
            lazy_module_evict_after: DEFAULT_LAZY_MODULE_EVICT_AFTER,
        }
    }
}

#[derive(Clone)]
pub struct WasmRuntime {
    config: RuntimeConfig,
    compiles: Arc<AtomicU64>,
    activity: Arc<Notify>,
}

impl fmt::Debug for WasmRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WasmRuntime")
            .field("config", &self.config)
            .field("compiles", &self.compiles())
            .finish_non_exhaustive()
    }
}

impl Default for WasmRuntime {
    fn default() -> Self {
        Self::new(RuntimeConfig::default())
    }
}

impl WasmRuntime {
    pub fn new(config: RuntimeConfig) -> Self {
        Self {
            config,
            compiles: Arc::new(AtomicU64::new(0)),
            activity: Arc::new(Notify::new()),
        }
    }

    pub(crate) fn notify_activity(&self) {
        self.activity.notify_one();
    }

    pub(crate) async fn wait_for_activity(&self) {
        self.activity.notified().await;
    }

    fn new_engine_and_linker() -> (Engine, Linker<HostState>) {
        let mut c = Config::default();
        c.consume_fuel(true)
            .compilation_mode(CompilationMode::LazyTranslation)
            .set_max_cached_stacks(1)
            .set_max_stack_height(256 * 1024)
            .fuel_cost(CustomFuelCosts {
                bytes_copied_per_fuel: 1024,
                fuel_per_bytes_translated: 0,
                fuel_per_bytes_validated: 0,
            });
        let engine = Engine::new(&c);
        let linker =
            imports::build_linker(&engine).unwrap_or_else(|e| panic!("宿主导入注册失败：{e}"));
        (engine, linker)
    }

    pub fn config(&self) -> &RuntimeConfig {
        &self.config
    }

    pub fn compiles(&self) -> u64 {
        self.compiles.load(Ordering::Relaxed)
    }

    pub(crate) fn memory_limit_mb(&self, manifest: &Manifest) -> u32 {
        manifest
            .limits
            .max_memory_mb
            .unwrap_or(self.config.default_memory_mb)
            .min(self.config.max_memory_mb)
    }

    pub fn validate_reused(
        &self,
        module: &WasmModule,
        bytes: &[u8],
        manifest: &Manifest,
    ) -> Result<(), LoadError> {
        let pages = u64::from(self.memory_limit_mb(manifest)) * 1024 * 1024 / WASM_PAGE;
        validate_module(&module.inner.module, bytes, manifest, pages)?;
        Ok(())
    }

    pub fn compile(&self, bytes: &[u8], manifest: &Manifest) -> Result<WasmModule, LoadError> {
        let (engine, linker) = Self::new_engine_and_linker();
        let module = Module::new(&engine, bytes).map_err(|e| LoadError::Compile(e.to_string()))?;
        self.compiles.fetch_add(1, Ordering::Relaxed);
        let pages = u64::from(self.memory_limit_mb(manifest)) * 1024 * 1024 / WASM_PAGE;
        let abi = validate_module(&module, bytes, manifest, pages)?;
        Ok(WasmModule {
            inner: Arc::new(ModuleInner {
                engine,
                linker,
                module,
                abi,
                size: bytes.len(),
            }),
        })
    }

    pub fn plugin(
        &self,
        module: WasmModule,
        manifest: &Manifest,
        mut services: HostServices,
    ) -> Arc<WasmPlugin> {
        let limits = &manifest.limits;
        let slots: Vec<Slot> = manifest.modules.iter().map(|m| m.slot).collect();
        let is_provider = slots.contains(&Slot::Provider);
        let is_mcp = !slots.is_empty() && slots.iter().all(|s| *s == Slot::Mcp);
        let is_tools = slots.contains(&Slot::Tools);
        let timeout = call_timeout(
            &self.config,
            limits.call_timeout_ms,
            is_provider,
            is_tools || is_mcp,
        );
        let idle = limits
            .idle_reclaim_secs
            .map_or(self.config.default_idle_reclaim, |s| {
                Duration::from_secs(u64::from(s))
            });
        let memory_limit = self.memory_limit_mb(manifest) as usize * 1024 * 1024;
        let max_permits = if slots.contains(&Slot::Protocol) {
            self.config
                .protocol_max_instances
                .clamp(1, MAX_PROTOCOL_MAX_INSTANCES)
        } else {
            self.config.max_instances.max(1)
        };
        if manifest.capabilities.allow_private_network
            && slots.iter().all(|s| *s == Slot::Provider)
            && let Some(http_private) = services.http_private.clone()
        {
            services.http = Some(http_private);
        }
        let mut caps = manifest.capabilities.clone();
        if !is_mcp {
            caps.allow_local_http = false;
            caps.mcp_stdio = false;
        }
        Arc::new(WasmPlugin {
            runtime: self.clone(),
            module,
            env: Arc::new(PluginEnv {
                plugin_id: manifest.id.clone(),
                caps,
                is_mcp,
                services,
            }),
            slots,
            call_timeout: timeout,
            idle_reclaim: idle,
            memory_limit,
            pool: Mutex::new(Vec::new()),
            max_permits,
            permits: Arc::new(Semaphore::new(max_permits)),
            shutdown: CancelToken::new(),
            created_at: Instant::now(),
            stats: Stats::default(),
        })
    }
}

fn call_timeout(
    config: &RuntimeConfig,
    declared_ms: Option<u32>,
    is_provider: bool,
    is_tools_or_mcp: bool,
) -> Duration {
    let (default, cap) = if is_provider {
        (
            config.provider_call_timeout,
            config.provider_call_timeout.max(config.max_call_timeout),
        )
    } else if is_tools_or_mcp {
        (
            config.tools_call_timeout.min(config.max_call_timeout),
            config.max_call_timeout,
        )
    } else {
        (config.default_call_timeout, config.max_call_timeout)
    };
    declared_ms
        .map_or(default, |ms| Duration::from_millis(u64::from(ms)))
        .min(cap)
}

struct ModuleInner {
    engine: Engine,
    linker: Linker<HostState>,
    module: Module,
    abi: AbiSection,
    size: usize,
}

#[derive(Clone)]
pub struct WasmModule {
    inner: Arc<ModuleInner>,
}

impl fmt::Debug for WasmModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WasmModule")
            .field("abi", &self.inner.abi)
            .field("size", &self.inner.size)
            .finish()
    }
}

impl WasmModule {
    pub fn downgrade(&self) -> WeakModule {
        WeakModule(Arc::downgrade(&self.inner))
    }
}

#[derive(Clone)]
pub struct WeakModule(std::sync::Weak<ModuleInner>);

impl fmt::Debug for WeakModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("WeakModule").field(&self.is_alive()).finish()
    }
}

impl WeakModule {
    pub fn is_alive(&self) -> bool {
        self.0.strong_count() > 0
    }

    pub fn upgrade(&self) -> Option<WasmModule> {
        self.0.upgrade().map(|inner| WasmModule { inner })
    }
}

#[derive(Debug, Default)]
struct Stats {
    instantiations: AtomicU64,
    last_used_offset_ms: AtomicU64,
}

struct Idle {
    instance: Instance,
    since: Instant,
}

pub struct WasmPlugin {
    runtime: WasmRuntime,
    module: WasmModule,
    env: Arc<PluginEnv>,
    slots: Vec<Slot>,
    call_timeout: Duration,
    idle_reclaim: Duration,
    memory_limit: usize,
    pool: Mutex<Vec<Idle>>,
    max_permits: usize,
    permits: Arc<Semaphore>,
    shutdown: CancelToken,
    created_at: Instant,
    stats: Stats,
}

impl fmt::Debug for WasmPlugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WasmPlugin")
            .field("plugin_id", &self.env.plugin_id)
            .field("slots", &self.slots)
            .field("idle_instances", &self.idle_instances())
            .field("instantiations", &self.instantiations())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct CancelOnDrop(CancelToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[derive(Debug)]
pub struct CallOutput {
    pub value: Option<Value>,
    bodies: Arc<Mutex<BodyTable>>,
    leased_keys: Arc<Mutex<BTreeMap<String, String>>>,
    _cancel: Option<CancelOnDrop>,
}

impl CallOutput {
    pub fn take_body(&self, handle: u32) -> Option<Body> {
        lock(&self.bodies).take(handle)
    }

    pub fn last_leased_key(&self, pool_id: &str) -> Option<String> {
        self.leased_keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(pool_id)
            .cloned()
    }

    pub fn into_result(self) -> Result<Value, PluginError> {
        unwrap_result(self.value.unwrap_or(Value::Null))
    }
}

pub fn unwrap_result(value: Value) -> Result<Value, PluginError> {
    match value {
        Value::Object(mut map) if map.len() == 1 && map.contains_key("ok") => {
            Ok(map.remove("ok").unwrap_or(Value::Null))
        }
        Value::Object(map) if map.len() == 1 && map.contains_key("err") => Err(
            PluginError::from_wire(map.get("err").unwrap_or(&Value::Null)),
        ),
        other => Ok(other),
    }
}

struct CallGuard<'a> {
    plugin: &'a WasmPlugin,
    bodies: &'a Mutex<BodyTable>,
    permit: Option<OwnedSemaphorePermit>,
    finished: bool,
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            lock(self.bodies).finish_all_writers(&CallError::Cancelled.into_plugin_error());
            self.plugin.touch_used();
            drop(self.permit.take());
            self.plugin.runtime.notify_activity();
        }
    }
}

fn finish_call(
    plugin: &WasmPlugin,
    mut inst: Instance,
    bodies: &Mutex<BodyTable>,
    permit: OwnedSemaphorePermit,
    err: Option<&CallError>,
) {
    {
        let mut table = lock(bodies);
        match err {
            Some(e) => table.finish_all_writers(&e.clone().into_plugin_error()),
            None => table.close_writers(),
        }
    }
    let data = inst.store.data_mut();
    data.scope = None;
    data.inbox = None;
    data.pending = None;
    if err.is_none() {
        plugin.release(inst);
    }
    plugin.touch_used();
    drop(permit);
    plugin.runtime.notify_activity();
}

#[inline(never)]
fn prepare_bodies(
    inputs: Vec<Body>,
    build_args: &mut dyn FnMut(&[u32]) -> Vec<u8>,
) -> Result<(BodyTable, Vec<u8>), CallError> {
    let mut table = BodyTable::default();
    let mut handles = Vec::with_capacity(inputs.len());
    for body in inputs {
        handles.push(table.insert(body).map_err(|e| CallError::Trap(e.message))?);
    }
    let args = build_args(&handles);
    Ok((table, args))
}

impl WasmPlugin {
    pub fn id(&self) -> &str {
        &self.env.plugin_id
    }

    pub fn module(&self) -> &WasmModule {
        &self.module
    }

    pub fn instantiations(&self) -> u64 {
        self.stats.instantiations.load(Ordering::Relaxed)
    }

    pub fn max_instances(&self) -> usize {
        self.max_permits
    }

    pub fn active_calls(&self) -> usize {
        self.max_permits
            .saturating_sub(self.permits.available_permits())
    }

    pub fn idle_instances(&self) -> usize {
        self.pool
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub fn idle_reclaim(&self) -> Duration {
        self.idle_reclaim
    }

    pub(crate) fn oldest_idle_age(&self) -> Option<Duration> {
        let pool = self.pool.lock().unwrap_or_else(PoisonError::into_inner);
        Some(pool.iter().map(|i| i.since).min()?.elapsed())
    }

    pub fn cancel_active_calls(&self) {
        self.shutdown.cancel();
    }

    pub(crate) fn notify_activity(&self) {
        self.runtime.notify_activity();
    }

    pub fn idle_since_last_use(&self) -> Duration {
        let now_offset = self
            .created_at
            .elapsed()
            .as_millis()
            .min(u128::from(u64::MAX)) as u64;
        let last = self.stats.last_used_offset_ms.load(Ordering::Relaxed);
        Duration::from_millis(now_offset.saturating_sub(last))
    }

    fn touch_used(&self) {
        let now_offset = self
            .created_at
            .elapsed()
            .as_millis()
            .min(u128::from(u64::MAX)) as u64;
        self.stats
            .last_used_offset_ms
            .store(now_offset, Ordering::Relaxed);
    }

    pub fn reclaim_idle(&self, idle: Duration) -> usize {
        let now = Instant::now();
        let mut pool = self.pool.lock().unwrap_or_else(PoisonError::into_inner);
        let before = pool.len();
        pool.retain(|i| now.duration_since(i.since) < idle);
        before - pool.len()
    }

    pub fn warm_up(&self) -> Result<(), CallError> {
        let inst = self.instantiate()?;
        self.release(inst);
        Ok(())
    }

    fn instantiate(&self) -> Result<Instance, CallError> {
        let inst = Instance::new(
            &self.module.inner.engine,
            &self.module.inner.linker,
            &self.module.inner.module,
            Arc::clone(&self.env),
            self.memory_limit,
            self.runtime.config.runtime_fuel,
        )?;
        self.stats.instantiations.fetch_add(1, Ordering::Relaxed);
        Ok(inst)
    }

    fn release(&self, instance: Instance) {
        if instance.memory_size() > self.runtime.config.max_pooled_instance_memory_bytes {
            return;
        }
        let mut pool = self.pool.lock().unwrap_or_else(PoisonError::into_inner);
        if pool.len() >= MAX_IDLE_INSTANCES {
            return;
        }
        pool.push(Idle {
            instance,
            since: Instant::now(),
        });
    }

    fn checkout(&self) -> Result<Instance, CallError> {
        let idle = self
            .pool
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        match idle {
            Some(i) => Ok(i.instance),
            None => self.instantiate(),
        }
    }

    pub async fn call(
        self: &Arc<Self>,
        ctx: &CallContext,
        interface: &str,
        function: &str,
        args: Vec<u8>,
    ) -> Result<CallOutput, CallError> {
        self.call_with_bodies(ctx, interface, function, Vec::new(), |_| args)
            .await
    }

    pub fn call_with_bodies<'a, F: FnOnce(&[u32]) -> Vec<u8>>(
        self: &'a Arc<Self>,
        ctx: &'a CallContext,
        interface: &'a str,
        function: &'a str,
        inputs: Vec<Body>,
        build_args: F,
    ) -> impl std::future::Future<Output = Result<CallOutput, CallError>> + use<'a, F> {
        let mut f = Some(build_args);
        let prepared = prepare_bodies(inputs, &mut |handles| match f.take() {
            Some(f) => f(handles),
            None => Vec::new(),
        });
        self.call_prepared_result(ctx, interface, function, prepared)
    }

    #[inline(never)]
    async fn call_prepared_result(
        self: &Arc<Self>,
        ctx: &CallContext,
        interface: &str,
        function: &str,
        prepared: Result<(BodyTable, Vec<u8>), CallError>,
    ) -> Result<CallOutput, CallError> {
        let (table, args) = prepared?;
        Box::pin(self.call_prepared_inner(ctx, interface, function, table, args)).await
    }

    #[inline(never)]
    async fn call_prepared_inner(
        self: &Arc<Self>,
        ctx: &CallContext,
        interface: &str,
        function: &str,
        table: BodyTable,
        args: Vec<u8>,
    ) -> Result<CallOutput, CallError> {
        let export = core::export_name(interface, function);
        let now = Instant::now();
        let timeout_deadline = now + self.call_timeout;
        let deadline = ctx
            .deadline()
            .map_or(timeout_deadline, |d| d.min(timeout_deadline));
        let stream_deadline = now + self.runtime.config.max_stream_duration;
        let permit = tokio::time::timeout_at(deadline, Arc::clone(&self.permits).acquire_owned())
            .await
            .map_err(|_| CallError::Busy)?
            .map_err(|_| CallError::Busy)?;
        if self.shutdown.is_cancelled() {
            return Err(CallError::Cancelled);
        }
        let mut inst = self.checkout()?;

        let inner_ctx = if ctx.caller() == Some(self.id()) {
            ctx.clone()
        } else {
            ctx.enter(self.id())
        };
        let args = if interface == "provider" {
            inject_provider_now(args)
        } else {
            args
        };
        let bodies = Arc::new(Mutex::new(table));
        let leased_keys = Arc::new(Mutex::new(BTreeMap::new()));
        inst.store.data_mut().scope = Some(CallScope {
            ctx: inner_ctx,
            bodies: Arc::clone(&bodies),
            leased_keys: Arc::clone(&leased_keys),
            returned: false,
        });
        let opts = CallOptions {
            deadline,
            stream_deadline,
            fuel_slice: self.runtime.config.fuel_slice,
            max_call_fuel: self.runtime.config.max_call_fuel,
            stream_idle_timeout: self.runtime.config.stream_idle_timeout,
            no_writer_grace: self.runtime.config.stream_no_writer_grace,
        };
        let call_cancel = CancelToken::new();
        self.touch_used();

        let mut guard = CallGuard {
            plugin: self,
            bodies: &bodies,
            permit: Some(permit),
            finished: false,
        };
        let step = inst
            .call_inline(&export, &args, opts, &call_cancel, &self.shutdown)
            .await;
        guard.finished = true;
        let permit = guard.permit.take().ok_or(CallError::Cancelled)?;
        drop(guard);

        let (value, output_cancel) = match step {
            Ok(CallOutcome::Done(payload)) => {
                finish_call(self, inst, &bodies, permit, None);
                (payload, None)
            }
            Ok(CallOutcome::Streaming { value, cont }) => {
                let this = Arc::clone(self);
                let task_bodies = Arc::clone(&bodies);
                let task_cancel = call_cancel.clone();
                let plugin_cancel = self.shutdown.clone();
                tokio::spawn(async move {
                    let res = inst
                        .resume_streaming(*cont, &task_cancel, &plugin_cancel)
                        .await;
                    if let Err(err) = &res
                        && !matches!(err, CallError::Cancelled)
                    {
                        tracing::warn!(
                            plugin = %this.id(),
                            export = %export,
                            error = %err,
                            "插件流式响应后台任务异常终止"
                        );
                    }
                    finish_call(&this, inst, &task_bodies, permit, res.as_ref().err());
                });
                (Some(ReturnPayload::Json(value)), Some(call_cancel))
            }
            Err(e) => {
                finish_call(self, inst, &bodies, permit, Some(&e));
                return Err(e);
            }
        };
        let value = match value {
            Some(ReturnPayload::Json(v)) => Some(v),
            Some(ReturnPayload::Bytes(bytes)) => Some(
                zenpie_x::json::from_slice(&bytes)
                    .map_err(|e| CallError::Trap(format!("返回值不是合法 JSON：{e}")))?,
            ),
            None => None,
        };
        Ok(CallOutput {
            value,
            bodies,
            leased_keys,
            _cancel: output_cancel.map(CancelOnDrop),
        })
    }

    pub fn handler(self: &Arc<Self>, slot: Slot) -> Option<Arc<dyn SlotHandler>> {
        let iface = core::slot_interface(slot.as_str())?;
        self.slots.contains(&slot).then(|| {
            Arc::new(WasmSlotHandler {
                plugin: Arc::clone(self),
                interface: iface,
            }) as Arc<dyn SlotHandler>
        })
    }
}

struct WasmSlotHandler {
    plugin: Arc<WasmPlugin>,
    interface: &'static core::ExportInterface,
}

impl WasmSlotHandler {
    fn check_method(&self, method: &str) -> Result<(), BusError> {
        if self.interface.functions.contains(&method) {
            return Ok(());
        }
        Err(BusError::Plugin(PluginError::new(
            ErrorCode::Unsupported,
            format!("接口 `{}` 没有方法 `{method}`", self.interface.name),
        )))
    }

    fn is_provider_call(&self, method: &str) -> bool {
        self.interface.name == core::PROVIDER.name && method == "call"
    }

    async fn call_json(
        &self,
        ctx: &CallContext,
        method: &str,
        payload: &[u8],
    ) -> Result<Value, BusError> {
        let args = if payload.is_empty() {
            b"{}".to_vec()
        } else {
            payload.to_vec()
        };
        let out = self
            .plugin
            .call(ctx, self.interface.name, method, args)
            .await
            .map_err(|e| BusError::Plugin(e.into_plugin_error()))?;
        out.into_result().map_err(BusError::Plugin)
    }
}

impl SlotHandler for WasmSlotHandler {
    fn invoke<'a>(
        &'a self,
        ctx: &'a CallContext,
        method: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
        Box::pin(async move {
            self.check_method(method)?;
            if self.is_provider_call(method) {
                return invoke_provider_call_over_bus(&self.plugin, ctx, payload).await;
            }
            let value = self.call_json(ctx, method, payload).await?;
            Ok(zenpie_x::json::to_vec(&value).unwrap_or_default())
        })
    }

    fn invoke_value<'a>(
        &'a self,
        ctx: &'a CallContext,
        method: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Value, BusError>> {
        Box::pin(async move {
            self.check_method(method)?;
            if self.is_provider_call(method) {
                let bytes = invoke_provider_call_over_bus(&self.plugin, ctx, payload).await?;
                return zenpie_x::json::from_slice(&bytes).map_err(|_| {
                    BusError::Plugin(PluginError::internal("总线返回的不是合法 JSON"))
                });
            }
            self.call_json(ctx, method, payload).await
        })
    }

    fn wasm_plugin(&self) -> Option<Arc<WasmPlugin>> {
        Some(Arc::clone(&self.plugin))
    }
}

async fn invoke_provider_call_over_bus(
    plugin: &Arc<WasmPlugin>,
    ctx: &CallContext,
    payload: &[u8],
) -> Result<Vec<u8>, BusError> {
    let mut parsed: Value = if payload.is_empty() {
        zenpie_x::json::json!({})
    } else {
        zenpie_x::json::from_slice(payload).map_err(|e| {
            BusError::Plugin(PluginError::invalid_input(format!(
                "provider.call 载荷不是合法 JSON：{e}"
            )))
        })?
    };
    let mut inputs = Vec::new();
    let mut has_body = false;
    if let Some(req_obj) = parsed.get_mut("req").and_then(Value::as_object_mut) {
        if let Some(b64) = req_obj
            .remove("body_b64")
            .and_then(|v| v.as_str().map(str::to_string))
        {
            let bytes = zenpie_x::base64::decode_standard(b64.trim()).map_err(|e| {
                BusError::Plugin(PluginError::invalid_input(format!(
                    "req.body_b64 Base64 解码失败：{e}"
                )))
            })?;
            inputs.push(Body::from_bytes(bytes));
            has_body = true;
        } else if let Some(body_val) = req_obj.get("body")
            && !body_val.is_null()
        {
            let bytes = match body_val {
                Value::String(s) => s.as_bytes().to_vec(),
                other => zenpie_x::json::to_vec(other).unwrap_or_default(),
            };
            inputs.push(Body::from_bytes(bytes));
            has_body = true;
        }
    }
    let mut out = plugin
        .call_with_bodies(ctx, core::PROVIDER.name, "call", inputs, move |handles| {
            if has_body
                && let Some(&handle) = handles.first()
                && let Some(req_obj) = parsed.get_mut("req").and_then(Value::as_object_mut)
            {
                req_obj.insert("body".into(), Value::from(handle));
            }
            zenpie_x::json::to_vec(&parsed).unwrap_or_default()
        })
        .await
        .map_err(|e| BusError::Plugin(e.into_plugin_error()))?;

    let mut value =
        unwrap_result(out.value.take().unwrap_or(Value::Null)).map_err(BusError::Plugin)?;
    if let Some(map) = value.as_object_mut()
        && let Some(handle) = map
            .get("body")
            .and_then(Value::as_u64)
            .and_then(|h| u32::try_from(h).ok())
    {
        if let Some(body) = out.take_body(handle) {
            let raw = body
                .collect_limited(core::MAX_MESSAGE_BYTES)
                .await
                .map_err(BusError::Plugin)?;
            if raw.is_empty() {
                map.insert("body".into(), Value::Null);
            } else if let Ok(json_body) = zenpie_x::json::from_slice::<Value>(&raw) {
                map.insert("body".into(), json_body);
            } else {
                match String::from_utf8(raw) {
                    Ok(text) => {
                        map.insert("body".into(), Value::String(text));
                    }
                    Err(err) => {
                        map.remove("body");
                        map.insert(
                            "body_b64".into(),
                            Value::String(zenpie_x::base64::encode_standard(err.as_bytes())),
                        );
                    }
                }
            }
        } else {
            map.insert("body".into(), Value::Null);
        }
    }
    Ok(zenpie_x::json::to_vec(&value).unwrap_or_default())
}

fn inject_provider_now(mut args: Vec<u8>) -> Vec<u8> {
    let trimmed = args.trim_ascii();
    if trimmed.first() == Some(&b'{')
        && trimmed.last() == Some(&b'}')
        && !trimmed.windows(15).any(|w| w == br#""now-unix-secs""#)
        && let Some(close) = args.iter().rposition(|&b| b == b'}')
    {
        let inner = args[..close].trim_ascii();
        let is_empty = inner.last() == Some(&b'{');
        let now = zenpie_x::now_unix_secs();
        let suffix = if is_empty {
            format!(r#""now-unix-secs":{now}}}"#)
        } else {
            format!(r#","now-unix-secs":{now}}}"#)
        };
        args.truncate(close);
        args.extend_from_slice(suffix.as_bytes());
        return args;
    }
    let Ok(mut value) = zenpie_x::json::from_slice::<Value>(&args) else {
        return args;
    };
    let Some(obj) = value.as_object_mut() else {
        return args;
    };
    obj.insert(
        "now-unix-secs".into(),
        Value::from(zenpie_x::now_unix_secs()),
    );
    zenpie_x::json::to_vec(&value).unwrap_or(args)
}
