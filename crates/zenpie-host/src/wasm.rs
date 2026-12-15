//! Track A：纯 Rust `wasmi` Core Wasm 运行时（03-plugin-abi.md 的「WIT 接口分层」与「加载器的七个阶段」两节，ADR-0002、ADR-0003）。
//!
//! ```text
//! WasmRuntime ──compile()──▶ WasmModule（Stage 3：Arc<Module> 常驻；Stage 4 前半：静态校验）
//!      │
//!      └──plugin()──▶ WasmPlugin（实例池 + 能力环境）──handler()──▶ SlotHandler（接入能力槽位总线）
//!                        │
//!                        └─ call()：取实例 → call_resumable 驱动（fuel 分片 + 墙钟超时）→ 归还 / 作废
//! ```
//!
//! **实例池与状态模型**（本实现的取舍）：多实例、实例本身不承诺状态——
//! 每次调用独占一个实例，用完归还；陷阱即作废；并发度受 `max_instances` 约束。
//! 需要跨调用状态的插件用 `storage-*`。实测实例化 25 µs、单实例 384 KB，代价很低。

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

/// Wasm 线性内存页大小。
const WASM_PAGE: u64 = 64 * 1024;

/// `protocol` 独占槽位并发实例池默认上限（12-protocol-translation.md 的「一个请求怎么被转换」一节）。
pub const DEFAULT_PROTOCOL_MAX_INSTANCES: usize = 32;
/// `protocol` 独占槽位并发实例池宿主硬上限。
pub const MAX_PROTOCOL_INSTANCES: usize = 128;
/// 默认闲置实例回收时间（60 秒，缩短空闲 Wasm 实例线性内存滞留）。
pub const DEFAULT_IDLE_RECLAIM: Duration = Duration::from_secs(60);
/// 归还实例池时的线性内存上限（4 MiB）：调用过程中膨胀超过该阈值的实例直接丢弃。
pub const MAX_POOLED_INSTANCE_MEMORY_BYTES: usize = 4 * 1024 * 1024;
/// 长期闲置 `lazy` 插件的 `WasmModule` 冷淘汰阈值（300 秒）。
pub const DEFAULT_LAZY_MODULE_EVICT_AFTER: Duration = Duration::from_secs(300);

/// 运行时配置（宿主硬上限；插件 `[limits]` 只能在这之内收窄或声明期望）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeConfig {
    /// fuel 分片，默认 1 M。
    pub fuel_slice: u64,
    /// 分配/释放等运行时函数的 fuel 上限。
    pub runtime_fuel: u64,
    /// 默认单次调用超时（`[limits].call_timeout_ms` 缺省时）。
    pub default_call_timeout: Duration,
    /// 单次调用超时的宿主硬上限。
    pub max_call_timeout: Duration,
    /// `provider` 插件的单次调用超时（缺省值兼硬上限）。
    ///
    /// 非流式推理要等上游生成完整个回复才拿到响应头，`provider.call` 在这之前一直挂在 `http-send` 上，
    /// 所以按单次推理请求的预算给，不用通用的 `default_call_timeout`；调用方 `CallContext` 的预算仍会再收窄。
    pub provider_call_timeout: Duration,
    /// `tools` 插件的默认单次调用超时（如生图/生视频同步与 20s 混合轮询，默认 60s，受 `max_call_timeout` 钳制）。
    pub tools_call_timeout: Duration,
    /// 提前返回后的无进展超时（03-plugin-abi.md 的「宿主与插件之间怎么传数据」一节）。
    pub stream_idle_timeout: Duration,
    /// 默认线性内存上限（MiB，默认 64）。
    pub default_memory_mb: u32,
    /// 线性内存的宿主硬上限（MiB）。
    pub max_memory_mb: u32,
    /// 单插件最大并发实例数。
    pub max_instances: usize,
    /// `protocol` 独占槽位最大并发实例数（默认 32，硬上限 128）。
    pub protocol_max_instances: usize,
    /// 默认闲置回收时间（`[limits].idle_reclaim_secs` 缺省时，默认 60 秒）。
    pub default_idle_reclaim: Duration,
    /// 归还实例池时允许保留的最大线性内存字节数（默认 4 MiB，超出直接丢弃）。
    pub max_pooled_instance_memory_bytes: usize,
    /// 长期闲置 `lazy` 插件的 `WasmModule` 冷淘汰时间（默认 300 秒）。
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

