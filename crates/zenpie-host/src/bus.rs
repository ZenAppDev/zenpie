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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRoute {
    pub plugin_id: String,
    pub generation: u64,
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
    pub fn new() -> Self {
        Self::with_max_hops(DEFAULT_MAX_HOPS)
    }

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

    pub fn grant(&self, plugin_id: &str, use_slots: &[Slot]) {
        let mut grants = self.grants.write().unwrap_or_else(PoisonError::into_inner);
        grants.insert(plugin_id.to_string(), use_slots.iter().copied().collect());
    }

    pub fn revoke(&self, plugin_id: &str) {
        let mut grants = self.grants.write().unwrap_or_else(PoisonError::into_inner);
        grants.remove(plugin_id);
    }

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

    pub fn deactivate(&self, slot: Slot) -> Result<Option<Retired>, BusError> {
        Ok(self.route_cell(slot)?.swap(None).map(Retired::new))
    }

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

    pub fn active(&self, slot: Slot) -> Option<ActiveRoute> {
        let cell = self.routes.get(exclusive_slot_index(slot)?)?;
        let route = cell.load_full()?;
        Some(ActiveRoute {
            plugin_id: route.plugin_id.clone(),
            generation: route.generation,
            instantiated: route.is_instantiated(),
        })
    }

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

    pub fn active_multi_generations(&self, slot: Slot) -> Vec<(String, u64)> {
        let multi = self
            .multi_routes
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        multi
            .get(&slot)
            .map(|by_plugin| {
                by_plugin
                    .iter()
                    .map(|(id, route)| (id.clone(), route.generation))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn entities(&self) -> &EntityRegistry {
        &self.entities
    }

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

    pub async fn invoke_raw(
        &self,
        ctx: &CallContext,
        slot: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, BusError> {
        let (parsed, target_id) = parse_raw_slot(slot)?;
        if let Some(id) = target_id {
            return self.invoke_multi(ctx, parsed, id, method, payload).await;
        }
        self.invoke(ctx, parsed, method, payload).await
    }

    pub async fn invoke_raw_value(
        &self,
        ctx: &CallContext,
        slot: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<serde_json::Value, BusError> {
        let (parsed, target_id) = parse_raw_slot(slot)?;
        if let Some(id) = target_id {
            return self
                .invoke_multi_value(ctx, parsed, id, method, payload)
                .await;
        }
        self.invoke_value(ctx, parsed, method, payload).await
    }

    pub async fn invoke_multi_value(
        &self,
        ctx: &CallContext,
        slot: Slot,
        plugin_id: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<serde_json::Value, BusError> {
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
        self.dispatch_route_value(ctx, route, method, payload).await
    }

    pub async fn invoke_value(
        &self,
        ctx: &CallContext,
        slot: Slot,
        method: &str,
        payload: &[u8],
    ) -> Result<serde_json::Value, BusError> {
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
        };
        self.dispatch_route_value(ctx, route, method, payload).await
    }

    async fn dispatch_route_value(
        &self,
        ctx: &CallContext,
        route: Arc<Route>,
        method: &str,
        payload: &[u8],
    ) -> Result<serde_json::Value, BusError> {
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
            handler.invoke_value(&child, method, payload).await
        };
        match child.deadline() {
            None => call.await,
            Some(deadline) if deadline <= Instant::now() => Err(BusError::Timeout),
            Some(deadline) => tokio::time::timeout_at(deadline, call)
                .await
                .unwrap_or(Err(BusError::Timeout)),
        }
    }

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

fn parse_raw_slot(slot: &str) -> Result<(Slot, Option<&str>), BusError> {
    if let Some((slot_name, plugin_id)) = slot.split_once(':') {
        let parsed =
            Slot::parse(slot_name).ok_or_else(|| BusError::UnknownSlot(slot.to_string()))?;
        let target_id = plugin_id.trim();
        if target_id.is_empty() || parsed.cardinality() != Cardinality::Multi {
            return Err(BusError::UnknownSlot(slot.to_string()));
        }
        return Ok((parsed, Some(target_id)));
    }
    let parsed = Slot::parse(slot).ok_or_else(|| BusError::UnknownSlot(slot.to_string()))?;
    Ok((parsed, None))
}
