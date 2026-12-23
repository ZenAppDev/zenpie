mod body;
mod imports;
mod instance;
mod mcp_stdio;
mod net;
mod services;
mod validate;

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{Notify, Semaphore, oneshot};
use tokio::time::Instant;
use wasmi::{CompilationMode, Config, CustomFuelCosts, Engine, Linker, Module};
use zenpie_abi::core;
use zenpie_core::config::{DEFAULT_PROTOCOL_MAX_INSTANCES, MAX_PROTOCOL_MAX_INSTANCES};

pub use body::{Body, BodyTable, MAX_LIVE_HANDLES, PIPE_CAPACITY, TryNextChunk, live_body_handles};
pub use instance::{CallError, CallOptions};
pub use net::ReqwestTransport;
pub use services::{
    DirStorage, EventSink, FsLocalProbe, HostGrants, HostKeyPools, HostServices, HttpPolicy,
    HttpTransport, InboundResponse, KeyLease, KeyOutcome, KeyPoolRegistry, KeyPoolReportHook,
    LocalProbe, LogRecord, LogSink, MAX_VOLATILE_BYTES_PER_PLUGIN, MAX_VOLATILE_KEYS_PER_PLUGIN,
    MAX_VOLATILE_VALUE_BYTES, MemorySettings, MemorySink, OutboundRequest, PersistedKeyHealth,
    PluginStorage, SettingsProvider, VOLATILE_CAS_MAGIC, VOLATILE_KEY_PREFIX, validate_storage_key,
};
pub use validate::{AbiSection, LoadError, validate_module};

use crate::bus::{BoxFuture, BusError, CallContext, ErrorCode, PluginError, SlotHandler};
use crate::{Manifest, Slot};
use imports::{CallScope, HostState, PluginEnv, lock};
use instance::Instance;

const WASM_PAGE: u64 = 64 * 1024;

pub const DEFAULT_IDLE_RECLAIM: Duration = Duration::from_secs(30);
pub const MAX_POOLED_INSTANCE_MEMORY_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_LAZY_MODULE_EVICT_AFTER: Duration = Duration::from_secs(120);
const MAX_IDLE_INSTANCES: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeConfig {
    pub fuel_slice: u64,
    pub runtime_fuel: u64,
    pub default_call_timeout: Duration,
    pub max_call_timeout: Duration,
    pub provider_call_timeout: Duration,
    pub tools_call_timeout: Duration,
    pub stream_idle_timeout: Duration,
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
            fuel_slice: 1_000_000,
            runtime_fuel: 50_000_000,
            default_call_timeout: Duration::from_secs(15),
            max_call_timeout: Duration::from_secs(120),
            provider_call_timeout: Duration::from_secs(600),
            tools_call_timeout: Duration::from_secs(60),
            stream_idle_timeout: Duration::from_secs(60),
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
                bytes_copied_per_fuel: 64,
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

    fn memory_limit_mb(&self, manifest: &Manifest) -> u32 {
        manifest
            .limits
            .max_memory_mb
            .unwrap_or(self.config.default_memory_mb)
            .min(self.config.max_memory_mb)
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
        let timeout = call_timeout(&self.config, limits.call_timeout_ms, is_provider, is_tools);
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
        if manifest.capabilities.allow_private_network && slots.iter().all(|s| *s == Slot::Provider)
        {
            services.http = services.http_private.clone();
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
            created_at: Instant::now(),
            stats: Stats::default(),
        })
    }
}