/// `wasmi` 运行时工厂：保存统一宿主配置与编译计数。
///
/// 每个已编译 [`WasmModule`] 持有独立的 `wasmi::Engine` 与 `Linker`：
/// `wasmi` 的 `Engine::code_map` 是追加式 Arena，只有随 `Engine` 一同析构才会把已翻译字节码归还给分配器。
/// 独立 `Engine` 可确保临时元数据探测、Stage 6 热重载与长期闲置 `lazy` 模块冷淘汰实现真正的 100% 内存回收。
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
    /// 新建运行时配置句柄。
    pub fn new(config: RuntimeConfig) -> Self {
        Self {
            config,
            compiles: Arc::new(AtomicU64::new(0)),
            activity: Arc::new(Notify::new()),
        }
    }

    /// 标记发生了插件装载或调用活动，唤醒事件驱动的闲置回收任务。
    pub(crate) fn notify_activity(&self) {
        self.activity.notify_one();
    }

    /// 等待下一次插件装载或调用活动（供事件驱动的闲置回收任务在完全空闲时挂起）。
    pub(crate) async fn wait_for_activity(&self) {
        self.activity.notified().await;
    }

    /// 构造一个带 `LazyTranslation` 与 fuel 计量的独立 `wasmi::Engine` 与宿主 `Linker`。
    fn new_engine_and_linker() -> (Engine, Linker<HostState>) {
        let mut c = Config::default();
        c.consume_fuel(true)
            .compilation_mode(CompilationMode::LazyTranslation)
            .fuel_cost(CustomFuelCosts {
                bytes_copied_per_fuel: 64,
                // wasmi（版本以根 Cargo.toml 为准）在懒翻译时若剩余 fuel 低于翻译成本，compile_or_get_func_entry
                // 会把 ResumableOutOfFuelError 包装成普通 Error 陷阱而不是可恢复的 OutOfFuel；
                // 模块已在 Stage 3 完成校验，翻译成本不再从执行分片中扣除。
                fuel_per_bytes_translated: 0,
                fuel_per_bytes_validated: 0,
            });
        let engine = Engine::new(&c);
        // 链接器只注册固定的宿主函数，失败属于宿主自身缺陷。
        let linker =
            imports::build_linker(&engine).unwrap_or_else(|e| panic!("宿主导入注册失败：{e}"));
        (engine, linker)
    }

    /// 运行时配置。
    pub fn config(&self) -> &RuntimeConfig {
        &self.config
    }

    /// 累计 `Module::new` 次数（性能不变量：同一插件只编译一次，05-e2e-testing.md 的「性能基准」一节）。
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

    /// Stage 3 + Stage 4 前半：编译为独立 `Engine` 下的常驻字节码并做静态校验。不执行任何插件代码。
    pub fn compile(&self, bytes: &[u8], manifest: &Manifest) -> Result<WasmModule, LoadError> {
        let started = std::time::Instant::now();
        let (engine, linker) = Self::new_engine_and_linker();
        let module = Module::new(&engine, bytes).map_err(|e| LoadError::Compile(e.to_string()))?;
        self.compiles.fetch_add(1, Ordering::Relaxed);
        let compile_time = started.elapsed();
        let pages = u64::from(self.memory_limit_mb(manifest)) * 1024 * 1024 / WASM_PAGE;
        let abi = validate_module(&module, bytes, manifest, pages)?;
        Ok(WasmModule {
            inner: Arc::new(ModuleInner {
                engine,
                linker,
                module,
                abi,
                compile_time,
                size: bytes.len(),
            }),
        })
    }

    /// 以已确认的清单与宿主服务构造可调用的插件（此时还没有任何实例）。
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
                .clamp(1, MAX_PROTOCOL_INSTANCES)
        } else {
            self.config.max_instances.max(1)
        };
        if manifest.capabilities.allow_private_network && slots.iter().all(|s| *s == Slot::Provider)
        {
            // 未注入内网客户端时保持 None，让 http-send 明确返回 unsupported。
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

/// 解析插件的单次调用超时：`[limits].call_timeout_ms` 只是期望值，由宿主钳制。
///
/// - `provider` 插件缺省用 `provider_call_timeout`，硬上限取它与通用上限中较大的一个；
/// - `tools` 插件缺省用 `tools_call_timeout`（默认 60 s），硬上限是 `max_call_timeout`（120 s）；
/// - 其他插件缺省用 `default_call_timeout`，硬上限是 `max_call_timeout`。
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
    compile_time: Duration,
    size: usize,
}

/// 已编译、已通过静态校验的模块：`Arc<wasmi::Module>` 常驻内存，克隆零成本。
#[derive(Clone)]
pub struct WasmModule {
    inner: Arc<ModuleInner>,
}

