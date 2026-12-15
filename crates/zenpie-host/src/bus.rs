//! 能力槽位总线（03-plugin-abi.md 的「槽位与跨插件调用」一节；`ArcSwap` 原子切流是本文件的实现取舍）。
//!
//! 插件之间不直接链接，一切跨插件协作都经 `bus-invoke(slot, method, payload)`：
//!
//! 1. **白名单授权**：调用方必须在 `[capabilities].use_slots` 中声明目标槽位，否则 `capability-denied`；
//!    授权检查先于一切，未授权的调用方连目标槽位是否启用都探测不到。
//! 2. **后端透明**：总线只认 [`SlotHandler`]，不关心目标是 Wasm 还是 `rust-dylib`。
//! 3. **防环、跳数上限与超时透传**：调用链出现重复插件或超过最大跳数立即 `invalid-input`；
//!    截止时间逐跳原样透传，下游只能缩短不能延长。
//!
//! 独占槽位的切换用 `ArcSwap` 原子替换路由指针：新请求立刻落到新代，旧代以 [`Retired`] 交还
//! 调用方排空。懒加载插件首次命中时 single-flight 实例化。
//!
//! **多例寻址**：除独占槽位外，总线支持以 `<slot>:<plugin_id>` 形态（如 `provider:provider-std`）
//! 寻址已激活的多例槽位插件，同样严格受调用方 `[capabilities].use_slots` 槽位级白名单、防环、
//! 跳数上限与截止时间透传约束；未带 `:<plugin_id>` 的裸多例槽位名仍返回 [`BusError::MultiSlotNotRoutable`]。

mod context;
mod entity;
mod error;
mod route;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use arc_swap::ArcSwapOption;
use tokio::time::Instant;

pub use context::{CallContext, DEFAULT_MAX_HOPS};
pub use entity::{EntityError, EntityRegistry};
pub use error::{BusError, ErrorCode, PluginError};
pub use route::{BoxFuture, ExclusiveLease, HandlerFactory, Retired, SlotHandler};

use crate::{Cardinality, Slot};
use route::Route;

/// 某个独占槽位当前生效的路由快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRoute {
    /// 插件 id。
    pub plugin_id: String,
    /// 代数，每次激活（含同一插件热重载）单调递增。
    pub generation: u64,
    /// 是否已经实例化（懒加载插件首次命中前为 `false`）。
    pub instantiated: bool,
}

const EXCLUSIVE_SLOTS: [Slot; 4] = [Slot::Router, Slot::Mcp, Slot::Skills, Slot::Protocol];

const fn exclusive_slot_index(slot: Slot) -> Option<usize> {
    match slot {
        Slot::Router => Some(0),
        Slot::Mcp => Some(1),
        Slot::Skills => Some(2),
        Slot::Protocol => Some(3),
        Slot::Provider | Slot::Agent | Slot::Middleware | Slot::Observer | Slot::Tools => None,
    }
}

/// 能力槽位总线。
pub struct SlotBus {
    routes: [ArcSwapOption<Route>; EXCLUSIVE_SLOTS.len()],
    multi_routes: RwLock<BTreeMap<Slot, BTreeMap<String, Arc<Route>>>>,
    grants: RwLock<BTreeMap<String, BTreeSet<Slot>>>,
    entities: EntityRegistry,
    max_hops: usize,
    next_generation: AtomicU64,
}

impl fmt::Debug for SlotBus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let active: BTreeMap<Slot, Option<ActiveRoute>> = EXCLUSIVE_SLOTS
            .into_iter()
            .map(|slot| (slot, self.active(slot)))
            .collect();
        f.debug_struct("SlotBus")
            .field("active", &active)
            .field("max_hops", &self.max_hops)
            .finish_non_exhaustive()
    }
}

impl Default for SlotBus {
    fn default() -> Self {
        Self::new()
    }
}

impl SlotBus {
    /// 默认最大跳数的总线。
    pub fn new() -> Self {
        Self::with_max_hops(DEFAULT_MAX_HOPS)
    }

    /// 指定最大跳数的总线。
    pub fn with_max_hops(max_hops: usize) -> Self {
        Self {
            routes: std::array::from_fn(|_| ArcSwapOption::empty()),
            multi_routes: RwLock::new(BTreeMap::new()),
            grants: RwLock::new(BTreeMap::new()),
            entities: EntityRegistry::default(),
            max_hops,
            next_generation: AtomicU64::new(0),
        }
    }

    /// 登记插件可调用的槽位（来自已确认清单的 `[capabilities].use_slots`），覆盖旧值。
    pub fn grant(&self, plugin_id: &str, use_slots: &[Slot]) {
        let mut grants = self.grants.write().unwrap_or_else(PoisonError::into_inner);
        grants.insert(plugin_id.to_string(), use_slots.iter().copied().collect());
    }

    /// 收回插件的全部总线授权。
    pub fn revoke(&self, plugin_id: &str) {
        let mut grants = self.grants.write().unwrap_or_else(PoisonError::into_inner);
        grants.remove(plugin_id);
    }

