//! Stage 3–7 编排（03-plugin-abi.md 的「加载器的七个阶段」一节）：把 Stage 2 放行的插件真正装进运行时与能力槽位总线。
//!
//! ```text
//! activate(dir, candidate)
//!   ├─ Stage 7 前置：安全模式 / 已隔离 → 拒绝
//!   ├─ 复算目录摘要 == 已确认摘要（防 Stage 1 之后被篡改）
//!   ├─ eager：Stage 3 编译（按 (id, sha256) 缓存）→ Stage 4 校验 + 预热实例（崩溃探针包裹）→ 上线
//!   └─ lazy ：只登记 Dormant 路由；首次命中 single-flight 走完同样流程
//! reload(dir, candidate)：旁路完整构建 gen+1，成功才原子切流；旧代排空后整体释放（Stage 6）
//! ```
//!
//! **范围**：只实现 Track A（`wasm`）。`declarative` 无需运行时，`rust-dylib`（Track B）返回
//! [`LoadError::UnsupportedKind`]，见 ADR-0006。

mod metadata_cache;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use serde_json::Value;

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

/// 默认排空上限（Stage 6）。
pub const DEFAULT_DRAIN_LIMIT: Duration = Duration::from_secs(30);

/// 代际易失存储写围栏：旧代热重载或停用后封锁迟到的 `mem.*` 写回，防止污染新一代内存表。
struct GenerationStorage {
    inner: Arc<dyn PluginStorage>,
    active: Arc<RwLock<bool>>,
}

impl PluginStorage for GenerationStorage {
    fn read(&self, plugin_id: &str, key: &str) -> Result<Option<Vec<u8>>, PluginError> {
        if key.starts_with(VOLATILE_KEY_PREFIX) {
            let guard = self.active.read().unwrap_or_else(PoisonError::into_inner);
            if !*guard {
                return Ok(None);
            }
            return self.inner.read(plugin_id, key);
        }
        self.inner.read(plugin_id, key)
    }

    fn write(&self, plugin_id: &str, key: &str, data: &[u8]) -> Result<(), PluginError> {
        if key.starts_with(VOLATILE_KEY_PREFIX) {
            let guard = self.active.read().unwrap_or_else(PoisonError::into_inner);
            if !*guard {
                return Ok(());
            }
            return self.inner.write(plugin_id, key, data);
        }
        self.inner.write(plugin_id, key, data)
    }

    fn delete(&self, plugin_id: &str, key: &str) -> Result<(), PluginError> {
        if key.starts_with(VOLATILE_KEY_PREFIX) {
            let guard = self.active.read().unwrap_or_else(PoisonError::into_inner);
            if !*guard {
                return Ok(());
            }
            return self.inner.delete(plugin_id, key);
        }
        self.inner.delete(plugin_id, key)
    }

    fn clear_volatile(&self, plugin_id: &str) {
        self.inner.clear_volatile(plugin_id);
    }
}

/// 支持单飞初始化与冷淘汰清零的插件槽位（替代不可逆的 `OnceCell`）。
struct LazyPluginSlot {
    init_lock: tokio::sync::Mutex<()>,
    plugin: RwLock<Option<Arc<WasmPlugin>>>,
}

impl LazyPluginSlot {
    fn empty() -> Self {
        Self {
            init_lock: tokio::sync::Mutex::new(()),
            plugin: RwLock::new(None),
        }
    }

    fn ready(plugin: Arc<WasmPlugin>) -> Self {
        Self {
            init_lock: tokio::sync::Mutex::new(()),
            plugin: RwLock::new(Some(plugin)),
        }
    }

    fn get(&self) -> Option<Arc<WasmPlugin>> {
        self.plugin
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn initialized(&self) -> bool {
        self.plugin
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    async fn get_or_try_init<F>(&self, build: F) -> Result<Arc<WasmPlugin>, LoadError>
    where
        F: FnOnce() -> Result<Arc<WasmPlugin>, LoadError>,
    {
        if let Some(existing) = self.get() {
            return Ok(existing);
        }
        let _guard = self.init_lock.lock().await;
        if let Some(existing) = self.get() {
            return Ok(existing);
        }
        let plugin = build()?;
        *self.plugin.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&plugin));
        plugin.notify_activity();
        Ok(plugin)
    }
}

