//! Stage 3–7 编排（03-plugin-abi.md §7）：把 Stage 2 放行的插件真正装进运行时与能力槽位总线。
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
//! **M0 范围**：只实现 Track A（`wasm`）。`declarative` 无需运行时，`rust-dylib`（Track B）返回
//! [`LoadError::UnsupportedKind`]，其 `abi_stable` 加载器随 `zenpie-abi::sabi` 契约另行落地。

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use tokio::sync::OnceCell;

use crate::bus::{BusError, ErrorCode, PluginError, Retired, SlotBus};
use crate::probe::CrashGuard;
use crate::wasm::{
    HostServices, LoadError, PluginStorage, VOLATILE_KEY_PREFIX, WasmModule, WasmPlugin,
    WasmRuntime, WeakModule,
};
use crate::{Activation, Candidate, Cardinality, Manifest, PluginKind, Slot, digest_dir};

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

/// 一个已上线（或待命）的插件。
struct Loaded {
    dir: PathBuf,
    manifest: Manifest,
    sha256: String,
    generation: u64,
    cell: Arc<OnceCell<Arc<WasmPlugin>>>,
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
    /// Stage 3 + 4：编译（缓存）→ 构造插件 → 预热一个实例；全程被崩溃探针包裹。
    fn build(
        &self,
        dir: &Path,
        manifest: &Manifest,
        sha256: &str,
        volatile_active: Arc<RwLock<bool>>,
    ) -> Result<Arc<WasmPlugin>, LoadError> {
        let probe = match &self.guard {
            Some(g) => Some(
                g.begin_loading(&manifest.id, &manifest.version, sha256)
                    .map_err(|e| LoadError::Io {
                        path: g.dir().display().to_string(),
                        reason: e.to_string(),
                    })?,
            ),
            None => None,
        };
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
        if let Some(p) = probe {
            let _ = p.complete();
        }
        Ok(plugin)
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
                return Err(LoadError::Quarantined(manifest.id.clone()));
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
        let cell = Arc::new(OnceCell::new());
        let volatile_active = Arc::new(RwLock::new(true));
        if manifest.kind == PluginKind::Wasm && eager {
            let plugin = self.shared.build(
                dir,
                &manifest,
                &candidate.sha256,
                Arc::clone(&volatile_active),
            )?;
            let _ = cell.set(plugin);
        }
        let generation = self.generation();
        let retired =
            self.install_routes(dir, &manifest, &candidate.sha256, &cell, &volatile_active)?;
        self.shared
            .bus
            .grant(&manifest.id, &manifest.capabilities.use_slots);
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
        cell: &Arc<OnceCell<Arc<WasmPlugin>>>,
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
                    let shared = Arc::clone(&self.shared);
                    let cell = Arc::clone(cell);
                    let dir: PathBuf = dir.to_path_buf();
                    let owned = manifest.clone();
                    let sha = sha256.to_string();
                    let active = Arc::clone(volatile_active);
                    let factory: crate::bus::HandlerFactory = Box::new(move || {
                        let (shared, cell, dir, manifest, sha, active) = (
                            Arc::clone(&shared),
                            Arc::clone(&cell),
                            dir.clone(),
                            owned.clone(),
                            sha.clone(),
                            Arc::clone(&active),
                        );
                        Box::pin(async move {
                            let plugin = cell
                                .get_or_try_init(|| async {
                                    shared.build(&dir, &manifest, &sha, active)
                                })
                                .await
                                .map_err(|e| {
                                    PluginError::new(ErrorCode::Internal, e.to_string())
                                })?;
                            plugin.handler(slot).ok_or_else(|| {
                                PluginError::new(
                                    ErrorCode::Unsupported,
                                    format!("插件不支持槽位 {}", slot.as_str()),
                                )
                            })
                        })
                    });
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
        let cell = Arc::new(OnceCell::new());
        let new_active = Arc::new(RwLock::new(true));
        if manifest.kind == PluginKind::Wasm {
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
            let _ = cell.set(plugin);
        }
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
        if old_sha != candidate.sha256 {
            self.shared.forget_module(&candidate.manifest.id, &old_sha);
        }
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
        cell.get_or_try_init(|| async move { shared.build(&dir, &manifest, &sha, active) })
            .await
            .map(Arc::clone)
    }

    /// Stage 5 闲置回收：按各插件生效的 `idle_reclaim_secs` 回收实例池。返回回收的实例数。
    pub fn reclaim_idle(&self) -> usize {
        let plugins: Vec<Arc<WasmPlugin>> = self
            .plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter_map(|l| l.cell.get().cloned())
            .collect();
        plugins
            .iter()
            .map(|p| p.reclaim_idle(p.idle_reclaim()))
            .sum()
    }

    /// 起一个后台任务，按 `every` 周期做闲置回收。
    pub fn spawn_reclaimer(self: &Arc<Self>, every: Duration) -> tokio::task::JoinHandle<()> {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            loop {
                tick.tick().await;
                let Some(loader) = weak.upgrade() else {
                    return;
                };
                loader.reclaim_idle();
            }
        })
    }
}
