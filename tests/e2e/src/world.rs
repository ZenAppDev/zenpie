//! 进程内 E2E 场景容器 `E2eWorld` 与总线模拟原语（`docs/architecture/05-e2e-testing.md` 的「五层测试」与「写测试的规则」两节）。
//!
//! 每个场景构造一个独立 [`E2eWorld`]，拥有隔离的 `plugins/`、`data/`、`cache/`、`state/`
//! 临时目录树，通过语义化的 `given_*` / `when_*` 方法串联：
//! `磁盘插件落盘 → scan_root → digest_dir → trust-ledger.toml 读写 → gate() → SlotBus 授权与调用`。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tempfile::TempDir;
use tokio::sync::watch;
use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotBus, SlotHandler};
use zenpie_host::{
    Candidate, GateOutcome, GateReport, HostPolicy, ScanReport, Slot, TrustLedger, Version,
    digest_dir, gate, scan_root,
};

use crate::artifact::{ArtifactPolicy, DiagnosticSnapshot, persist_workspace_artifact};
use crate::fixture::PluginSpec;

/// 一次完整启动守门（Stage 0 → Stage 1 → Stage 2）的结构化产出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootOutcome {
    /// Stage 0 目录扫描结果（含成功项与隔离的损坏目录）。
    pub scan: ScanReport,
    /// Stage 1 各合法插件的联合 SHA-256（按目录相对名或插件 ID 索引，同 ID 冲突时保留全部条目于 `candidates`）。
    pub candidates: Vec<Candidate>,
    /// 本次参与判定的持久化信任账本快照。
    pub ledger: TrustLedger,
    /// Stage 2 守门总报告。
    pub gate: GateReport,
}

impl BootOutcome {
    /// 按插件 ID 查询 Stage 1 算出的联合 SHA-256（首次匹配项）。
    pub fn sha256_of(&self, plugin_id: &str) -> Option<&str> {
        self.candidates
            .iter()
            .find(|c| c.id() == plugin_id)
            .map(|c| c.sha256.as_str())
    }

    /// 按插件 ID 查询 Stage 2 判定结果。
    pub fn outcome_of(&self, plugin_id: &str) -> Option<&GateOutcome> {
        self.gate.outcome(plugin_id)
    }

    /// 返回全部进入 `GateOutcome::Ready` 的插件 ID 有序列表。
    pub fn ready_ids(&self) -> Vec<&str> {
        self.gate.ready_ids().collect()
    }
}

/// 进程内 Given / When / Then 场景状态容器（同时作为未来接入 `cucumber::World` 的接缝）。
#[derive(Debug)]
pub struct E2eWorld {
    scenario_id: String,
    temp_dir: TempDir,
    plugins_dir: PathBuf,
    data_dir: PathBuf,
    cache_dir: PathBuf,
    state_dir: PathBuf,
    host_version: Version,
    host_policy: HostPolicy,
    active: BTreeSet<String>,
    /// 按安装子目录名记录宿主侧已知的真实安装来源（对应 `<data-dir>/plugin-state/` 的来源绑定）。
    dir_sources: BTreeMap<String, String>,
    bus: Arc<SlotBus>,
    artifact_policy: ArtifactPolicy,
    timeline: Vec<String>,
    last_boot: Option<BootOutcome>,
}

impl E2eWorld {
    /// 为指定场景 ID 创建完全隔离的临时工作区。
    pub fn new(scenario_id: impl Into<String>) -> Self {
        let scenario_id = scenario_id.into();
        let temp_dir = tempfile::Builder::new()
            .prefix("zenpie-e2e-")
            .tempdir()
            .expect("创建 E2E 临时工作区失败");
        let root = temp_dir.path();
        let plugins_dir = root.join("plugins");
        let data_dir = root.join("data");
        let cache_dir = root.join("cache");
        let state_dir = root.join("state");
        for dir in [&plugins_dir, &data_dir, &cache_dir, &state_dir] {
            fs::create_dir_all(dir).expect("初始化 E2E 子目录树失败");
        }

        Self {
            scenario_id,
            temp_dir,
            plugins_dir,
            data_dir,
            cache_dir,
            state_dir,
            host_version: Version::new(0, 1, 0),
            host_policy: HostPolicy::default(),
            active: BTreeSet::new(),
            dir_sources: BTreeMap::new(),
            bus: Arc::new(SlotBus::new()),
            artifact_policy: ArtifactPolicy::from_env(),
            timeline: Vec::new(),
            last_boot: None,
        }
    }