/// 一个已上线（或待命）的插件。
struct Loaded {
    dir: PathBuf,
    manifest: Manifest,
    sha256: String,
    generation: u64,
    cell: Arc<LazyPluginSlot>,
    volatile_active: Arc<RwLock<bool>>,
}

/// 加载器状态快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedInfo {
    /// 插件 id。
    pub id: String,
    /// 代数。
    pub generation: u64,
    /// 已确认摘要。
    pub sha256: String,
    /// 是否已实例化（`lazy` 插件首次命中前为 `false`）。
    pub instantiated: bool,
}

/// 一次热重载的结果。
#[derive(Debug)]
pub struct ReloadReport {
    /// 旧代。
    pub old_generation: u64,
    /// 新代。
    pub new_generation: u64,
    /// 旧代是否在排空上限内归零。
    pub drained: bool,
    /// 旧代模块的弱引用：排空并释放后应当失效（Wasm 100% 回收）。
    pub old_module: Option<WeakModule>,
}

struct Shared {
    runtime: WasmRuntime,
    bus: Arc<SlotBus>,
    services: HostServices,
    guard: Option<Arc<CrashGuard>>,
    modules: Mutex<BTreeMap<(String, String), WasmModule>>,
    metadata_cache: MetadataCache,
    metadata_flights: zenpie_x::SingleFlight<Value>,
    /// 串行化未命中缓存时的临时冷探测，避免并发编译 N 个冷插件造成瞬时峰值内存翻倍。
    ephemeral_probe_gate: tokio::sync::Semaphore,
    allocator_collect_hook: Option<fn()>,
}

/// 插件加载器。
pub struct Loader {
    shared: Arc<Shared>,
    plugins: Mutex<BTreeMap<String, Loaded>>,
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

fn read_entry(dir: &Path, name: &str) -> Result<Vec<u8>, LoadError> {
    let path = dir.join(name);
    std::fs::read(&path).map_err(|e| LoadError::Io {
        path: path.display().to_string(),
        reason: e.to_string(),
    })
}

impl Shared {
    /// Stage 3 + 4：编译（缓存）→ 构造 Wasm 插件 → 预热一个实例。
    fn build(
        &self,
        dir: &Path,
        manifest: &Manifest,
        sha256: &str,
        volatile_active: Arc<RwLock<bool>>,
    ) -> Result<Arc<WasmPlugin>, LoadError> {
        let key = (manifest.id.clone(), sha256.to_string());
        let cached = self
            .modules
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .cloned();
        let module = match cached {
            Some(m) => m,
            None => {
                let bytes = read_entry(dir, "plugin.wasm")?;
                let m = self.runtime.compile(&bytes, manifest)?;
                self.modules
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(key, m.clone());
                m
            }
        };
        let mut services = self.services.clone();
        services.bus = Some(Arc::clone(&self.bus));
        if let Some(inner) = services.storage.take() {
            services.storage = Some(Arc::new(GenerationStorage {
                inner,
                active: volatile_active,
            }));
        }
        let plugin = self.runtime.plugin(module, manifest, services);
        plugin
            .warm_up()
            .map_err(|e| LoadError::Instantiate(e.to_string()))?;
        Ok(plugin)
    }

    /// 一次性编译并构造临时插件（仅用于静态元数据缓存未命中时的冷探测，不写入 `modules` 缓存）。
    fn build_ephemeral(
        &self,
        dir: &Path,
        manifest: &Manifest,
        sha256: &str,
        volatile_active: Arc<RwLock<bool>>,
        settings_override: Option<Arc<dyn SettingsProvider>>,
    ) -> Result<Arc<WasmPlugin>, LoadError> {
        let _ = sha256;
        let bytes = read_entry(dir, "plugin.wasm")?;
        let module = self.runtime.compile(&bytes, manifest)?;
        let mut services = self.services.clone();
        services.bus = Some(Arc::clone(&self.bus));
        if let Some(s) = settings_override {
            services.settings = Some(s);
        }
        if let Some(inner) = services.storage.take() {
            services.storage = Some(Arc::new(GenerationStorage {
                inner,
                active: volatile_active,
            }));
        }
        Ok(self.runtime.plugin(module, manifest, services))
    }