impl fmt::Debug for WasmModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WasmModule")
            .field("abi", &self.inner.abi)
            .field("compile_time", &self.inner.compile_time)
            .field("size", &self.inner.size)
            .finish()
    }
}

impl WasmModule {
    /// 解析后的 `zenpie:abi` 段。
    pub fn abi(&self) -> &AbiSection {
        &self.inner.abi
    }

    /// `Module::new` 耗时。
    pub fn compile_time(&self) -> Duration {
        self.inner.compile_time
    }

    /// 字节码大小。
    pub fn size(&self) -> usize {
        self.inner.size
    }

    /// 观察模块是否已被全部释放（Stage 6「100% 回收」断言用）。
    pub fn downgrade(&self) -> WeakModule {
        WeakModule(Arc::downgrade(&self.inner))
    }
}

/// [`WasmModule`] 的弱引用。
#[derive(Clone)]
pub struct WeakModule(std::sync::Weak<ModuleInner>);

impl fmt::Debug for WeakModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("WeakModule").field(&self.is_alive()).finish()
    }
}

impl WeakModule {
    /// 模块是否仍被持有。
    pub fn is_alive(&self) -> bool {
        self.0.strong_count() > 0
    }
}

#[derive(Debug, Default)]
struct Stats {
    instantiations: AtomicU64,
    calls: AtomicU64,
    traps: AtomicU64,
    last_used_offset_ms: AtomicU64,
}

struct Idle {
    instance: Instance,
    since: Instant,
}

/// 一个已加载的 Wasm 插件：实例池 + 能力环境。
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

/// 一次导出调用的结果。
///
/// 持有本次调用的句柄表：调用方从里面取走响应体（[`CallOutput::take_body`]）；
/// 本对象析构即回收全部未取走的句柄（03-plugin-abi.md 的「值的编码规则」一节：句柄只在当次导出调用内有效）。
#[derive(Debug)]
pub struct CallOutput {
    /// WIT 返回值的 JSON（含 `result` 信封）；无返回值时为 `None`。
    pub value: Option<Value>,
    bodies: Arc<Mutex<BodyTable>>,
}

impl CallOutput {
    /// 取走读句柄对应的流。
    pub fn take_body(&self, handle: u32) -> Option<Body> {
        lock(&self.bodies).take(handle)
    }

    /// 本次调用仍存活的句柄数（供跨仓插件测试夹具做零泄漏断言）。
    pub fn live_handles(&self) -> usize {
        lock(&self.bodies).live()
    }

    /// 把 `{"ok": v}` / `{"err": e}` 信封拆开。
    pub fn into_result(self) -> Result<Value, PluginError> {
        unwrap_result(self.value.unwrap_or(Value::Null))
    }
}