    /// 场景临时工作区根目录。
    pub fn root(&self) -> &Path {
        self.temp_dir.path()
    }

    /// `<root>/plugins` 目录。
    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    /// `<root>/data` 目录（存放持久化的 `trust-ledger.toml` 等宿主数据）。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// `<root>/cache` 目录（预留给动态库独立 inode 副本与发现缓存）。
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// `<root>/state` 目录（预留给 `loading-probe.json` 与 Safe Mode 状态）。
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// 持久化信任账本文件路径（`<root>/data/trust-ledger.toml`）。
    pub fn ledger_path(&self) -> PathBuf {
        self.data_dir.join("trust-ledger.toml")
    }

    /// 当前能力槽位总线的共享引用。
    pub fn bus(&self) -> &Arc<SlotBus> {
        &self.bus
    }

    /// 覆盖本场景的诊断产物保留策略（主要用于测试诊断保留机制本身）。
    pub fn set_artifact_policy(&mut self, policy: ArtifactPolicy) {
        self.artifact_policy = policy;
    }

    // -------------------- Given 步骤 --------------------

    /// Given：设置当前宿主版本号。
    pub fn given_host_version(&mut self, version: Version) {
        self.timeline
            .push(format!("given host_version = {version}"));
        self.host_version = version;
    }

    /// Given：设置宿主策略（如 `HostPolicy::headless()` 禁用 `rust-dylib`）。
    pub fn given_host_policy(&mut self, policy: HostPolicy) {
        self.timeline.push(format!(
            "given host_policy.allow_dylib_plugins = {}",
            policy.allow_dylib_plugins
        ));
        self.host_policy = policy;
    }

    /// Given：重建指定跳数上限的能力槽位总线。
    pub fn given_bus_max_hops(&mut self, max_hops: usize) {
        self.timeline
            .push(format!("given bus max_hops = {max_hops}"));
        self.bus = Arc::new(SlotBus::with_max_hops(max_hops));
    }

    /// Given：将夹具插件安装到标准目录 `<plugins-dir>/<spec.id>/`。
    pub fn given_plugin(&mut self, spec: PluginSpec) -> PathBuf {
        let dir_name = spec.id.clone();
        self.given_plugin_in_dir(&dir_name, spec)
    }

    /// Given：将夹具插件安装到指定子目录名 `<plugins-dir>/<dir_name>/`（可模拟手工复制同 ID 目录）。
    pub fn given_plugin_in_dir(&mut self, dir_name: &str, spec: PluginSpec) -> PathBuf {
        let dir = self.plugins_dir.join(dir_name);
        spec.write_to_dir(&dir);
        self.dir_sources
            .insert(dir_name.to_string(), spec.source.clone());
        self.timeline.push(format!(
            "given plugin `{}` v{} ({:?}) in dir `{dir_name}` from `{}`",
            spec.id, spec.version, spec.kind, spec.source
        ));
        dir
    }

