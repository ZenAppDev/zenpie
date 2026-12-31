mod metadata_cache;

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use zenpie_x::json::Value;

use crate::bus::{BusError, CallContext, ErrorCode, PluginError, Retired, SlotBus};
use crate::probe::CrashGuard;
use crate::wasm::{
    HostServices, LoadError, PluginStorage, SettingsProvider, VOLATILE_KEY_PREFIX, WasmModule,
    WasmPlugin, WasmRuntime, WeakModule, unwrap_result,
};
use crate::{Activation, Candidate, Cardinality, Manifest, PluginKind, Slot, digest_dir};
use metadata_cache::{
    MetadataCache, MetadataCacheEntry, RecordingSettings, default_settings_deps,
    normalize_args_hash,
};

pub const DEFAULT_DRAIN_LIMIT: Duration = Duration::from_secs(30);

fn lock_m<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
fn read_rw<T>(rw: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    rw.read().unwrap_or_else(PoisonError::into_inner)
}
fn write_rw<T>(rw: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    rw.write().unwrap_or_else(PoisonError::into_inner)
}

struct GenerationStorage {
    inner: Arc<dyn PluginStorage>,
    active: Arc<RwLock<bool>>,
}

impl GenerationStorage {
    fn volatile_blocked(&self, key: &str) -> bool {
        key.starts_with(VOLATILE_KEY_PREFIX) && !*read_rw(&self.active)
    }
}

impl PluginStorage for GenerationStorage {
    fn read(&self, plugin_id: &str, key: &str) -> Result<Option<Vec<u8>>, PluginError> {
        if self.volatile_blocked(key) {
            return Ok(None);
        }
        self.inner.read(plugin_id, key)
    }

    fn write(&self, plugin_id: &str, key: &str, data: &[u8]) -> Result<(), PluginError> {
        if self.volatile_blocked(key) {
            return Ok(());
        }
        self.inner.write(plugin_id, key, data)
    }

    fn delete(&self, plugin_id: &str, key: &str) -> Result<(), PluginError> {
        if self.volatile_blocked(key) {
            return Ok(());
        }
        self.inner.delete(plugin_id, key)
    }

    fn clear_volatile(&self, plugin_id: &str) {
        self.inner.clear_volatile(plugin_id);
    }
}

struct LazyPluginSlot {
    init_lock: tokio::sync::Mutex<()>,
    plugin: RwLock<Option<Arc<WasmPlugin>>>,
}

type WasmSlotParts = (
    Arc<LazyPluginSlot>,
    Manifest,
    String,
    PathBuf,
    Arc<RwLock<bool>>,
);

impl LazyPluginSlot {
    fn new(plugin: Option<Arc<WasmPlugin>>) -> Self {
        Self {
            init_lock: tokio::sync::Mutex::new(()),
            plugin: RwLock::new(plugin),
        }
    }

    fn get(&self) -> Option<Arc<WasmPlugin>> {
        read_rw(&self.plugin).clone()
    }

    fn initialized(&self) -> bool {
        read_rw(&self.plugin).is_some()
    }

    async fn get_or_try_init(
        &self,
        build: impl FnOnce() -> Result<Arc<WasmPlugin>, LoadError>,
    ) -> Result<Arc<WasmPlugin>, LoadError> {
        if let Some(p) = self.get() {
            return Ok(p);
        }
        let _guard = self.init_lock.lock().await;
        if let Some(p) = self.get() {
            return Ok(p);
        }
        let plugin = build()?;
        *write_rw(&self.plugin) = Some(Arc::clone(&plugin));
        plugin.notify_activity();
        Ok(plugin)
    }
}