    fn forget_module(&self, id: &str, sha256: &str) {
        self.modules
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(id.to_string(), sha256.to_string()));
    }
}

impl Loader {
    /// 新建加载器。`services.bus` 会被替换成 `bus`。
    pub fn new(runtime: WasmRuntime, bus: Arc<SlotBus>, services: HostServices) -> Self {
        Self {
            shared: Arc::new(Shared {
                runtime,
                bus,
                services,
                guard: None,
                modules: Mutex::new(BTreeMap::new()),
                metadata_cache: MetadataCache::in_memory(),
                metadata_flights: zenpie_x::SingleFlight::default(),
                ephemeral_probe_gate: tokio::sync::Semaphore::new(1),
                allocator_collect_hook: None,
            }),
            plugins: Mutex::new(BTreeMap::new()),
            next_generation: Mutex::new(0),
            drain_limit: DEFAULT_DRAIN_LIMIT,
        }
    }

    /// 接入 Stage 7 崩溃守卫。
    #[must_use]
    pub fn with_crash_guard(mut self, guard: Arc<CrashGuard>) -> Self {
        if let Some(shared) = Arc::get_mut(&mut self.shared) {
            shared.guard = Some(guard);
        }
        self
    }

    /// 启用磁盘持久化的静态元数据缓存（如 `<cache>/plugin-metadata.json`），跨重启免编译冷插件。
    #[must_use]
    pub fn with_metadata_cache(mut self, path: PathBuf) -> Self {
        if let Some(shared) = Arc::get_mut(&mut self.shared) {
            shared.metadata_cache = MetadataCache::open(path);
        }
        self
    }

    /// 注册临时元数据探测释放后的分配器回收回调（如 `mi_collect(true)`）。
    #[must_use]
    pub fn with_allocator_collect_hook(mut self, hook: fn()) -> Self {
        if let Some(shared) = Arc::get_mut(&mut self.shared) {
            shared.allocator_collect_hook = Some(hook);
        }
        self
    }

    /// 设置排空上限。
    #[must_use]
    pub fn with_drain_limit(mut self, limit: Duration) -> Self {
        self.drain_limit = limit;
        self
    }

    /// 运行时。
    pub fn runtime(&self) -> &WasmRuntime {
        &self.shared.runtime
    }

    /// 能力槽位总线。
    pub fn bus(&self) -> &Arc<SlotBus> {
        &self.shared.bus
    }