    /// Given：在 `<plugins-dir>/<dir_name>/` 写入原始字节文件（用于构造语法损坏的清单等异常目录）。
    pub fn given_raw_plugin_dir(&mut self, dir_name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let dir = self.plugins_dir.join(dir_name);
        fs::create_dir_all(&dir).expect("创建原始插件目录失败");
        for (rel, bytes) in files {
            let path = rel.split('/').fold(dir.clone(), |acc, seg| acc.join(seg));
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("创建原始文件父目录失败");
            }
            fs::write(path, bytes).expect("写入原始插件文件失败");
        }
        self.timeline.push(format!(
            "given raw plugin dir `{dir_name}` ({} files)",
            files.len()
        ));
        dir
    }

    /// Given：设置持久化启用配置中的激活插件集合。
    pub fn given_active(&mut self, ids: &[&str]) {
        self.active = ids.iter().map(|s| (*s).to_string()).collect();
        self.timeline
            .push(format!("given active = {:?}", self.active));
    }

    /// Given：对已安装的指定插件预置用户信任确认并落盘至 `data/trust-ledger.toml`。
    pub fn given_trusted(&mut self, ids: &[&str]) {
        for id in ids {
            self.when_confirm_trust(id);
        }
    }

    // -------------------- When 步骤 --------------------

    /// When：启用某个插件。
    pub fn when_enable(&mut self, plugin_id: &str) {
        self.active.insert(plugin_id.to_string());
        self.timeline.push(format!("when enable `{plugin_id}`"));
    }

    /// When：停用某个插件。
    pub fn when_disable(&mut self, plugin_id: &str) {
        self.active.remove(plugin_id);
        self.timeline.push(format!("when disable `{plugin_id}`"));
    }

    /// When：改写磁盘上某个插件目录内的文件（模拟原地篡改、资产变化或热更新后产物变化）。
    pub fn when_overwrite_plugin_file(&mut self, dir_name: &str, rel_path: &str, bytes: &[u8]) {
        let target = rel_path
            .split('/')
            .fold(self.plugins_dir.join(dir_name), |acc, seg| acc.join(seg));
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("创建覆写目标父目录失败");
        }
        fs::write(&target, bytes).expect("覆写插件文件失败");
        self.timeline.push(format!(
            "when overwrite `{dir_name}/{rel_path}` ({} bytes)",
            bytes.len()
        ));
    }

    /// When：模拟插件更新覆盖运行文件（保留 `<plugins-dir>/<id>/data/` 运行期目录，更新来源记录）。
    pub fn when_replace_plugin_preserving_data(&mut self, spec: PluginSpec) {
        let dir = self.plugins_dir.join(&spec.id);
        if dir.is_dir() {
            for entry in fs::read_dir(&dir).expect("读取旧插件目录失败") {
                let entry = entry.expect("读取旧插件目录项失败");
                if entry.file_name() == "data" {
                    continue;
                }
                let path = entry.path();
                if path.is_dir() {
                    fs::remove_dir_all(&path).expect("清理旧插件子目录失败");
                } else {
                    fs::remove_file(&path).expect("清理旧插件文件失败");
                }
            }
        }
        spec.write_to_dir(&dir);
        self.dir_sources
            .insert(spec.id.clone(), spec.source.clone());
        self.timeline.push(format!(
            "when replace plugin `{}` -> v{} ({:?}) from `{}` (data/ preserved)",
            spec.id, spec.version, spec.kind, spec.source
        ));
    }

    /// When：从磁盘完整执行一次 Stage 0 扫描 → Stage 1 联合摘要 → 读取持久化账本 → Stage 2 守门。
    pub fn when_boot_gate(&mut self) -> BootOutcome {
        let scan = scan_root(&self.plugins_dir, &self.host_policy);
        let candidates = self.build_candidates(&scan);
        let ledger = self.load_ledger();
        let gate_report = gate(&candidates, &self.active, &ledger, self.host_version);
        let outcome = BootOutcome {
            scan,
            candidates,
            ledger,
            gate: gate_report,
        };
        self.timeline.push(format!(
            "when boot_gate -> ready={:?}, failures={}",
            outcome.ready_ids(),
            outcome.scan.failures.len()
        ));
        self.last_boot = Some(outcome.clone());
        outcome
    }

    /// When：模拟用户经原生对话框或 `zenpie plugins confirm` 确认放行插件，将信任快照原子写入 `trust-ledger.toml`。
    pub fn when_confirm_trust(&mut self, plugin_id: &str) {
        let scan = scan_root(&self.plugins_dir, &self.host_policy);
        let candidates = self.build_candidates(&scan);
        let candidate = candidates
            .iter()
            .find(|c| c.id() == plugin_id)
            .unwrap_or_else(|| panic!("待确认插件 `{plugin_id}` 不在 Stage 0/1 通过列表中"));

        let mut ledger = self.load_ledger();
        ledger.confirm(candidate);
        self.save_ledger(&ledger);
        self.timeline.push(format!(
            "when confirm_trust `{plugin_id}` (sha256={})",
            candidate.sha256
        ));
    }

    /// When：按最新一次 Stage 2 报告把已进入 `Ready` 的插件 `[capabilities].use_slots` 同步到能力槽位总线，
    /// 并撤回任何不再处于 `Ready` 的插件授权。
    pub fn when_sync_bus_grants(&mut self, boot: &BootOutcome) {
        let ready: BTreeSet<&str> = boot.gate.ready_ids().collect();
        for candidate in &boot.candidates {
            if ready.contains(candidate.id()) {
                self.bus
                    .grant(candidate.id(), &candidate.manifest.capabilities.use_slots);
            } else {
                self.bus.revoke(candidate.id());
            }
        }
        self.timeline
            .push(format!("when sync_bus_grants for ready={ready:?}"));
    }

    /// 读取磁盘持久化的信任账本（不存在时返回空账本）。
    pub fn load_ledger(&self) -> TrustLedger {
        let path = self.ledger_path();
        if !path.exists() {
            return TrustLedger::new();
        }
        let raw = fs::read_to_string(&path).expect("读取 trust-ledger.toml 失败");
        TrustLedger::from_toml(&raw).expect("解析 trust-ledger.toml 失败")
    }

    fn save_ledger(&self, ledger: &TrustLedger) {
        let text = ledger.to_toml().expect("序列化 trust-ledger.toml 失败");
        let tmp = self.data_dir.join("trust-ledger.toml.tmp");
        fs::write(&tmp, text).expect("写入临时信任账本失败");
        fs::rename(&tmp, self.ledger_path()).expect("原子替换 trust-ledger.toml 失败");
    }

    fn build_candidates(&self, scan: &ScanReport) -> Vec<Candidate> {
        scan.plugins
            .iter()
            .map(|dir| {
                let sha256 = digest_dir(&dir.path, &dir.manifest)
                    .expect("已通过 Stage 0 扫描的目录在 Stage 1 计算摘要失败");
                let dir_name = dir
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                let source = self
                    .dir_sources
                    .get(dir_name)
                    .cloned()
                    .unwrap_or_else(|| dir.manifest.repository.clone());
                Candidate {
                    manifest: dir.manifest.clone(),
                    sha256,
                    source,
                }
            })
            .collect()
    }

    fn build_diagnostic_snapshot(&self, reason: &str) -> DiagnosticSnapshot {
        let (last_scanned_plugins, last_scan_failures, last_gate_outcomes) =
            if let Some(boot) = &self.last_boot {
                let scanned = boot
                    .scan
                    .plugins
                    .iter()
                    .map(|p| format!("{} ({})", p.manifest.id, p.path.display()))
                    .collect();
                let failures = boot
                    .scan
                    .failures
                    .iter()
                    .map(|(path, err)| format!("{}: {err}", path.display()))
                    .collect();
                let outcomes = boot
                    .gate
                    .entries
                    .iter()
                    .map(|e| (e.id.clone(), format!("{:?}", e.outcome)))
                    .collect();
                (scanned, failures, outcomes)
            } else {
                (Vec::new(), Vec::new(), BTreeMap::new())
            };

        let mut active_bus_routes = BTreeMap::new();
        for slot in Slot::ALL {
            if let Some(route) = self.bus.active(slot) {
                active_bus_routes.insert(
                    slot.as_str().to_string(),
                    format!(
                        "{} (gen={}, instantiated={})",
                        route.plugin_id, route.generation, route.instantiated
                    ),
                );
            }
        }

        DiagnosticSnapshot {
            scenario_id: self.scenario_id.clone(),
            preserve_reason: reason.to_string(),
            host_version: self.host_version.to_string(),
            allow_dylib_plugins: self.host_policy.allow_dylib_plugins,
            active_plugins: self.active.iter().cloned().collect(),
            timeline: self.timeline.clone(),
            last_scanned_plugins,
            last_scan_failures,
            last_gate_outcomes,
            active_bus_routes,
        }
    }
}

