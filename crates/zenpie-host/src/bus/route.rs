//! 独占槽位的路由：处理器、在途计数、排空与 single-flight 懒加载。

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::{Notify, OnceCell};

use super::{BusError, CallContext, PluginError};
use crate::Slot;

/// 装箱的 `Send` future。
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 槽位处理器：一个已实例化插件在总线上的入口。
///
/// 总线只认逻辑槽位与 JSON 载荷（03-plugin-abi.md 的「槽位与跨插件调用」一节），Wasm 与 `rust-dylib` 后端各自实现这个 trait，
/// 调用方感知不到目标是哪种后端。`ctx` 是已经进入本插件的上下文，插件再调总线时原样传回即可。
pub trait SlotHandler: Send + Sync {
    /// 处理一次调用。
    fn invoke<'a>(
        &'a self,
        ctx: &'a CallContext,
        method: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>>;

    /// 若底层为 Track A Wasm 插件，返回其句柄供数据面 `BodyHandle` 流式调用（如 `Slot::Protocol`）。
    fn wasm_plugin(&self) -> Option<Arc<crate::wasm::WasmPlugin>> {
        None
    }
}

/// 独占槽位数据面租约（12-protocol-translation.md 的「一个请求怎么被转换」一节）。
///
/// 持有该代路由的在途计数守卫（与 [`Retired::drain`] 共享）：调用方在整条流式响应（含 `BodyHandle`
/// 管道生命周期）期间持有本租约，确保热切换或停用会等待在途流排空后再释放旧代实例池。
pub struct ExclusiveLease {
    slot: Slot,
    plugin_id: String,
    generation: u64,
    handler: Arc<dyn SlotHandler>,
    _guard: InflightGuard,
}

impl fmt::Debug for ExclusiveLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExclusiveLease")
            .field("slot", &self.slot)
            .field("plugin_id", &self.plugin_id)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl ExclusiveLease {
    pub(crate) fn new(
        slot: Slot,
        plugin_id: String,
        generation: u64,
        handler: Arc<dyn SlotHandler>,
        guard: InflightGuard,
    ) -> Self {
        Self {
            slot,
            plugin_id,
            generation,
            handler,
            _guard: guard,
        }
    }

    /// 租约所属槽位。
    pub fn slot(&self) -> Slot {
        self.slot
    }

    /// 当前激活代插件 ID。
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// 当前激活代版本号。
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 调用独占槽位处理器（支持 Track A Wasm 与单元测试 Mock）。
    pub async fn invoke(
        &self,
        ctx: &CallContext,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, BusError> {
        self.handler.invoke(ctx, method, payload).await
    }

    /// 底层 Wasm 插件句柄（Track A 后端返回 `Some`）。
    pub fn wasm_plugin(&self) -> Option<Arc<crate::wasm::WasmPlugin>> {
        self.handler.wasm_plugin()
    }
}

/// 懒加载插件的实例化函数（Stage 3 的 `Dormant` → 首次命中实例化）。
pub type HandlerFactory =
    Box<dyn Fn() -> BoxFuture<'static, Result<Arc<dyn SlotHandler>, PluginError>> + Send + Sync>;

enum Target {
    Ready(Arc<dyn SlotHandler>),
    Lazy {
        cell: OnceCell<Arc<dyn SlotHandler>>,
        factory: HandlerFactory,
    },
}

pub(crate) struct Route {
    pub(crate) slot: Slot,
    pub(crate) plugin_id: String,
    pub(crate) generation: u64,
    target: Target,
    inflight: AtomicUsize,
    idle: Notify,
}

impl fmt::Debug for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Route")
            .field("slot", &self.slot)
            .field("plugin_id", &self.plugin_id)
            .field("generation", &self.generation)
            .field("instantiated", &self.is_instantiated())
            .field("inflight", &self.inflight.load(Ordering::SeqCst))
            .finish()
    }
}

impl Route {
    pub(crate) fn ready(
        slot: Slot,
        plugin_id: &str,
        generation: u64,
        handler: Arc<dyn SlotHandler>,
    ) -> Self {
        Self::with_target(slot, plugin_id, generation, Target::Ready(handler))
    }

    pub(crate) fn lazy(
        slot: Slot,
        plugin_id: &str,
        generation: u64,
        factory: HandlerFactory,
    ) -> Self {
        let target = Target::Lazy {
            cell: OnceCell::new(),
            factory,
        };
        Self::with_target(slot, plugin_id, generation, target)
    }

    fn with_target(slot: Slot, plugin_id: &str, generation: u64, target: Target) -> Self {
        Self {
            slot,
            plugin_id: plugin_id.to_string(),
            generation,
            target,
            inflight: AtomicUsize::new(0),
            idle: Notify::new(),
        }
    }

    /// 计入一次在途调用；返回的守卫析构时扣减。
    pub(crate) fn enter(self: &Arc<Self>) -> InflightGuard {
        self.inflight.fetch_add(1, Ordering::SeqCst);
        InflightGuard {
            route: Arc::clone(self),
        }
    }

    pub(crate) fn is_instantiated(&self) -> bool {
        match &self.target {
            Target::Ready(_) => true,
            Target::Lazy { cell, .. } => cell.initialized(),
        }
    }

    /// 取处理器。懒加载插件首次命中时实例化：并发请求只会触发一次（single-flight），
    /// 实例化失败不缓存，下一次请求会重试。
    pub(crate) async fn handler(&self) -> Result<Arc<dyn SlotHandler>, BusError> {
        match &self.target {
            Target::Ready(handler) => Ok(Arc::clone(handler)),
            Target::Lazy { cell, factory } => cell
                .get_or_try_init(factory)
                .await
                .map(Arc::clone)
                .map_err(|source| BusError::InstantiateFailed {
                    plugin: self.plugin_id.clone(),
                    source,
                }),
        }
    }
}

#[derive(Debug)]
pub(crate) struct InflightGuard {
    route: Arc<Route>,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if self.route.inflight.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.route.idle.notify_waiters();
        }
    }
}

/// 被换下的旧代路由（Stage 6 的排空退役）。
///
/// 新请求已经全部落到新代；旧代上的在途请求继续跑完。调用方先 [`Retired::drain`]，
/// 再 `drop` 本对象释放处理器——Wasm 后端借此回收整个实例池，`rust-dylib` 后端析构实例但
/// **不** `dlclose`（那是后端自己的责任，总线只保证「排空之后才释放」）。
#[derive(Debug)]
pub struct Retired {
    route: Arc<Route>,
}

impl Retired {
    pub(crate) fn new(route: Arc<Route>) -> Self {
        Self { route }
    }

    /// 旧代所在槽位。
    pub fn slot(&self) -> Slot {
        self.route.slot
    }

    /// 旧代插件 id。
    pub fn plugin_id(&self) -> &str {
        &self.route.plugin_id
    }

    /// 旧代代数。
    pub fn generation(&self) -> u64 {
        self.route.generation
    }

    /// 旧代上仍在执行的调用数。
    pub fn inflight(&self) -> usize {
        self.route.inflight.load(Ordering::SeqCst)
    }

    /// 等待旧代在途调用归零，最多等 `limit`。返回是否已经排空。
    pub async fn drain(&self, limit: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            // 先登记等待再检查计数，避免「检查完、开始等之前」恰好归零而错过通知。
            let mut notified = std::pin::pin!(self.route.idle.notified());
            notified.as_mut().enable();
            if self.inflight() == 0 {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.inflight() == 0;
            }
        }
    }
}
