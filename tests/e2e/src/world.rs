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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootOutcome {
    pub scan: ScanReport,
    pub candidates: Vec<Candidate>,
    pub ledger: TrustLedger,
    pub gate: GateReport,
}

impl BootOutcome {
    pub fn sha256_of(&self, plugin_id: &str) -> Option<&str> {
        self.candidates
            .iter()
            .find(|c| c.id() == plugin_id)
            .map(|c| c.sha256.as_str())
    }

    pub fn outcome_of(&self, plugin_id: &str) -> Option<&GateOutcome> {
        self.gate.outcome(plugin_id)
    }

    pub fn ready_ids(&self) -> Vec<&str> {
        self.gate.ready_ids().collect()
    }
}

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
    dir_sources: BTreeMap<String, String>,
    bus: Arc<SlotBus>,
    artifact_policy: ArtifactPolicy,
    timeline: Vec<String>,
    last_boot: Option<BootOutcome>,
}

impl E2eWorld {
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

    pub fn root(&self) -> &Path {
        self.temp_dir.path()
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn ledger_path(&self) -> PathBuf {
        self.data_dir.join("trust-ledger.toml")
    }

    pub fn bus(&self) -> &Arc<SlotBus> {
        &self.bus
    }

    pub fn set_artifact_policy(&mut self, policy: ArtifactPolicy) {
        self.artifact_policy = policy;
    }

    pub fn given_host_version(&mut self, version: Version) {
        self.timeline
            .push(format!("given host_version = {version}"));
        self.host_version = version;
    }

    pub fn given_host_policy(&mut self, policy: HostPolicy) {
        self.timeline.push(format!(
            "given host_policy.allow_dylib_plugins = {}",
            policy.allow_dylib_plugins
        ));
        self.host_policy = policy;
    }

    pub fn given_bus_max_hops(&mut self, max_hops: usize) {
        self.timeline
            .push(format!("given bus max_hops = {max_hops}"));
        self.bus = Arc::new(SlotBus::with_max_hops(max_hops));
    }

    pub fn given_plugin(&mut self, spec: PluginSpec) -> PathBuf {
        let dir_name = spec.id.clone();
        self.given_plugin_in_dir(&dir_name, spec)
    }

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

    pub fn given_active(&mut self, ids: &[&str]) {
        self.active = ids.iter().map(|s| (*s).to_string()).collect();
        self.timeline
            .push(format!("given active = {:?}", self.active));
    }

    pub fn given_trusted(&mut self, ids: &[&str]) {
        for id in ids {
            self.when_confirm_trust(id);
        }
    }

    pub fn when_enable(&mut self, plugin_id: &str) {
        self.active.insert(plugin_id.to_string());
        self.timeline.push(format!("when enable `{plugin_id}`"));
    }

    pub fn when_disable(&mut self, plugin_id: &str) {
        self.active.remove(plugin_id);
        self.timeline.push(format!("when disable `{plugin_id}`"));
    }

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

pub fn fn_handler<F, Fut>(f: F) -> Arc<dyn SlotHandler>
where
    F: Fn(CallContext, String, Vec<u8>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<u8>, BusError>> + Send + 'static,
{
    Arc::new(ClosureSlotHandler(Box::new(move |ctx, method, payload| {
        Box::pin(f(ctx, method, payload))
    })))
}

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

pub fn chain_handler(bus: Arc<SlotBus>, next_slot: Slot) -> Arc<dyn SlotHandler> {
    fn_handler(move |ctx, method, payload| {
        let bus = Arc::clone(&bus);
        async move { bus.invoke(&ctx, next_slot, &method, &payload).await }
    })
}

pub fn utf8_body(res: Result<Vec<u8>, BusError>) -> String {
    let bytes = res.expect("预期总线调用成功，实际返回错误");
    String::from_utf8(bytes).expect("响应载荷应为合法 UTF-8")
}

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
    pub fn new() -> Self {
        let (entered_tx, _) = watch::channel(0usize);
        let (release_tx, _) = watch::channel(false);
        Self {
            entered_tx,
            release_tx,
        }
    }

    pub async fn enter_and_wait(&self) {
        let mut release_rx = self.release_tx.subscribe();
        self.entered_tx.send_modify(|count| *count += 1);
        let _ = release_rx.wait_for(|released| *released).await;
    }

    pub async fn wait_entered(&self) {
        self.wait_entered_count(1).await;
    }

    pub async fn wait_entered_count(&self, expected: usize) {
        let mut entered_rx = self.entered_tx.subscribe();
        let _ = entered_rx.wait_for(|&count| count >= expected).await;
    }

    pub fn release_all(&self) {
        self.release_tx.send_replace(true);
    }
}