impl Drop for E2eWorld {
    fn drop(&mut self) {
        let panicking = std::thread::panicking();
        if let Some((reason, output_root)) = self.artifact_policy.should_preserve(panicking) {
            let snapshot = self.build_diagnostic_snapshot(reason);
            match persist_workspace_artifact(&output_root, self.temp_dir.path(), &snapshot) {
                Ok(saved_dir) => {
                    eprintln!(
                        "[zenpie-e2e] preserved diagnostics for {} ({reason}): {}",
                        self.scenario_id,
                        saved_dir.display()
                    );
                }
                Err(err) => {
                    eprintln!(
                        "[zenpie-e2e] failed to preserve diagnostics for {}: {err}",
                        self.scenario_id
                    );
                }
            }
        }
    }
}

// -------------------- 能力总线进程内模拟处理器与并发栅栏 --------------------

type AsyncInvokeFn = dyn Fn(CallContext, String, Vec<u8>) -> BoxFuture<'static, Result<Vec<u8>, BusError>>
    + Send
    + Sync;

struct ClosureSlotHandler(Box<AsyncInvokeFn>);

impl fmt::Debug for ClosureSlotHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ClosureSlotHandler").finish_non_exhaustive()
    }
}

impl SlotHandler for ClosureSlotHandler {
    fn invoke<'a>(
        &'a self,
        ctx: &'a CallContext,
        method: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
        (self.0)(ctx.clone(), method.to_string(), payload.to_vec())
    }
}

