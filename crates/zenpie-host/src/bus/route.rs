use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::{Notify, OnceCell};

use super::{BusError, CallContext, PluginError};
use crate::Slot;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait SlotHandler: Send + Sync {
    fn invoke<'a>(
        &'a self,
        ctx: &'a CallContext,
        method: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>>;

    fn invoke_value<'a>(
        &'a self,
        ctx: &'a CallContext,
        method: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<serde_json::Value, BusError>> {
        Box::pin(async move {
            let bytes = self.invoke(ctx, method, payload).await?;
            zenpie_x::json::from_slice(&bytes)
                .map_err(|_| BusError::Plugin(PluginError::internal("总线返回的不是合法 JSON")))
        })
    }

    fn wasm_plugin(&self) -> Option<Arc<crate::wasm::WasmPlugin>> {
        None
    }
}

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

    pub fn slot(&self) -> Slot {
        self.slot
    }

    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub async fn invoke(
        &self,
        ctx: &CallContext,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, BusError> {
        self.handler.invoke(ctx, method, payload).await
    }

    pub fn wasm_plugin(&self) -> Option<Arc<crate::wasm::WasmPlugin>> {
        self.handler.wasm_plugin()
    }
}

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

#[derive(Debug)]
pub struct Retired {
    route: Arc<Route>,
}

impl Retired {
    pub(crate) fn new(route: Arc<Route>) -> Self {
        Self { route }
    }

    pub fn slot(&self) -> Slot {
        self.route.slot
    }

    pub fn plugin_id(&self) -> &str {
        &self.route.plugin_id
    }

    pub fn generation(&self) -> u64 {
        self.route.generation
    }

    pub fn inflight(&self) -> usize {
        self.route.inflight.load(Ordering::SeqCst)
    }

    pub async fn drain(&self, limit: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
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