    /// 把独占槽位原子切到一个已实例化的处理器，返回被换下的旧代（如有）。
    pub fn activate(
        &self,
        slot: Slot,
        plugin_id: &str,
        handler: Arc<dyn SlotHandler>,
    ) -> Result<Option<Retired>, BusError> {
        self.install(slot, |generation| {
            Route::ready(slot, plugin_id, generation, handler)
        })
    }

    /// 把独占槽位原子切到一个懒加载插件：首次命中时才调用 `factory` 实例化。
    pub fn activate_lazy(
        &self,
        slot: Slot,
        plugin_id: &str,
        factory: HandlerFactory,
    ) -> Result<Option<Retired>, BusError> {
        self.install(slot, |generation| {
            Route::lazy(slot, plugin_id, generation, factory)
        })
    }

    /// 停用独占槽位，返回被换下的旧代（如有）。
    pub fn deactivate(&self, slot: Slot) -> Result<Option<Retired>, BusError> {
        Ok(self.route_cell(slot)?.swap(None).map(Retired::new))
    }

    /// 把多例槽位下的指定插件登记到总线（支持 `<slot>:<plugin_id>` 寻址），返回被换下的旧代（如有）。
    pub fn activate_multi(
        &self,
        slot: Slot,
        plugin_id: &str,
        handler: Arc<dyn SlotHandler>,
    ) -> Result<Option<Retired>, BusError> {
        self.install_multi(slot, plugin_id, |generation| {
            Route::ready(slot, plugin_id, generation, handler)
        })
    }

    /// 把多例槽位下的懒加载插件登记到总线：首次经 `<slot>:<plugin_id>` 命中时才调用 `factory` 实例化。
    pub fn activate_multi_lazy(
        &self,
        slot: Slot,
        plugin_id: &str,
        factory: HandlerFactory,
    ) -> Result<Option<Retired>, BusError> {
        self.install_multi(slot, plugin_id, |generation| {
            Route::lazy(slot, plugin_id, generation, factory)
        })
    }

    /// 停用多例槽位下的指定插件路由，返回被换下的旧代（如有）。
    pub fn deactivate_multi(
        &self,
        slot: Slot,
        plugin_id: &str,
    ) -> Result<Option<Retired>, BusError> {
        if slot.cardinality() != Cardinality::Multi {
            return Err(BusError::Plugin(PluginError::invalid_input(format!(
                "槽位 `{}` 不是多例槽位",
                slot.as_str()
            ))));
        }
        let mut multi = self
            .multi_routes
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let removed = if let Some(by_plugin) = multi.get_mut(&slot) {
            let old = by_plugin.remove(plugin_id);
            if by_plugin.is_empty() {
                multi.remove(&slot);
            }
            old
        } else {
            None
        };
        Ok(removed.map(Retired::new))
    }

    /// 某个独占槽位当前生效的路由。
    pub fn active(&self, slot: Slot) -> Option<ActiveRoute> {
        let cell = self.routes.get(exclusive_slot_index(slot)?)?;
        let route = cell.load_full()?;
        Some(ActiveRoute {
            plugin_id: route.plugin_id.clone(),
            generation: route.generation,
            instantiated: route.is_instantiated(),
        })
    }