/// 拆开 WIT `result` 信封；不是信封的值原样当作成功值。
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
    /// 插件 id。
    pub fn id(&self) -> &str {
        &self.env.plugin_id
    }

    /// 底层模块。
    pub fn module(&self) -> &WasmModule {
        &self.module
    }

    /// 累计实例化次数。
    pub fn instantiations(&self) -> u64 {
        self.stats.instantiations.load(Ordering::Relaxed)
    }

    /// 实例池并发上限。
    pub fn max_instances(&self) -> usize {
        self.max_permits
    }

    /// 当前正在执行中的并发调用数（含提前返回后的流式任务）。
    pub fn active_calls(&self) -> usize {
        self.max_permits
            .saturating_sub(self.permits.available_permits())
    }

    /// 累计调用次数。
    pub fn calls(&self) -> u64 {
        self.stats.calls.load(Ordering::Relaxed)
    }

    /// 累计陷阱（实例作废）次数。
    pub fn traps(&self) -> u64 {
        self.stats.traps.load(Ordering::Relaxed)
    }

    /// 池内空闲实例数。
    pub fn idle_instances(&self) -> usize {
        self.pool
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// 池内空闲实例的线性内存总字节数。
    pub fn idle_memory_bytes(&self) -> usize {
        self.pool
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|i| i.instance.memory_size())
            .sum()
    }

    /// 生效的闲置回收时间。
    pub fn idle_reclaim(&self) -> Duration {
        self.idle_reclaim
    }

    /// 池内最早放回的空闲实例已闲置的单调时长；池空时返回 `None`。
    pub(crate) fn oldest_idle_age(&self) -> Option<Duration> {
        let pool = self.pool.lock().unwrap_or_else(PoisonError::into_inner);
        let oldest = pool.iter().map(|i| i.since).min()?;
        Some(oldest.elapsed())
    }

    /// 唤醒所属运行时关联的闲置回收器（由加载器在插件正式入表或懒初始化完成后触发）。
    pub(crate) fn notify_activity(&self) {
        self.runtime.notify_activity();
    }

    /// 距离最近一次调用（或初始化）已经过的单调时长，供 `lazy` 模块冷淘汰判定。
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

    /// Stage 5 闲置回收：释放空闲超过 `idle` 的实例，保留 `Arc<Module>` 以便瞬时重新实例化。
    pub fn reclaim_idle(&self, idle: Duration) -> usize {
        let now = Instant::now();
        let mut pool = self.pool.lock().unwrap_or_else(PoisonError::into_inner);
        let before = pool.len();
        pool.retain(|i| now.duration_since(i.since) < idle);
        before - pool.len()
    }

    /// 预热一个实例（Stage 4 后半：实例化可行性核验，同时摊掉首次调用的实例化成本）。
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
            // 线性内存已超过保留上限：直接丢弃实例释放线性内存，避免高水位常驻空闲池。
            drop(instance);
            return;
        }
        self.pool
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Idle {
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

    /// 调用一个导出：`interface` / `function` 为 WIT 名，`args` 为参数对象 JSON（03-plugin-abi.md 的「值的编码规则」一节）。
    ///
    /// 调用在独立 tokio 任务里执行：提前返回（见03-plugin-abi.md 的「宿主与插件之间怎么传数据」一节）时本函数先返回，插件在后台继续写管道；
    /// 调用方 drop 返回的 future 不会打断插件，插件由超时或下游关闭结束。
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

    /// 带输入流的调用：先把 `inputs` 放进本次调用的句柄表，再用分到的句柄号构造参数
    /// （网关把客户端请求体作为 `http-request.body` 交给 provider 插件时使用）。
    pub async fn call_with_bodies(
        self: &Arc<Self>,
        ctx: &CallContext,
        interface: &str,
        function: &str,
        inputs: Vec<Body>,
        build_args: impl FnOnce(&[u32]) -> Vec<u8>,
    ) -> Result<CallOutput, CallError> {
        // 按模块所属 ABI 代拼导出名（Stage 4 已保证代一定存在）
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

        // 插件内部再发起的总线调用以「本插件」身份进入（use_slots 授权与防环都基于调用链）。
        let inner_ctx = if ctx.caller() == Some(self.id()) {
            ctx.clone()
        } else {
            ctx.enter(self.id())
        };
        let mut table = BodyTable::default();
        let mut handles = Vec::with_capacity(inputs.len());
        for body in inputs {
            handles.push(table.insert(body).map_err(|e| CallError::Trap(e.message))?);
        }
        let args = build_args(&handles);
        let args = if interface == "provider" {
            inject_provider_now(args)
        } else {
            args
        };
        let bodies = Arc::new(Mutex::new(table));
        inst.store.data_mut().scope = Some(CallScope {
            ctx: inner_ctx,
            bodies: Arc::clone(&bodies),
            returned: false,
        });
        let opts = CallOptions {
            deadline,
            fuel_slice: self.runtime.config.fuel_slice,
            stream_idle_timeout: self.runtime.config.stream_idle_timeout,
        };
        self.stats.calls.fetch_add(1, Ordering::Relaxed);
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
                    // 提前返回之后陷阱：以 body-finish(err) 语义结束全部管道（03-plugin-abi.md 的「宿主与插件之间怎么传数据」一节）。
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
                Err(CallError::Cancelled) => {
                    // 调用方主动取消：半途实例已不可安全复用，直接丢弃释放许可，但不计入插件陷阱统计。
                }
                Err(_) => {
                    this.stats.traps.fetch_add(1, Ordering::Relaxed);
                    // 陷阱的实例直接丢弃（03-plugin-abi.md 的「加载器的七个阶段」一节）。
                }
                Ok(_) => {
                    this.release(inst);
                }
            }
            this.touch_used();
            drop(permit);
            // 先归还实例并释放并发许可，再唤醒回收器并交付结果，确保回收器读取到最新的 active_calls 与池状态。
            this.runtime.notify_activity();
            // 提前返回的调用早在03-plugin-abi.md 的「宿主与插件之间怎么传数据」一节的 `return` 处交付过结果，这里 `early` 已为空。
            if let Some(tx) = early.take() {
                let _ = tx.send(result);
            }
        });

        let value = rx
            .await
            .map_err(|_| CallError::Trap("驱动任务意外结束".into()))??;
        let value = match value {
            Some(bytes) => Some(
                serde_json::from_slice(&bytes)
                    .map_err(|e| CallError::Trap(format!("返回值不是合法 JSON：{e}")))?,
            ),
            None => None,
        };
        Ok(CallOutput { value, bodies })
    }

    /// 接入能力槽位总线的处理器（槽位决定导出接口）。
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