struct Loaded {
    dir: PathBuf,
    manifest: Manifest,
    sha256: String,
    generation: u64,
    cell: Arc<LazyPluginSlot>,
    volatile_active: Arc<RwLock<bool>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedInfo {
    pub id: String,
    pub generation: u64,
    pub sha256: String,
    pub instantiated: bool,
}

#[derive(Debug)]
pub struct ReloadReport {
    pub new_generation: u64,
}

struct Shared {
    runtime: WasmRuntime,
    bus: Arc<SlotBus>,
    services: HostServices,
    guard: Option<Arc<CrashGuard>>,
    modules: Mutex<HashMap<(String, u32), WeakModule>>,
    metadata_cache: MetadataCache,
    metadata_flights: zenpie_x::SingleFlight<Value>,
    ephemeral_probe_gate: tokio::sync::Semaphore,
    allocator_collect_hook: Option<fn()>,
}

pub struct Loader {
    shared: Arc<Shared>,
    plugins: Mutex<HashMap<String, Loaded>>,
    next_generation: Mutex<u64>,
    drain_limit: Duration,
}

impl fmt::Debug for Loader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Loader")
            .field("loaded", &self.loaded())
            .field("drain_limit", &self.drain_limit)
            .finish_non_exhaustive()
    }
}

async fn call_and_unwrap(
    plugin: &Arc<WasmPlugin>,
    ctx: &CallContext,
    interface: &str,
    function: &str,
    args: Vec<u8>,
) -> Result<Value, String> {
    let out = plugin
        .call(ctx, interface, function, args)
        .await
        .map_err(|e| e.to_string())?;
    unwrap_result(out.value.unwrap_or(Value::Null)).map_err(|e| e.to_string())
}

impl Shared {
    fn build_services(
        &self,
        volatile_active: Arc<RwLock<bool>>,
        settings_override: Option<Arc<dyn SettingsProvider>>,
        assets_dir: PathBuf,
    ) -> HostServices {
        let mut services = self.services.clone();
        services.bus = Some(Arc::clone(&self.bus));
        services.assets_dir = Some(assets_dir);
        if let Some(s) = settings_override {
            services.settings = Some(s);
        }
        if let Some(inner) = services.storage.take() {
            services.storage = Some(Arc::new(GenerationStorage {
                inner,
                active: volatile_active,
            }));
        }
        services
    }