    /// 某个多例槽位当前已登记到总线的全部 `plugin_id` 列表（按字典序）。
    pub fn active_multi(&self, slot: Slot) -> Vec<String> {
        let multi = self
            .multi_routes
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        multi
            .get(&slot)
            .map(|by_plugin| by_plugin.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// 多例槽位的实体 id 归属表。
    pub fn entities(&self) -> &EntityRegistry {
        &self.entities
    }

    /// 原子获取独占槽位当前生效代的数据面租约（12-protocol-translation.md 的「一个请求怎么被转换」一节）。
    ///
    /// 与 [`SlotBus::invoke`] 共用 `ArcSwap` 原子读取、`OnceCell` single-flight 懒实例化与
    /// `InflightGuard` 在途计数；调用方持有返回的 [`ExclusiveLease`] 直到流式传输结束，
    /// 热切换/停用期间 [`Retired::drain`] 会自动等待在途流排空。
    pub async fn acquire_exclusive(&self, slot: Slot) -> Result<ExclusiveLease, BusError> {
        let cell = self.route_cell(slot)?;
        let (route, guard) = loop {
            let Some(route) = cell.load_full() else {
                return Err(BusError::NoActivePlugin(slot));
            };
            let guard = route.enter();
            let current = cell.load();
            if Option::as_ref(&*current).is_some_and(|cur| Arc::ptr_eq(cur, &route)) {
                break (route, guard);
            }
        };
        let handler = route.handler().await?;
        Ok(ExclusiveLease::new(
            slot,
            route.plugin_id.clone(),
            route.generation,
            handler,
            guard,
        ))
    }

    /// `bus-invoke` 的宿主侧入口：槽位以字符串传入（来自插件）。
    ///
    /// 支持独占槽位名（如 `"mcp"`）以及多例槽位定向寻址 `<slot>:<plugin_id>`（如 `"provider:provider-std"`）。
    pub async fn invoke_raw(
        &self,
        ctx: &CallContext,
        slot: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, BusError> {
        if let Some((slot_name, plugin_id)) = slot.split_once(':') {
            let parsed =
                Slot::parse(slot_name).ok_or_else(|| BusError::UnknownSlot(slot.to_string()))?;
            let target_id = plugin_id.trim();
            if target_id.is_empty() || parsed.cardinality() != Cardinality::Multi {
                return Err(BusError::UnknownSlot(slot.to_string()));
            }
            return self
                .invoke_multi(ctx, parsed, target_id, method, payload)
                .await;
        }
        let slot = Slot::parse(slot).ok_or_else(|| BusError::UnknownSlot(slot.to_string()))?;
        self.invoke(ctx, slot, method, payload).await
    }

    /// 调用多例槽位下指定 `plugin_id` 的插件（同样受 `[capabilities].use_slots` 授权、防环、跳数与超时约束）。
    pub async fn invoke_multi(
        &self,
        ctx: &CallContext,
        slot: Slot,
        plugin_id: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, BusError> {
        self.check_grant(ctx, slot)?;
        if slot.cardinality() != Cardinality::Multi {
            return Err(BusError::UnknownSlot(format!(
                "{}:{plugin_id}",
                slot.as_str()
            )));
        }
        let (route, _guard) = {
            let multi = self
                .multi_routes
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            let Some(route) = multi
                .get(&slot)
                .and_then(|by_plugin| by_plugin.get(plugin_id))
                .cloned()
            else {
                return Err(BusError::PluginNotActive {
                    slot,
                    plugin_id: plugin_id.to_string(),
                });
            };
            let guard = route.enter();
            (route, guard)
        };
        self.dispatch_route(ctx, route, method, payload).await
    }

    /// 调用独占槽位当前生效的插件。
    pub async fn invoke(
        &self,
        ctx: &CallContext,
        slot: Slot,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, BusError> {
        self.check_grant(ctx, slot)?;
        let cell = self.route_cell(slot)?;

        let (route, _guard) = loop {
            let Some(route) = cell.load_full() else {
                return Err(BusError::NoActivePlugin(slot));
            };
            let guard = route.enter();
            let current = cell.load();
            if Option::as_ref(&*current).is_some_and(|cur| Arc::ptr_eq(cur, &route)) {
                break (route, guard);
            }
            // 切流恰好发生在「取路由」与「计入在途」之间：放弃旧代重新取，
            // 保证旧代一旦被判定排空，就不会再有新请求落上去。
        };

        self.dispatch_route(ctx, route, method, payload).await
    }

    async fn dispatch_route(
        &self,
        ctx: &CallContext,
        route: Arc<Route>,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, BusError> {
        if ctx.chain().iter().any(|id| *id == route.plugin_id) {
            let mut path = ctx.chain().to_vec();
            path.push(route.plugin_id.clone());
            return Err(BusError::CycleDetected { path });
        }
        if ctx.hops() >= self.max_hops {
            return Err(BusError::MaxHopsExceeded { max: self.max_hops });
        }

        let child = ctx.enter(&route.plugin_id);
        let call = async {
            let handler = route.handler().await?;
            handler.invoke(&child, method, payload).await
        };
        match child.deadline() {
            None => call.await,
            Some(deadline) if deadline <= Instant::now() => Err(BusError::Timeout),
            Some(deadline) => tokio::time::timeout_at(deadline, call)
                .await
                .unwrap_or(Err(BusError::Timeout)),
        }
    }

    fn install_multi(
        &self,
        slot: Slot,
        plugin_id: &str,
        build: impl FnOnce(u64) -> Route,
    ) -> Result<Option<Retired>, BusError> {
        if slot.cardinality() != Cardinality::Multi {
            return Err(BusError::Plugin(PluginError::invalid_input(format!(
                "槽位 `{}` 不是多例槽位",
                slot.as_str()
            ))));
        }
        let generation = self.next_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let mut multi = self
            .multi_routes
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        Ok(multi
            .entry(slot)
            .or_default()
            .insert(plugin_id.to_string(), Arc::new(build(generation)))
            .map(Retired::new))
    }

    fn install(
        &self,
        slot: Slot,
        build: impl FnOnce(u64) -> Route,
    ) -> Result<Option<Retired>, BusError> {
        let cell = self.route_cell(slot)?;
        let generation = self.next_generation.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(cell
            .swap(Some(Arc::new(build(generation))))
            .map(Retired::new))
    }

    fn route_cell(&self, slot: Slot) -> Result<&ArcSwapOption<Route>, BusError> {
        exclusive_slot_index(slot)
            .and_then(|idx| self.routes.get(idx))
            .ok_or(BusError::MultiSlotNotRoutable(slot))
    }

    fn check_grant(&self, ctx: &CallContext, slot: Slot) -> Result<(), BusError> {
        let Some(caller) = ctx.caller() else {
            return Ok(());
        };
        let grants = self.grants.read().unwrap_or_else(PoisonError::into_inner);
        if grants
            .get(caller)
            .is_some_and(|slots| slots.contains(&slot))
        {
            Ok(())
        } else {
            Err(BusError::CapabilityDenied {
                caller: caller.to_string(),
                slot,
            })
        }
    }
}