/// 总线处理器：`bus-invoke(slot, method, payload)` → 该槽位接口的同名导出。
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
            Ok(serde_json::to_vec(&value).unwrap_or_default())
        })
    }

    fn wasm_plugin(&self) -> Option<Arc<WasmPlugin>> {
        Some(Arc::clone(&self.plugin))
    }
}

/// 跨插件总线调用 `provider::call` 的 `BodyHandle` 桥接：
///
/// Wasm 插件不能跨实例传递 `BodyHandle`，因此入参中的 `req.body`（JSON 值/字符串）或 `req.body_b64`
/// 由宿主转为本次调用的 `Body::from_bytes` 句柄；返回体中的响应句柄由宿主按 `MAX_MESSAGE_BYTES` 上限
/// 排空并还原为 JSON `body`（或二进制 `body_b64`），同时严防超大流式响应（如视频）挤爆线性内存。
async fn invoke_provider_call_over_bus(
    plugin: &Arc<WasmPlugin>,
    ctx: &CallContext,
    payload: &[u8],
) -> Result<Vec<u8>, BusError> {
    use base64::Engine as _;

    let mut parsed: Value = if payload.is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_slice(payload).map_err(|e| {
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
                other => serde_json::to_vec(other).unwrap_or_default(),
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
            serde_json::to_vec(&parsed).unwrap_or_default()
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
            } else if let Ok(json_body) = serde_json::from_slice::<Value>(&raw) {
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
    Ok(serde_json::to_vec(&value).unwrap_or_default())
}

fn inject_provider_now(args: Vec<u8>) -> Vec<u8> {
    let Ok(mut value) = serde_json::from_slice::<Value>(&args) else {
        return args;
    };
    let Some(obj) = value.as_object_mut() else {
        return args;
    };
    obj.insert(
        "now-unix-secs".into(),
        Value::from(zenpie_x::now_unix_secs()),
    );
    serde_json::to_vec(&value).unwrap_or(args)
}

#[cfg(test)]
mod tests {
    use super::{RuntimeConfig, call_timeout, inject_provider_now};
    use std::time::Duration;

    #[test]
    fn provider_clock_is_injected_by_the_host() {
        let args = inject_provider_now(br#"{"provider-id":"demo"}"#.to_vec());
        let value: serde_json::Value = serde_json::from_slice(&args).expect("json");
        assert!(value["now-unix-secs"].as_i64().is_some_and(|now| now > 0));
    }

    #[test]
    fn provider_and_tools_calls_default_to_their_slot_budgets() {
        let cfg = RuntimeConfig {
            provider_call_timeout: Duration::from_secs(600),
            ..RuntimeConfig::default()
        };
        let s = Duration::from_secs;
        // 未声明 call_timeout_ms 的 provider 插件不再落到通用的 15 s
        assert_eq!(call_timeout(&cfg, None, true, false), s(600));
        // 声明 600 s 的 provider 插件能用满预算，而不是被通用上限 120 s 钳住
        assert_eq!(call_timeout(&cfg, Some(600_000), true, false), s(600));
        assert_eq!(call_timeout(&cfg, Some(3_600_000), true, false), s(600));
        // 插件自己收窄的期望照样生效
        assert_eq!(call_timeout(&cfg, Some(5_000), true, false), s(5));
        // Slot::Tools 插件默认 60 s，受 max_call_timeout (120 s) 钳制
        assert_eq!(call_timeout(&cfg, None, false, true), s(60));
        assert_eq!(call_timeout(&cfg, Some(90_000), false, true), s(90));
        assert_eq!(
            call_timeout(&cfg, Some(600_000), false, true),
            cfg.max_call_timeout
        );
        // 其他槽位不变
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
                compile_time: Duration::ZERO,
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

        // Cancel a pre-streaming call while suspended in sleep-ms.
        let cancelled = tokio::time::timeout(
            Duration::from_millis(40),
            plugin.call(&CallContext::host(), "observer", "on-event", b"{}".to_vec()),
        )
        .await;
        assert!(cancelled.is_err(), "outer timeout should cancel the call");

        // Driver aborts promptly, discards dirty instance, releases permit, and keeps traps == 0.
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

        // Next call immediately acquires the freed single permit on a fresh instance.
        plugin
            .call(&CallContext::host(), "observer", "fast", b"{}".to_vec())
            .await
            .expect("subsequent call should succeed immediately");
        assert_eq!(plugin.traps(), 0);
        assert_eq!(plugin.instantiations(), 2);
        assert_eq!(plugin.idle_instances(), 1);
    }
}