    fn get_or_compile_module(
        &self,
        dir: &Path,
        manifest: &Manifest,
    ) -> Result<WasmModule, LoadError> {
        let path = dir.join("plugin.wasm");
        let bytes = std::fs::read(&path).map_err(|e| LoadError::Io {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        let mut hasher = zenpie_x::crypto::Sha256Hasher::new();
        hasher.update(&bytes);
        let key = (
            hasher.finalize_hex(),
            self.runtime.memory_limit_mb(manifest),
        );
        let cached = {
            let mut map = lock_m(&self.modules);
            map.retain(|_, w| w.is_alive());
            map.get(&key).and_then(WeakModule::upgrade)
        };
        if let Some(module) = cached {
            self.runtime.validate_reused(&module, &bytes, manifest)?;
            return Ok(module);
        }
        let compiled = self.runtime.compile(&bytes, manifest)?;
        let mut map = lock_m(&self.modules);
        if let Some(existing) = map.get(&key).and_then(WeakModule::upgrade) {
            self.runtime.validate_reused(&existing, &bytes, manifest)?;
            return Ok(existing);
        }
        map.insert(key, compiled.downgrade());
        Ok(compiled)
    }

    fn build(
        &self,
        dir: &Path,
        manifest: &Manifest,
        volatile_active: Arc<RwLock<bool>>,
    ) -> Result<Arc<WasmPlugin>, LoadError> {
        let module = self.get_or_compile_module(dir, manifest)?;
        let plugin = self.runtime.plugin(
            module,
            manifest,
            self.build_services(volatile_active, None, dir.join("assets")),
        );
        plugin
            .warm_up()
            .map_err(|e| LoadError::Instantiate(e.to_string()))?;
        Ok(plugin)
    }

    fn build_ephemeral(
        &self,
        dir: &Path,
        manifest: &Manifest,
        volatile_active: Arc<RwLock<bool>>,
        settings_override: Option<Arc<dyn SettingsProvider>>,
    ) -> Result<Arc<WasmPlugin>, LoadError> {
        let module = self.get_or_compile_module(dir, manifest)?;
        Ok(self.runtime.plugin(
            module,
            manifest,
            self.build_services(volatile_active, settings_override, dir.join("assets")),
        ))
    }

    fn prune_dead_modules(&self) {
        lock_m(&self.modules).retain(|_, w| w.is_alive());
    }

    fn invalidate_volatile(&self, plugin_id: &str, flag: &RwLock<bool>) {
        *write_rw(flag) = false;
        if let Some(st) = &self.services.storage {
            st.clear_volatile(plugin_id);
        }
    }
}

impl Loader {
    pub fn new(runtime: WasmRuntime, bus: Arc<SlotBus>, services: HostServices) -> Self {
        Self {
            shared: Arc::new(Shared {
                runtime,
                bus,
                services,
                guard: None,
                modules: Mutex::new(HashMap::new()),
                metadata_cache: MetadataCache::in_memory(),
                metadata_flights: zenpie_x::SingleFlight::default(),
                ephemeral_probe_gate: tokio::sync::Semaphore::new(1),
                allocator_collect_hook: None,
            }),
            plugins: Mutex::new(HashMap::new()),
            next_generation: Mutex::new(0),
            drain_limit: DEFAULT_DRAIN_LIMIT,
        }
    }

    #[must_use]
    pub fn with_crash_guard(mut self, guard: Arc<CrashGuard>) -> Self {
        if let Some(s) = Arc::get_mut(&mut self.shared) {
            s.guard = Some(guard);
        }
        self
    }

    #[must_use]
    pub fn with_metadata_cache(mut self, path: PathBuf) -> Self {
        if let Some(s) = Arc::get_mut(&mut self.shared) {
            s.metadata_cache = MetadataCache::open(path);
        }
        self
    }

    #[must_use]
    pub fn with_allocator_collect_hook(mut self, hook: fn()) -> Self {
        if let Some(s) = Arc::get_mut(&mut self.shared) {
            s.allocator_collect_hook = Some(hook);
        }
        self
    }

    pub fn runtime(&self) -> &WasmRuntime {
        &self.shared.runtime
    }
    pub fn bus(&self) -> &Arc<SlotBus> {
        &self.shared.bus
    }

    pub fn loaded(&self) -> Vec<LoadedInfo> {
        let mut out: Vec<LoadedInfo> = lock_m(&self.plugins)
            .iter()
            .map(|(id, l)| LoadedInfo {
                id: id.clone(),
                generation: l.generation,
                sha256: l.sha256.clone(),
                instantiated: l.cell.initialized(),
            })
            .collect();
        zenpie_x::sort::sort_by(&mut out, |a, b| a.id.cmp(&b.id));
        out
    }

    pub fn loaded_for_slot(&self, slot: Slot) -> Vec<String> {
        let mut out: Vec<String> = lock_m(&self.plugins)
            .iter()
            .filter(|(_, l)| l.manifest.modules.iter().any(|m| m.slot == slot))
            .map(|(id, _)| id.clone())
            .collect();
        zenpie_x::sort::sort_by(&mut out, |a, b| a.cmp(b));
        out
    }

    pub fn capabilities(&self, plugin_id: &str) -> Option<crate::Capabilities> {
        lock_m(&self.plugins)
            .get(plugin_id)
            .map(|l| l.manifest.capabilities.clone())
    }

    pub fn has_slot(&self, plugin_id: &str, slot: Slot) -> bool {
        lock_m(&self.plugins)
            .get(plugin_id)
            .is_some_and(|l| l.manifest.modules.iter().any(|m| m.slot == slot))
    }

    pub fn cached_modules(&self) -> usize {
        lock_m(&self.shared.modules)
            .values()
            .filter(|w| w.upgrade().is_some())
            .count()
    }

    fn generation(&self) -> u64 {
        let mut g = lock_m(&self.next_generation);
        *g += 1;
        *g
    }

    fn preflight(&self, dir: &Path, candidate: &Candidate) -> Result<(), LoadError> {
        let manifest = &candidate.manifest;
        if matches!(manifest.kind, PluginKind::RustDylib) {
            return Err(LoadError::UnsupportedKind("rust-dylib".into()));
        }
        if let Some(guard) = &self.shared.guard {
            let safe = guard.safe_mode().map_err(|e| LoadError::Io {
                path: guard.dir().display().to_string(),
                reason: e.to_string(),
            })?;
            if safe.is_some() {
                return Err(LoadError::SafeMode);
            }
            if guard.is_quarantined(&manifest.id, &candidate.sha256) {
                let _ = guard.release(&manifest.id);
            }
        }
        let actual = digest_dir(dir, manifest).map_err(|e| LoadError::Io {
            path: dir.display().to_string(),
            reason: e.to_string(),
        })?;
        if actual != candidate.sha256 {
            return Err(LoadError::DigestMismatch {
                expected: candidate.sha256.clone(),
                actual,
            });
        }
        Ok(())
    }

    fn slot_is_routable(slot: Slot) -> bool {
        slot.cardinality() == Cardinality::Exclusive
            || zenpie_abi::core::slot_interface(slot.as_str()).is_some()
    }

    fn commit_loaded(
        &self,
        dir: &Path,
        manifest: Manifest,
        sha256: String,
        generation: u64,
        cell: Arc<LazyPluginSlot>,
        volatile_active: Arc<RwLock<bool>>,
    ) -> (bool, Option<Loaded>) {
        self.shared
            .bus
            .grant(&manifest.id, &manifest.capabilities.use_slots);
        self.shared.metadata_cache.retain_sha(&manifest.id, &sha256);
        let instantiated = cell.initialized();
        let previous = lock_m(&self.plugins).insert(
            manifest.id.clone(),
            Loaded {
                dir: dir.to_path_buf(),
                manifest,
                sha256,
                generation,
                cell,
                volatile_active,
            },
        );
        if instantiated {
            self.shared.runtime.notify_activity();
        }
        (instantiated, previous)
    }

    pub async fn activate(
        &self,
        dir: &Path,
        candidate: &Candidate,
    ) -> Result<LoadedInfo, LoadError> {
        self.preflight(dir, candidate)?;
        let manifest = candidate.manifest.clone();
        let volatile_active = Arc::new(RwLock::new(true));
        let plugin =
            if manifest.kind == PluginKind::Wasm && manifest.activation == Activation::Eager {
                Some(
                    self.shared
                        .build(dir, &manifest, Arc::clone(&volatile_active))?,
                )
            } else {
                None
            };
        let cell = Arc::new(LazyPluginSlot::new(plugin));
        let generation = self.generation();
        let retired = self.install_routes(dir, &manifest, &cell, &volatile_active)?;
        let id = manifest.id.clone();
        let (instantiated, previous) = self.commit_loaded(
            dir,
            manifest,
            candidate.sha256.clone(),
            generation,
            cell,
            volatile_active,
        );
        if let Some(prev) = &previous {
            self.shared.invalidate_volatile(&id, &prev.volatile_active);
        }
        self.retire(retired, previous).await;
        Ok(LoadedInfo {
            id,
            generation,
            sha256: candidate.sha256.clone(),
            instantiated,
        })
    }

    fn install_routes(
        &self,
        dir: &Path,
        manifest: &Manifest,
        cell: &Arc<LazyPluginSlot>,
        volatile_active: &Arc<RwLock<bool>>,
    ) -> Result<Vec<Retired>, LoadError> {
        let mut retired = Vec::new();
        if manifest.kind != PluginKind::Wasm {
            return Ok(retired);
        }
        for module in &manifest.modules {
            let slot = module.slot;
            if !Self::slot_is_routable(slot) {
                continue;
            }
            let old = match cell.get() {
                Some(plugin) => {
                    let handler =
                        plugin
                            .handler(slot)
                            .ok_or_else(|| LoadError::AbiWorldMissing {
                                slot: slot.as_str().to_string(),
                            })?;
                    if slot.cardinality() == Cardinality::Exclusive {
                        self.shared.bus.activate(slot, &manifest.id, handler)
                    } else {
                        self.shared.bus.activate_multi(slot, &manifest.id, handler)
                    }
                }
                None => self.install_lazy_route(dir, manifest, cell, volatile_active, slot),
            };
            retired.extend(old.map_err(|e: BusError| LoadError::Instantiate(e.to_string()))?);
        }
        Ok(retired)
    }

    fn install_lazy_route(
        &self,
        dir: &Path,
        manifest: &Manifest,
        cell: &Arc<LazyPluginSlot>,
        volatile_active: &Arc<RwLock<bool>>,
        slot: Slot,
    ) -> Result<Option<Retired>, BusError> {
        let (shared, cell, dir, manifest_c, active) = (
            Arc::clone(&self.shared),
            Arc::clone(cell),
            dir.to_path_buf(),
            manifest.clone(),
            Arc::clone(volatile_active),
        );
        let factory: crate::bus::HandlerFactory = Box::new(move || {
            let (shared, cell, dir, manifest_c, active) = (
                Arc::clone(&shared),
                Arc::clone(&cell),
                dir.clone(),
                manifest_c.clone(),
                Arc::clone(&active),
            );
            Box::pin(async move {
                let plugin = cell
                    .get_or_try_init(|| shared.build(&dir, &manifest_c, active))
                    .await
                    .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
                plugin.handler(slot).ok_or_else(|| {
                    PluginError::new(
                        ErrorCode::Unsupported,
                        format!("插件不支持槽位 {}", slot.as_str()),
                    )
                })
            })
        });
        if slot.cardinality() == Cardinality::Exclusive {
            self.shared.bus.activate_lazy(slot, &manifest.id, factory)
        } else {
            self.shared
                .bus
                .activate_multi_lazy(slot, &manifest.id, factory)
        }
    }

    fn reset_lazy_routes_for_cold_eviction(&self, loaded: &Loaded) {
        if loaded.manifest.kind != PluginKind::Wasm {
            return;
        }
        for module in &loaded.manifest.modules {
            let slot = module.slot;
            if !Self::slot_is_routable(slot) {
                continue;
            }
            if slot.cardinality() == Cardinality::Exclusive
                && !self
                    .shared
                    .bus
                    .active(slot)
                    .is_some_and(|r| r.plugin_id == loaded.manifest.id)
            {
                continue;
            }
            let _ = self.install_lazy_route(
                &loaded.dir,
                &loaded.manifest,
                &loaded.cell,
                &loaded.volatile_active,
                slot,
            );
        }
    }

    async fn retire(&self, retired: Vec<Retired>, previous: Option<Loaded>) -> bool {
        let mut drained = true;
        for r in &retired {
            drained &= r.drain(self.drain_limit).await;
        }
        drop((retired, previous));
        drained
    }

    pub async fn reload(
        &self,
        dir: &Path,
        candidate: &Candidate,
    ) -> Result<ReloadReport, LoadError> {
        self.preflight(dir, candidate)?;
        let manifest = candidate.manifest.clone();
        let old_active = {
            let plugins = lock_m(&self.plugins);
            let old = plugins.get(&manifest.id).ok_or_else(|| {
                LoadError::Instantiate(format!("插件 `{}` 未上线，无法重载", manifest.id))
            })?;
            Arc::clone(&old.volatile_active)
        };
        let new_active = Arc::new(RwLock::new(true));
        let plugin = if manifest.kind == PluginKind::Wasm {
            let p = self.shared.build(dir, &manifest, Arc::clone(&new_active))?;
            for m in &manifest.modules {
                if zenpie_abi::core::slot_interface(m.slot.as_str()).is_some()
                    && p.handler(m.slot).is_none()
                {
                    return Err(LoadError::AbiWorldMissing {
                        slot: m.slot.as_str().to_string(),
                    });
                }
            }
            Some(p)
        } else {
            None
        };
        let cell = Arc::new(LazyPluginSlot::new(plugin));
        let new_generation = self.generation();
        self.shared.invalidate_volatile(&manifest.id, &old_active);
        let retired = self.install_routes(dir, &manifest, &cell, &new_active)?;
        let (_, previous) = self.commit_loaded(
            dir,
            manifest,
            candidate.sha256.clone(),
            new_generation,
            cell,
            new_active,
        );
        let _ = self.retire(retired, previous).await;
        self.shared.prune_dead_modules();
        Ok(ReloadReport { new_generation })
    }

    pub async fn deactivate(&self, plugin_id: &str) -> bool {
        let Some(loaded) = lock_m(&self.plugins).remove(plugin_id) else {
            return true;
        };
        self.shared
            .invalidate_volatile(plugin_id, &loaded.volatile_active);
        let mut retired = Vec::new();
        for module in &loaded.manifest.modules {
            if module.slot.cardinality() == Cardinality::Exclusive {
                if self
                    .shared
                    .bus
                    .active(module.slot)
                    .is_some_and(|r| r.plugin_id == plugin_id)
                    && let Ok(Some(r)) = self.shared.bus.deactivate(module.slot)
                {
                    retired.push(r);
                }
            } else if let Ok(Some(r)) = self.shared.bus.deactivate_multi(module.slot, plugin_id) {
                retired.push(r);
            }
        }
        self.shared.bus.revoke(plugin_id);
        self.shared.metadata_cache.remove_plugin(plugin_id);
        if let Some(plugin) = loaded.cell.get() {
            plugin.cancel_active_calls();
        }
        let drained = self.retire(retired, Some(loaded)).await;
        self.shared.prune_dead_modules();
        drained
    }

    fn wasm_slot_parts(&self, plugin_id: &str) -> Result<WasmSlotParts, LoadError> {
        let plugins = lock_m(&self.plugins);
        let l = plugins
            .get(plugin_id)
            .ok_or_else(|| LoadError::Instantiate(format!("插件 `{plugin_id}` 未上线")))?;
        if l.manifest.kind != PluginKind::Wasm {
            return Err(LoadError::UnsupportedKind(
                l.manifest.kind.as_str().to_string(),
            ));
        }
        Ok((
            Arc::clone(&l.cell),
            l.manifest.clone(),
            l.sha256.clone(),
            l.dir.clone(),
            Arc::clone(&l.volatile_active),
        ))
    }

    pub async fn plugin(&self, plugin_id: &str) -> Result<Arc<WasmPlugin>, LoadError> {
        let (cell, manifest, _sha, dir, active) = self.wasm_slot_parts(plugin_id)?;
        let shared = Arc::clone(&self.shared);
        cell.get_or_try_init(|| shared.build(&dir, &manifest, active))
            .await
    }

    pub async fn call_cached_metadata(
        &self,
        plugin_id: &str,
        ctx: &CallContext,
        interface: &str,
        function: &str,
        args: &[u8],
    ) -> Result<Value, LoadError> {
        let (cell, manifest, sha, dir, active) = self.wasm_slot_parts(plugin_id)?;
        let args_hash = normalize_args_hash(args);
        if let Some(hit) = self.shared.metadata_cache.get(
            plugin_id,
            &sha,
            interface,
            function,
            &args_hash,
            self.shared.services.settings.as_deref(),
        ) {
            return Ok(hit);
        }
        let flight_key = format!("{plugin_id}::{sha}::{interface}#{function}::{args_hash}");
        let (shared, ctx, plugin_id_o, iface_o, fn_o, args_vec) = (
            Arc::clone(&self.shared),
            ctx.clone(),
            plugin_id.to_string(),
            interface.to_string(),
            function.to_string(),
            args.to_vec(),
        );
        Box::pin(
            self.shared
                .metadata_flights
                .run_str(&flight_key, async move {
                    if let Some(hit) = shared.metadata_cache.get(
                        &plugin_id_o,
                        &sha,
                        &iface_o,
                        &fn_o,
                        &args_hash,
                        shared.services.settings.as_deref(),
                    ) {
                        return Ok(hit);
                    }
                    let (value, settings_deps) = if let Some(warm) = cell.get() {
                        let val = call_and_unwrap(&warm, &ctx, &iface_o, &fn_o, args_vec).await?;
                        let deps = default_settings_deps(
                            &plugin_id_o,
                            shared.services.settings.as_deref(),
                        );
                        (val, deps)
                    } else {
                        let _permit = shared
                            .ephemeral_probe_gate
                            .acquire()
                            .await
                            .map_err(|e| e.to_string())?;
                        let recorder = shared
                            .services
                            .settings
                            .as_ref()
                            .map(|s| Arc::new(RecordingSettings::new(Arc::clone(s))));
                        let ephemeral = shared
                            .build_ephemeral(
                                &dir,
                                &manifest,
                                active,
                                recorder
                                    .as_ref()
                                    .map(|r| Arc::clone(r) as Arc<dyn SettingsProvider>),
                            )
                            .map_err(|e| e.to_string())?;
                        let val =
                            call_and_unwrap(&ephemeral, &ctx, &iface_o, &fn_o, args_vec).await?;
                        drop(ephemeral);
                        if let Some(collect) = shared.allocator_collect_hook {
                            collect();
                        }
                        (val, recorder.map_or_else(Vec::new, |r| r.recorded_deps()))
                    };
                    shared.metadata_cache.put(
                        &plugin_id_o,
                        &iface_o,
                        &fn_o,
                        MetadataCacheEntry {
                            sha256: sha,
                            args_hash,
                            settings_deps,
                            value: value.clone(),
                        },
                    );
                    Ok(value)
                }),
        )
        .await
        .map_err(LoadError::Instantiate)
    }

    pub fn loaded_info(&self, plugin_id: &str) -> Option<LoadedInfo> {
        lock_m(&self.plugins).get(plugin_id).map(|l| LoadedInfo {
            id: l.manifest.id.clone(),
            generation: l.generation,
            sha256: l.sha256.clone(),
            instantiated: l.cell.initialized(),
        })
    }

    pub fn reclaim_idle(&self) -> usize {
        let plugins: Vec<Arc<WasmPlugin>> = lock_m(&self.plugins)
            .values()
            .filter_map(|l| l.cell.get())
            .collect();
        let reclaimed: usize = plugins
            .iter()
            .map(|p| p.reclaim_idle(p.idle_reclaim()))
            .sum();
        drop(plugins);
        reclaimed
            + self.evict_cold_lazy_modules(self.shared.runtime.config().lazy_module_evict_after)
    }

    pub fn evict_cold_lazy_modules(&self, cold_after: Duration) -> usize {
        let is_cold = |p: &WasmPlugin| {
            p.active_calls() == 0
                && p.idle_instances() == 0
                && p.idle_since_last_use() >= cold_after
        };
        let candidates: Vec<(String, Arc<LazyPluginSlot>)> = lock_m(&self.plugins)
            .iter()
            .filter(|(_, l)| l.manifest.kind == PluginKind::Wasm && l.cell.initialized())
            .map(|(id, l)| (id.clone(), Arc::clone(&l.cell)))
            .collect();
        let mut evicted = 0usize;
        for (id, cell) in candidates {
            let Ok(_init_guard) = cell.init_lock.try_lock() else {
                continue;
            };
            if !read_rw(&cell.plugin).as_deref().is_some_and(is_cold) {
                continue;
            }
            let plugins = lock_m(&self.plugins);
            let Some(loaded) = plugins.get(&id).filter(|l| Arc::ptr_eq(&l.cell, &cell)) else {
                continue;
            };
            let taken = {
                let mut g = write_rw(&cell.plugin);
                if g.as_deref().is_some_and(is_cold) {
                    g.take()
                } else {
                    None
                }
            };
            if taken.is_some() {
                self.reset_lazy_routes_for_cold_eviction(loaded);
                drop((plugins, taken));
                self.shared.prune_dead_modules();
                evicted += 1;
            }
        }
        evicted
    }

    pub fn next_reclaim_delay(&self) -> Option<Duration> {
        let cold_after = self.shared.runtime.config().lazy_module_evict_after;
        lock_m(&self.plugins)
            .values()
            .filter_map(|l| l.cell.get())
            .filter_map(|p| {
                if let Some(oldest) = p.oldest_idle_age() {
                    Some(p.idle_reclaim().saturating_sub(oldest))
                } else if p.active_calls() > 0 {
                    None
                } else {
                    Some(cold_after.saturating_sub(p.idle_since_last_use()))
                }
            })
            .min()
    }

    pub async fn wait_for_reclaim_activity(&self) {
        self.shared.runtime.wait_for_activity().await;
    }
}