fn call_timeout(
    config: &RuntimeConfig,
    declared_ms: Option<u32>,
    is_provider: bool,
    is_tools: bool,
) -> Duration {
    let (default, cap) = if is_provider {
        (
            config.provider_call_timeout,
            config.provider_call_timeout.max(config.max_call_timeout),
        )
    } else if is_tools {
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
    pub fn abi(&self) -> &AbiSection {
        &self.inner.abi
    }

    pub fn size(&self) -> usize {
        self.inner.size
    }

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
}

#[derive(Debug, Default)]
struct Stats {
    instantiations: AtomicU64,
    traps: AtomicU64,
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
pub struct CallOutput {
    pub value: Option<Value>,
    bodies: Arc<Mutex<BodyTable>>,
    leased_keys: Arc<Mutex<Vec<(String, String)>>>,
}

impl CallOutput {
    pub fn take_body(&self, handle: u32) -> Option<Body> {
        lock(&self.bodies).take(handle)
    }

    pub fn live_handles(&self) -> usize {
        lock(&self.bodies).live()
    }

    pub fn leased_keys(&self) -> Vec<(String, String)> {
        self.leased_keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn last_leased_key(&self, pool_id: &str) -> Option<String> {
        self.leased_keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .rev()
            .find(|(pool, _)| pool == pool_id)
            .map(|(_, key_id)| key_id.clone())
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

    pub fn traps(&self) -> u64 {
        self.stats.traps.load(Ordering::Relaxed)
    }

    pub fn idle_instances(&self) -> usize {
        self.pool
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub fn idle_memory_bytes(&self) -> usize {
        self.pool
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|i| i.instance.memory_size())
            .sum()
    }

    pub fn idle_reclaim(&self) -> Duration {
        self.idle_reclaim
    }

    pub(crate) fn oldest_idle_age(&self) -> Option<Duration> {
        let pool = self.pool.lock().unwrap_or_else(PoisonError::into_inner);
        let oldest = pool.iter().map(|i| i.since).min()?;
        Some(oldest.elapsed())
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
            drop(instance);
            return;
        }
        let mut pool = self.pool.lock().unwrap_or_else(PoisonError::into_inner);
        if pool.len() >= MAX_IDLE_INSTANCES {
            drop(pool);
            drop(instance);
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

    pub async fn call_with_bodies(
        self: &Arc<Self>,
        ctx: &CallContext,
        interface: &str,
        function: &str,
        inputs: Vec<Body>,
        build_args: impl FnOnce(&[u32]) -> Vec<u8>,
    ) -> Result<CallOutput, CallError> {
        let mut table = BodyTable::default();
        let mut handles = Vec::with_capacity(inputs.len());
        for body in inputs {
            handles.push(table.insert(body).map_err(|e| CallError::Trap(e.message))?);
        }
        let args = build_args(&handles);
        self.call_prepared(ctx, interface, function, table, args)
            .await
    }

    #[inline(never)]
    async fn call_prepared(
        self: &Arc<Self>,
        ctx: &CallContext,
        interface: &str,
        function: &str,
        table: BodyTable,
        args: Vec<u8>,
    ) -> Result<CallOutput, CallError> {
        let export = self.module.abi().generation().map_or_else(
            || core::export_name(interface, function),
            |g| g.export_name(interface, function),
        );
        let timeout_deadline = Instant::now() + self.call_timeout;
        let deadline = ctx
            .deadline()
            .map_or(timeout_deadline, |d| d.min(timeout_deadline));
        let permit = tokio::time::timeout_at(deadline, Arc::clone(&self.permits).acquire_owned())
            .await
            .map_err(|_| CallError::Busy)?
            .map_err(|_| CallError::Busy)?;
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
        let leased_keys = Arc::new(Mutex::new(Vec::new()));
        inst.store.data_mut().scope = Some(CallScope {
            ctx: inner_ctx,
            bodies: Arc::clone(&bodies),
            leased_keys: Arc::clone(&leased_keys),
            returned: false,
        });
        let opts = CallOptions {
            deadline,
            fuel_slice: self.runtime.config.fuel_slice,
            stream_idle_timeout: self.runtime.config.stream_idle_timeout,
        };
        self.touch_used();

        let (tx, rx) = oneshot::channel();
        let this = Arc::clone(self);
        let task_bodies = Arc::clone(&bodies);
        tokio::spawn(async move {
            let mut early = Some(tx);
            let result = inst.call(&export, &args, opts, &mut early).await;
            {
                let mut table = lock(&task_bodies);
                match &result {
                    Err(e) => {
                        let err = e.clone().into_plugin_error();
                        table.finish_all_writers(&err);
                    }
                    Ok(_) => table.close_writers(),
                }
            }
            let data = inst.store.data_mut();
            data.scope = None;
            data.inbox = None;
            data.pending = None;
            match &result {
                Err(CallError::Cancelled) => {}
                Err(_) => {
                    this.stats.traps.fetch_add(1, Ordering::Relaxed);
                }
                Ok(_) => {
                    this.release(inst);
                }
            }
            this.touch_used();
            drop(permit);
            this.runtime.notify_activity();
            if let Some(tx) = early.take() {
                let _ = tx.send(result);
            }
        });

        let value = rx
            .await
            .map_err(|_| CallError::Trap("驱动任务意外结束".into()))??;
        let value = match value {
            Some(instance::ReturnPayload::Json(v)) => Some(v),
            Some(instance::ReturnPayload::Bytes(bytes)) => Some(
                zenpie_x::json::from_slice(&bytes)
                    .map_err(|e| CallError::Trap(format!("返回值不是合法 JSON：{e}")))?,
            ),
            None => None,
        };
        Ok(CallOutput {
            value,
            bodies,
            leased_keys,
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

impl SlotHandler for WasmSlotHandler {
    fn invoke<'a>(
        &'a self,
        ctx: &'a CallContext,
        method: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
        Box::pin(async move {
            if !self.interface.functions.contains(&method) {
                return Err(BusError::Plugin(PluginError::new(
                    ErrorCode::Unsupported,
                    format!("接口 `{}` 没有方法 `{method}`", self.interface.name),
                )));
            }
            if self.interface.name == core::PROVIDER.name && method == "call" {
                return invoke_provider_call_over_bus(&self.plugin, ctx, payload).await;
            }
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
            let value = out.into_result().map_err(BusError::Plugin)?;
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
            if !self.interface.functions.contains(&method) {
                return Err(BusError::Plugin(PluginError::new(
                    ErrorCode::Unsupported,
                    format!("接口 `{}` 没有方法 `{method}`", self.interface.name),
                )));
            }
            if self.interface.name == core::PROVIDER.name && method == "call" {
                let bytes = invoke_provider_call_over_bus(&self.plugin, ctx, payload).await?;
                return zenpie_x::json::from_slice(&bytes).map_err(|_| {
                    BusError::Plugin(PluginError::internal("总线返回的不是合法 JSON"))
                });
            }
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
    use base64::Engine as _;

    let mut parsed: Value = if payload.is_empty() {
        serde_json::json!({})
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
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|e| {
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
        if let Some(mut body) = out.take_body(handle) {
            let mut raw = Vec::new();
            while let Some(chunk) = body.next_chunk().await {
                let chunk = chunk.map_err(BusError::Plugin)?;
                if raw.len().saturating_add(chunk.len()) > core::MAX_MESSAGE_BYTES {
                    return Err(BusError::Plugin(PluginError::new(
                        ErrorCode::QuotaExhausted,
                        format!(
                            "provider.call 响应体超过总线消息上限 {} 字节",
                            core::MAX_MESSAGE_BYTES
                        ),
                    )));
                }
                raw.extend_from_slice(&chunk);
            }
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
                            Value::String(
                                base64::engine::general_purpose::STANDARD.encode(err.into_bytes()),
                            ),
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

#[cfg(test)]
mod tests {
    use super::{RuntimeConfig, call_timeout, inject_provider_now};
    use std::time::Duration;

    #[test]
    fn provider_clock_is_injected_by_the_host() {
        let args = inject_provider_now(br#"{"provider-id":"demo"}"#.to_vec());
        let value: serde_json::Value = zenpie_x::json::from_slice(&args).expect("json");
        assert!(value["now-unix-secs"].as_i64().is_some_and(|now| now > 0));
    }

    #[test]
    fn provider_and_tools_calls_default_to_their_slot_budgets() {
        let cfg = RuntimeConfig {
            provider_call_timeout: Duration::from_secs(600),
            ..RuntimeConfig::default()
        };
        let s = Duration::from_secs;
        assert_eq!(call_timeout(&cfg, None, true, false), s(600));
        assert_eq!(call_timeout(&cfg, Some(600_000), true, false), s(600));
        assert_eq!(call_timeout(&cfg, Some(3_600_000), true, false), s(600));
        assert_eq!(call_timeout(&cfg, Some(5_000), true, false), s(5));
        assert_eq!(call_timeout(&cfg, None, false, true), s(60));
        assert_eq!(call_timeout(&cfg, Some(90_000), false, true), s(90));
        assert_eq!(
            call_timeout(&cfg, Some(600_000), false, true),
            cfg.max_call_timeout
        );
        assert_eq!(
            call_timeout(&cfg, None, false, false),
            cfg.default_call_timeout
        );
        assert_eq!(
            call_timeout(&cfg, Some(600_000), false, false),
            cfg.max_call_timeout
        );
    }

    #[tokio::test]
    async fn caller_cancellation_releases_permit_and_discards_instance_without_counting_trap() {
        use std::sync::{Arc, Mutex};
        use tokio::sync::Semaphore;
        use wasmi::Module;
        use zenpie_abi::core::{CURRENT, EXPORT_ALLOC, EXPORT_FREE, EXPORT_MEMORY, HOST_MODULE};

        use super::{
            AbiSection, HostServices, ModuleInner, PluginEnv, Stats, WasmModule, WasmPlugin,
            WasmRuntime,
        };
        use crate::Capabilities;
        use crate::bus::CallContext;

        let slow_export = CURRENT.export_name("observer", "on-event");
        let fast_export = CURRENT.export_name("observer", "fast");
        let wat_src = format!(
            r#"(module
                (import "{HOST_MODULE}" "sleep-ms" (func $sleep (param i32 i32) (result i64)))
                (memory (export "{EXPORT_MEMORY}") 1)
                (data (i32.const 64) "{{\"ms\":30000}}")
                (func (export "{EXPORT_ALLOC}") (param i32 i32) (result i32)
                    (i32.const 1024))
                (func (export "{EXPORT_FREE}") (param i32 i32 i32))
                (func (export "{slow_export}") (param i32 i32) (result i64)
                    (drop (call $sleep (i32.const 64) (i32.const 12)))
                    (i64.const 0))
                (func (export "{fast_export}") (param i32 i32) (result i64)
                    (i64.const 0))
            )"#
        );
        let wasm_bytes = wat::parse_str(&wat_src).expect("valid wat");
        let (engine, linker) = WasmRuntime::new_engine_and_linker();
        let compiled = Module::new(&engine, &wasm_bytes).expect("compile");
        let runtime = WasmRuntime::new(RuntimeConfig {
            max_instances: 1,
            ..RuntimeConfig::default()
        });
        let module = WasmModule {
            inner: Arc::new(ModuleInner {
                engine,
                linker,
                module: compiled,
                abi: AbiSection {
                    abi: CURRENT.abi.into(),
                    wit: format!("{}@{}", CURRENT.wit_package, CURRENT.wit_version),
                    worlds: vec!["observer".into()],
                    sdk: String::new(),
                },
                size: wasm_bytes.len(),
            }),
        };
        let plugin = Arc::new(WasmPlugin {
            runtime,
            module,
            env: Arc::new(PluginEnv {
                plugin_id: "test-cancel-stats".into(),
                caps: Capabilities::default(),
                is_mcp: false,
                services: HostServices::default(),
            }),
            slots: vec![crate::Slot::Observer],
            call_timeout: Duration::from_secs(30),
            idle_reclaim: Duration::from_secs(60),
            memory_limit: 4 * 1024 * 1024,
            pool: Mutex::new(Vec::new()),
            max_permits: 1,
            permits: Arc::new(Semaphore::new(1)),
            created_at: tokio::time::Instant::now(),
            stats: Stats::default(),
        });

        let cancelled = tokio::time::timeout(
            Duration::from_millis(40),
            plugin.call(&CallContext::host(), "observer", "on-event", b"{}".to_vec()),
        )
        .await;
        assert!(cancelled.is_err(), "outer timeout should cancel the call");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while plugin.active_calls() > 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "permit was not released promptly after cancellation"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(plugin.traps(), 0, "cancellation must not increment traps");
        assert_eq!(
            plugin.idle_instances(),
            0,
            "dirty cancelled instance must not return to pool"
        );
        assert_eq!(plugin.instantiations(), 1);

        plugin
            .call(&CallContext::host(), "observer", "fast", b"{}".to_vec())
            .await
            .expect("subsequent call should succeed immediately");
        assert_eq!(plugin.traps(), 0);
        assert_eq!(plugin.instantiations(), 2);
        assert_eq!(plugin.idle_instances(), 1);
    }
}