    /// 当前已上线插件（按 id 排序）。
    pub fn loaded(&self) -> Vec<LoadedInfo> {
        self.plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(id, l)| LoadedInfo {
                id: id.clone(),
                generation: l.generation,
                sha256: l.sha256.clone(),
                instantiated: l.cell.initialized(),
            })
            .collect()
    }

    /// 当前已上线且声明了指定槽位的插件 id 列表（按 id 排序）。
    pub fn loaded_for_slot(&self, slot: Slot) -> Vec<String> {
        self.plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(_, l)| l.manifest.modules.iter().any(|m| m.slot == slot))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// 当前已上线插件的已确认清单能力快照。
    pub fn capabilities(&self, plugin_id: &str) -> Option<crate::Capabilities> {
        self.plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(plugin_id)
            .map(|loaded| loaded.manifest.capabilities.clone())
    }

    /// 指定已上线插件是否声明了某个槽位。
    pub fn has_slot(&self, plugin_id: &str, slot: Slot) -> bool {
        self.plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(plugin_id)
            .is_some_and(|l| l.manifest.modules.iter().any(|m| m.slot == slot))
    }

    /// 编译缓存中的模块数。
    pub fn cached_modules(&self) -> usize {
        self.shared
            .modules
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    fn generation(&self) -> u64 {
        let mut g = self
            .next_generation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *g += 1;
        *g
    }

    fn preflight(&self, dir: &Path, candidate: &Candidate) -> Result<(), LoadError> {
        let manifest = &candidate.manifest;
        if let Some(guard) = &self.shared.guard {
            let safe = guard.safe_mode().map_err(|e| LoadError::Io {
                path: guard.dir().display().to_string(),
                reason: e.to_string(),
            })?;
            if safe.is_some() {
                return Err(LoadError::SafeMode);
            }
            if guard.is_quarantined(&manifest.id, &candidate.sha256) {
                if matches!(manifest.kind, PluginKind::RustDylib) {
                    return Err(LoadError::Quarantined(manifest.id.clone()));
                }
                // 纯 Rust `wasmi` Wasm 与声明式插件运行在内存安全沙箱内，不会导致宿主进程崩溃；
                // 自动释放旧版本残留的误隔离记录，避免升级后仍长期卡死在异常停用状态。
                let _ = guard.release(&manifest.id);
            }
        }
        match manifest.kind {
            PluginKind::Wasm => {}
            PluginKind::Declarative => {}
            PluginKind::RustDylib => return Err(LoadError::UnsupportedKind("rust-dylib".into())),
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

    /// 把 Stage 2 放行的插件上线。`lazy` 插件只登记 Dormant 路由，不分配运行时内存。
    pub async fn activate(
        &self,
        dir: &Path,
        candidate: &Candidate,
    ) -> Result<LoadedInfo, LoadError> {
        self.preflight(dir, candidate)?;
        let manifest = candidate.manifest.clone();
        let eager = manifest.activation == Activation::Eager;
        let volatile_active = Arc::new(RwLock::new(true));
        let cell = if manifest.kind == PluginKind::Wasm && eager {
            let plugin = self.shared.build(
                dir,
                &manifest,
                &candidate.sha256,
                Arc::clone(&volatile_active),
            )?;
            Arc::new(LazyPluginSlot::ready(plugin))
        } else {
            Arc::new(LazyPluginSlot::empty())
        };
        let generation = self.generation();
        let retired =
            self.install_routes(dir, &manifest, &candidate.sha256, &cell, &volatile_active)?;
        self.shared
            .bus
            .grant(&manifest.id, &manifest.capabilities.use_slots);
        self.shared
            .metadata_cache
            .retain_sha(&manifest.id, &candidate.sha256);
        let previous = self
            .plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                manifest.id.clone(),
                Loaded {
                    dir: dir.to_path_buf(),
                    manifest: manifest.clone(),
                    sha256: candidate.sha256.clone(),
                    generation,
                    cell: Arc::clone(&cell),
                    volatile_active,
                },
            );
        if cell.initialized() {
            self.shared.runtime.notify_activity();
        }
        if let Some(prev) = &previous {
            *prev
                .volatile_active
                .write()
                .unwrap_or_else(PoisonError::into_inner) = false;
            if let Some(st) = &self.shared.services.storage {
                st.clear_volatile(&manifest.id);
            }
        }
        self.retire(retired, previous).await;
        Ok(LoadedInfo {
            id: manifest.id,
            generation,
            sha256: candidate.sha256.clone(),
            instantiated: cell.initialized(),
        })
    }

    /// 为独占槽位与可总线寻址的多例槽位登记路由；返回被换下的旧代。
    fn install_routes(
        &self,
        dir: &Path,
        manifest: &Manifest,
        sha256: &str,
        cell: &Arc<LazyPluginSlot>,
        volatile_active: &Arc<RwLock<bool>>,
    ) -> Result<Vec<Retired>, LoadError> {
        let mut retired = Vec::new();
        if manifest.kind != PluginKind::Wasm {
            return Ok(retired);
        }
        for module in &manifest.modules {
            let slot = module.slot;
            let is_exclusive = slot.cardinality() == Cardinality::Exclusive;
            if !is_exclusive && zenpie_abi::core::slot_interface(slot.as_str()).is_none() {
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
                    if is_exclusive {
                        self.shared.bus.activate(slot, &manifest.id, handler)
                    } else {
                        self.shared.bus.activate_multi(slot, &manifest.id, handler)
                    }
                }
                None => {
                    let factory = Self::make_lazy_factory(
                        Arc::clone(&self.shared),
                        Arc::clone(cell),
                        dir.to_path_buf(),
                        manifest.clone(),
                        sha256.to_string(),
                        Arc::clone(volatile_active),
                        slot,
                    );
                    if is_exclusive {
                        self.shared.bus.activate_lazy(slot, &manifest.id, factory)
                    } else {
                        self.shared
                            .bus
                            .activate_multi_lazy(slot, &manifest.id, factory)
                    }
                }
            };
            retired.extend(old.map_err(|e: BusError| LoadError::Instantiate(e.to_string()))?);
        }
        Ok(retired)
    }

    fn make_lazy_factory(
        shared: Arc<Shared>,
        cell: Arc<LazyPluginSlot>,
        dir: PathBuf,
        manifest: Manifest,
        sha: String,
        active: Arc<RwLock<bool>>,
        slot: Slot,
    ) -> crate::bus::HandlerFactory {
        Box::new(move || {
            let (shared, cell, dir, manifest, sha, active) = (
                Arc::clone(&shared),
                Arc::clone(&cell),
                dir.clone(),
                manifest.clone(),
                sha.clone(),
                Arc::clone(&active),
            );
            Box::pin(async move {
                let plugin = cell
                    .get_or_try_init(|| shared.build(&dir, &manifest, &sha, active))
                    .await
                    .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
                plugin.handler(slot).ok_or_else(|| {
                    PluginError::new(
                        ErrorCode::Unsupported,
                        format!("插件不支持槽位 {}", slot.as_str()),
                    )
                })
            })
        })
    }

    /// 冷淘汰时将已占用的总线路由复位为 Dormant 懒加载路由，释放总线持有的旧 `WasmSlotHandler`。
    fn reset_lazy_routes_for_cold_eviction(
        &self,
        dir: &Path,
        manifest: &Manifest,
        sha256: &str,
        cell: &Arc<LazyPluginSlot>,
        volatile_active: &Arc<RwLock<bool>>,
    ) {
        if manifest.kind != PluginKind::Wasm {
            return;
        }
        for module in &manifest.modules {
            let slot = module.slot;
            let is_exclusive = slot.cardinality() == Cardinality::Exclusive;
            if !is_exclusive && zenpie_abi::core::slot_interface(slot.as_str()).is_none() {
                continue;
            }
            if is_exclusive
                && !self
                    .shared
                    .bus
                    .active(slot)
                    .is_some_and(|r| r.plugin_id == manifest.id)
            {
                continue;
            }
            let factory = Self::make_lazy_factory(
                Arc::clone(&self.shared),
                Arc::clone(cell),
                dir.to_path_buf(),
                manifest.clone(),
                sha256.to_string(),
                Arc::clone(volatile_active),
                slot,
            );
            let _ = if is_exclusive {
                self.shared.bus.activate_lazy(slot, &manifest.id, factory)
            } else {
                self.shared
                    .bus
                    .activate_multi_lazy(slot, &manifest.id, factory)
            };
        }
    }

    async fn retire(&self, retired: Vec<Retired>, previous: Option<Loaded>) -> bool {
        let mut drained = true;
        for r in &retired {
            drained &= r.drain(self.drain_limit).await;
        }
        drop(retired);
        if let Some(prev) = previous {
            // 多例槽位没有总线路由：在途调用各自持有 Arc，自然排空。
            drop(prev);
        }
        drained
    }

    /// Stage 6 热重载：旁路完整构建新一代（Stage 1–4），成功才原子切流；任何一步失败都保留旧代。
    pub async fn reload(
        &self,
        dir: &Path,
        candidate: &Candidate,
    ) -> Result<ReloadReport, LoadError> {
        self.preflight(dir, candidate)?;
        let manifest = candidate.manifest.clone();
        let (old_generation, old_sha, old_module, old_active) = {
            let plugins = self.plugins.lock().unwrap_or_else(PoisonError::into_inner);
            let old = plugins.get(&manifest.id).ok_or_else(|| {
                LoadError::Instantiate(format!("插件 `{}` 未上线，无法重载", manifest.id))
            })?;
            (
                old.generation,
                old.sha256.clone(),
                old.cell.get().map(|p| p.module().downgrade()),
                Arc::clone(&old.volatile_active),
            )
        };
        // 同一摘要重载也要重新编译与实例化（例如上一代实例状态异常）
        self.shared.forget_module(&manifest.id, &candidate.sha256);
        let new_active = Arc::new(RwLock::new(true));
        let cell = if manifest.kind == PluginKind::Wasm {
            let plugin =
                self.shared
                    .build(dir, &manifest, &candidate.sha256, Arc::clone(&new_active))?;
            for module in &manifest.modules {
                if zenpie_abi::core::slot_interface(module.slot.as_str()).is_some()
                    && plugin.handler(module.slot).is_none()
                {
                    return Err(LoadError::AbiWorldMissing {
                        slot: module.slot.as_str().to_string(),
                    });
                }
            }
            Arc::new(LazyPluginSlot::ready(plugin))
        } else {
            Arc::new(LazyPluginSlot::empty())
        };
        let new_generation = self.generation();
        // 切流临界点：先持写锁封锁旧代 mem.* 写回，再清空易失键，最后原子切到新一代
        *old_active.write().unwrap_or_else(PoisonError::into_inner) = false;
        if let Some(st) = &self.shared.services.storage {
            st.clear_volatile(&manifest.id);
        }
        let retired = self.install_routes(dir, &manifest, &candidate.sha256, &cell, &new_active)?;
        self.shared
            .bus
            .grant(&manifest.id, &manifest.capabilities.use_slots);
        let instantiated = cell.initialized();
        let previous = self
            .plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                manifest.id.clone(),
                Loaded {
                    dir: dir.to_path_buf(),
                    manifest,
                    sha256: candidate.sha256.clone(),
                    generation: new_generation,
                    cell,
                    volatile_active: new_active,
                },
            );
        if instantiated {
            self.shared.runtime.notify_activity();
        }
        if old_sha != candidate.sha256 {
            self.shared.forget_module(&candidate.manifest.id, &old_sha);
        }
        self.shared
            .metadata_cache
            .retain_sha(&candidate.manifest.id, &candidate.sha256);
        let drained = self.retire(retired, previous).await;
        Ok(ReloadReport {
            old_generation,
            new_generation,
            drained,
            old_module,
        })
    }

    /// 停用插件：撤路由、撤授权、释放实体，排空后整体释放。返回是否排空。
    pub async fn deactivate(&self, plugin_id: &str) -> bool {
        let Some(loaded) = self
            .plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(plugin_id)
        else {
            return true;
        };
        *loaded
            .volatile_active
            .write()
            .unwrap_or_else(PoisonError::into_inner) = false;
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
        self.shared.bus.entities().unregister_plugin(plugin_id);
        self.shared.forget_module(plugin_id, &loaded.sha256);
        self.shared.metadata_cache.remove_plugin(plugin_id);
        if let Some(st) = &self.shared.services.storage {
            st.clear_volatile(plugin_id);
        }
        self.retire(retired, Some(loaded)).await
    }

    /// 取多例槽位插件（`provider` / `observer` …）；`lazy` 插件首次取用时 single-flight 实例化。
    pub async fn plugin(&self, plugin_id: &str) -> Result<Arc<WasmPlugin>, LoadError> {
        let (cell, manifest, sha, dir, active) = {
            let plugins = self.plugins.lock().unwrap_or_else(PoisonError::into_inner);
            let l = plugins
                .get(plugin_id)
                .ok_or_else(|| LoadError::Instantiate(format!("插件 `{plugin_id}` 未上线")))?;
            (
                Arc::clone(&l.cell),
                l.manifest.clone(),
                l.sha256.clone(),
                l.dir.clone(),
                Arc::clone(&l.volatile_active),
            )
        };
        if manifest.kind != PluginKind::Wasm {
            return Err(LoadError::UnsupportedKind(
                manifest.kind.as_str().to_string(),
            ));
        }
        let shared = Arc::clone(&self.shared);
        cell.get_or_try_init(|| shared.build(&dir, &manifest, &sha, active))
            .await
    }

    /// 带 `(plugin_id, sha256)` 静态元数据缓存的只读探测调用（用于 `list-providers` / `discover-tools`）。
    ///
    /// - 命中缓存时直接返回，不编译也不实例化任何 `lazy` 插件；
    /// - 未命中且目标 `lazy` 插件尚未实例化时，通过一次性临时模块完成探测并立刻释放，保持插件 `Dormant`；
    /// - 自动追踪插件读取过的 `settings` 指纹与归一化入参指纹，配置或摘要变更时自动刷新缓存。
    pub async fn call_cached_metadata(
        &self,
        plugin_id: &str,
        ctx: &CallContext,
        interface: &str,
        function: &str,
        args: &[u8],
    ) -> Result<Value, LoadError> {
        let (cell, manifest, sha, dir, active) = {
            let plugins = self.plugins.lock().unwrap_or_else(PoisonError::into_inner);
            let l = plugins
                .get(plugin_id)
                .ok_or_else(|| LoadError::Instantiate(format!("插件 `{plugin_id}` 未上线")))?;
            (
                Arc::clone(&l.cell),
                l.manifest.clone(),
                l.sha256.clone(),
                l.dir.clone(),
                Arc::clone(&l.volatile_active),
            )
        };
        if manifest.kind != PluginKind::Wasm {
            return Err(LoadError::UnsupportedKind(
                manifest.kind.as_str().to_string(),
            ));
        }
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
        let shared = Arc::clone(&self.shared);
        let ctx = ctx.clone();
        let plugin_id_owned = plugin_id.to_string();
        let interface_owned = interface.to_string();
        let function_owned = function.to_string();
        let args_vec = args.to_vec();
        self.shared
            .metadata_flights
            .run_str(&flight_key, async move {
                if let Some(hit) = shared.metadata_cache.get(
                    &plugin_id_owned,
                    &sha,
                    &interface_owned,
                    &function_owned,
                    &args_hash,
                    shared.services.settings.as_deref(),
                ) {
                    return Ok(hit);
                }
                let (value, settings_deps) = if let Some(warm) = cell.get() {
                    let out = warm
                        .call(&ctx, &interface_owned, &function_owned, args_vec)
                        .await
                        .map_err(|e| e.to_string())?;
                    let val = unwrap_result(out.value.unwrap_or(Value::Null))
                        .map_err(|e| e.to_string())?;
                    let deps = default_settings_deps(
                        &plugin_id_owned,
                        shared.services.settings.as_deref(),
                    );
                    (val, deps)
                } else {
                    let _probe_permit = shared
                        .ephemeral_probe_gate
                        .acquire()
                        .await
                        .map_err(|e| e.to_string())?;
                    let recorder = shared
                        .services
                        .settings
                        .as_ref()
                        .map(|s| Arc::new(RecordingSettings::new(Arc::clone(s))));
                    let settings_override = recorder
                        .as_ref()
                        .map(|r| Arc::clone(r) as Arc<dyn SettingsProvider>);
                    let ephemeral = shared
                        .build_ephemeral(&dir, &manifest, &sha, active, settings_override)
                        .map_err(|e| e.to_string())?;
                    let out = ephemeral
                        .call(&ctx, &interface_owned, &function_owned, args_vec)
                        .await
                        .map_err(|e| e.to_string())?;
                    let val = unwrap_result(out.value.unwrap_or(Value::Null))
                        .map_err(|e| e.to_string())?;
                    drop(ephemeral);
                    if let Some(collect) = shared.allocator_collect_hook {
                        collect();
                    }
                    let deps = recorder
                        .as_ref()
                        .map_or_else(Vec::new, |r| r.recorded_deps());
                    (val, deps)
                };
                shared.metadata_cache.put(
                    &plugin_id_owned,
                    &interface_owned,
                    &function_owned,
                    MetadataCacheEntry {
                        sha256: sha,
                        args_hash,
                        settings_deps,
                        value: value.clone(),
                    },
                );
                Ok(value)
            })
            .await
            .map_err(LoadError::Instantiate)
    }

    /// Stage 5 闲置回收：先按各插件 `idle_reclaim_secs` 回收实例池，再对长期闲置的 `lazy` 插件执行
    /// `WasmModule` 冷淘汰。返回累计回收的实例与冷淘汰模块总数。
    pub fn reclaim_idle(&self) -> usize {
        let plugins: Vec<Arc<WasmPlugin>> = self
            .plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter_map(|l| l.cell.get())
            .collect();
        let reclaimed_instances: usize = plugins
            .iter()
            .map(|p| p.reclaim_idle(p.idle_reclaim()))
            .sum();
        drop(plugins);
        let evicted_modules =
            self.evict_cold_lazy_modules(self.shared.runtime.config().lazy_module_evict_after);
        reclaimed_instances + evicted_modules
    }

    /// 对闲置超过 `cold_after`、无在途调用且实例池已空的 `lazy` 插件执行 `WasmModule` 冷淘汰。
    ///
    /// 淘汰后模块编译缓存与总线强引用同步释放，后续命中时自动单飞重新编译加载。
    pub fn evict_cold_lazy_modules(&self, cold_after: Duration) -> usize {
        struct ColdEvictCandidate {
            id: String,
            dir: PathBuf,
            manifest: Manifest,
            sha256: String,
            cell: Arc<LazyPluginSlot>,
            volatile_active: Arc<RwLock<bool>>,
        }

        let candidates: Vec<ColdEvictCandidate> = self
            .plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(_, l)| {
                l.manifest.kind == PluginKind::Wasm
                    && l.manifest.activation == Activation::Lazy
                    && l.cell.initialized()
            })
            .map(|(id, l)| ColdEvictCandidate {
                id: id.clone(),
                dir: l.dir.clone(),
                manifest: l.manifest.clone(),
                sha256: l.sha256.clone(),
                cell: Arc::clone(&l.cell),
                volatile_active: Arc::clone(&l.volatile_active),
            })
            .collect();

        let mut evicted = 0usize;
        for cand in candidates {
            let ColdEvictCandidate {
                id,
                dir,
                manifest,
                sha256,
                cell,
                volatile_active,
            } = cand;
            let Ok(_init_guard) = cell.init_lock.try_lock() else {
                continue;
            };
            let should_evict = {
                let guard = cell.plugin.read().unwrap_or_else(PoisonError::into_inner);
                guard.as_ref().is_some_and(|p| {
                    p.active_calls() == 0
                        && p.idle_instances() == 0
                        && p.idle_since_last_use() >= cold_after
                })
            };
            if !should_evict {
                continue;
            }
            let plugins_guard = self.plugins.lock().unwrap_or_else(PoisonError::into_inner);
            let still_current = plugins_guard
                .get(&id)
                .is_some_and(|l| Arc::ptr_eq(&l.cell, &cell));
            if !still_current {
                continue;
            }
            let taken = {
                let mut guard = cell.plugin.write().unwrap_or_else(PoisonError::into_inner);
                let still_idle = guard.as_ref().is_some_and(|p| {
                    p.active_calls() == 0
                        && p.idle_instances() == 0
                        && p.idle_since_last_use() >= cold_after
                });
                if still_idle { guard.take() } else { None }
            };
            if taken.is_some() {
                self.reset_lazy_routes_for_cold_eviction(
                    &dir,
                    &manifest,
                    &sha256,
                    &cell,
                    &volatile_active,
                );
                self.shared.forget_module(&id, &sha256);
                drop(plugins_guard);
                drop(taken);
                evicted += 1;
            }
        }
        evicted
    }

    /// 计算下一次需要执行实例池回收或懒加载模块冷淘汰的精确等待时长；
    /// 若当前没有任何常驻实例或待淘汰的懒加载模块，返回 `None`（调用方应通过 [`Self::wait_for_reclaim_activity`] 挂起，零轮询）。
    pub fn next_reclaim_delay(&self) -> Option<Duration> {
        let cold_after = self.shared.runtime.config().lazy_module_evict_after;
        let mut earliest: Option<Duration> = None;
        let plugins = self.plugins.lock().unwrap_or_else(PoisonError::into_inner);
        for loaded in plugins.values() {
            let Some(p) = loaded.cell.get() else {
                continue;
            };
            let delay = if let Some(oldest_idle) = p.oldest_idle_age() {
                Some(p.idle_reclaim().saturating_sub(oldest_idle))
            } else if p.active_calls() > 0 {
                // 池中无空闲实例且仍有在途调用时，无法回收实例也无法冷淘汰模块；等待调用结束时的 notify_activity 唤醒即可。
                None
            } else if loaded.manifest.activation == Activation::Lazy {
                Some(cold_after.saturating_sub(p.idle_since_last_use()))
            } else {
                None
            };
            if let Some(d) = delay {
                earliest = Some(earliest.map_or(d, |cur| cur.min(d)));
            }
        }
        earliest
    }

    /// 等待下一次插件装载或调用事件，供网关事件驱动回收任务在空闲期零开销挂起。
    pub async fn wait_for_reclaim_activity(&self) {
        self.shared.runtime.wait_for_activity().await;
    }
}