/// 将异步闭包包装为 [`SlotHandler`]。
pub fn fn_handler<F, Fut>(f: F) -> Arc<dyn SlotHandler>
where
    F: Fn(CallContext, String, Vec<u8>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<u8>, BusError>> + Send + 'static,
{
    Arc::new(ClosureSlotHandler(Box::new(move |ctx, method, payload| {
        Box::pin(f(ctx, method, payload))
    })))
}

/// 构造返回 `"<tag>:<method>:<payload>"` 并累加调用计数的回显处理器。
pub fn echo_handler(tag: impl Into<String>, calls: Arc<AtomicUsize>) -> Arc<dyn SlotHandler> {
    let tag = tag.into();
    fn_handler(move |_ctx, method, payload| {
        let tag = tag.clone();
        calls.fetch_add(1, Ordering::SeqCst);
        async move {
            let body = String::from_utf8_lossy(&payload);
            Ok(format!("{tag}:{method}:{body}").into_bytes())
        }
    })
}

/// 构造将当前 `CallContext` 原样转发到下一槽位 `next_slot` 的链式处理器。
pub fn chain_handler(bus: Arc<SlotBus>, next_slot: Slot) -> Arc<dyn SlotHandler> {
    fn_handler(move |ctx, method, payload| {
        let bus = Arc::clone(&bus);
        async move { bus.invoke(&ctx, next_slot, &method, &payload).await }
    })
}

/// 将总线调用结果解析为 UTF-8 字符串（要求调用成功）。
pub fn utf8_body(res: Result<Vec<u8>, BusError>) -> String {
    let bytes = res.expect("预期总线调用成功，实际返回错误");
    String::from_utf8(bytes).expect("响应载荷应为合法 UTF-8")
}

/// 零 `sleep` 确定性并发同步栅栏：基于 `watch` 状态通道，彻底消除通知先后竞态。
#[derive(Debug)]
pub struct GateLatch {
    entered_tx: watch::Sender<usize>,
    release_tx: watch::Sender<bool>,
}

impl Default for GateLatch {
    fn default() -> Self {
        Self::new()
    }
}

impl GateLatch {
    /// 创建新栅栏。
    pub fn new() -> Self {
        let (entered_tx, _) = watch::channel(0usize);
        let (release_tx, _) = watch::channel(false);
        Self {
            entered_tx,
            release_tx,
        }
    }

    /// 被测协程调用：原子递增已到达计数，然后挂起直到外部调用 [`Self::release_all`]。
    pub async fn enter_and_wait(&self) {
        let mut release_rx = self.release_tx.subscribe();
        self.entered_tx.send_modify(|count| *count += 1);
        let _ = release_rx.wait_for(|released| *released).await;
    }

    /// 等待至少 1 个被测协程进入栅栏（即使协程先进入也不会丢信号）。
    pub async fn wait_entered(&self) {
        self.wait_entered_count(1).await;
    }

    /// 等待至少 `expected` 个被测协程进入栅栏。
    pub async fn wait_entered_count(&self, expected: usize) {
        let mut entered_rx = self.entered_tx.subscribe();
        let _ = entered_rx.wait_for(|&count| count >= expected).await;
    }

    /// 放行所有当前与后续停在栅栏上的协程。
    pub fn release_all(&self) {
        self.release_tx.send_replace(true);
    }
}
