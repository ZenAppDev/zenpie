use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::PluginError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zenpie_abi::core as abi;
use zenpie_decl::{DeclNode, MAX_DEPTH, MAX_NODES, PageLayout, validate_layout, validate_tree};

pub const EXCLUSIVE_SLOTS: &[&str] = &["router", "protocol", "mcp", "skills"];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCapabilitiesSpec {
    #[serde(default)]
    pub http_allow_hosts: Vec<String>,
    #[serde(default)]
    pub storage: bool,
    #[serde(default)]
    pub use_slots: Vec<String>,
    #[serde(default)]
    pub agent_paths: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordedHttpRequest {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FakeHttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl FakeHttpResponse {
    pub fn ok_json(body: &Value) -> Self {
        let mut headers = BTreeMap::new();
        headers.insert("content-type".into(), "application/json".into());
        Self {
            status: 200,
            headers,
            body: serde_json::to_vec(body).unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone)]
struct FakeBodyState {
    chunks: Vec<Vec<u8>>,
    cursor: usize,
    closed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FakeKeyEntry {
    pub id: u64,
    pub secret: String,
    pub healthy: bool,
    pub last_status: Option<u16>,
}

#[derive(Debug, Default)]
pub struct FakeHost {
    capabilities: PluginCapabilitiesSpec,
    http_stubs: BTreeMap<String, FakeHttpResponse>,
    recorded_http: Vec<RecordedHttpRequest>,
    kv: BTreeMap<String, Vec<u8>>,
    slot_stubs: BTreeMap<(String, String), Value>,
    exclusive_occupants: BTreeMap<String, String>,
    agent_files: BTreeMap<String, String>,
    next_body_id: u64,
    bodies: BTreeMap<u64, FakeBodyState>,
    keypools: BTreeMap<String, Vec<FakeKeyEntry>>,
}

impl FakeHost {
    pub fn new(capabilities: PluginCapabilitiesSpec) -> Self {
        Self {
            capabilities,
            next_body_id: 1,
            ..Self::default()
        }
    }

    pub fn stub_http(&mut self, url: impl Into<String>, response: FakeHttpResponse) {
        self.http_stubs.insert(url.into(), response);
    }

    pub fn stub_slot(
        &mut self,
        slot: impl Into<String>,
        method: impl Into<String>,
        response: Value,
    ) {
        self.slot_stubs
            .insert((slot.into(), method.into()), response);
    }

    pub fn stub_agent_file(&mut self, path: impl Into<String>, content: impl Into<String>) {
        self.agent_files.insert(path.into(), content.into());
    }

    pub fn add_pool_key(&mut self, pool: impl Into<String>, id: u64, secret: impl Into<String>) {
        self.keypools
            .entry(pool.into())
            .or_default()
            .push(FakeKeyEntry {
                id,
                secret: secret.into(),
                healthy: true,
                last_status: None,
            });
    }

    pub fn recorded_http(&self) -> &[RecordedHttpRequest] {
        &self.recorded_http
    }

    pub fn http_fetch(
        &mut self,
        method: &str,
        url: &str,
        headers: BTreeMap<String, String>,
        body: Vec<u8>,
    ) -> Result<FakeHttpResponse, PluginError> {
        let host = extract_host(url)
            .ok_or_else(|| PluginError::invalid_input(format!("invalid url: {url}")))?;
        if !self
            .capabilities
            .http_allow_hosts
            .iter()
            .any(|pattern| host_matches(pattern, &host))
        {
            return Err(PluginError::new(
                "capability-denied",
                format!("http host `{host}` not in http_allow_hosts"),
            ));
        }
        self.recorded_http.push(RecordedHttpRequest {
            method: method.to_uppercase(),
            url: url.to_string(),
            headers,
            body,
        });
        if let Some(resp) = self.http_stubs.get(url) {
            return Ok(resp.clone());
        }
        Ok(FakeHttpResponse::ok_json(&json!({ "ok": true })))
    }

    pub fn kv_get(&self, key: &str) -> Result<Option<Vec<u8>>, PluginError> {
        if !self.capabilities.storage {
            return Err(PluginError::new(
                "capability-denied",
                "storage capability not declared",
            ));
        }
        Ok(self.kv.get(key).cloned())
    }

    pub fn kv_set(&mut self, key: impl Into<String>, value: Vec<u8>) -> Result<(), PluginError> {
        if !self.capabilities.storage {
            return Err(PluginError::new(
                "capability-denied",
                "storage capability not declared",
            ));
        }
        self.kv.insert(key.into(), value);
        Ok(())
    }

    pub fn call_slot(
        &self,
        slot: &str,
        method: &str,
        payload: Value,
    ) -> Result<Value, PluginError> {
        if !self.capabilities.use_slots.iter().any(|s| s == slot) {
            return Err(PluginError::new(
                "capability-denied",
                format!("slot `{slot}` not declared in use_slots"),
            ));
        }
        if let Some(resp) = self.slot_stubs.get(&(slot.to_string(), method.to_string())) {
            return Ok(resp.clone());
        }
        Ok(json!({ "slot": slot, "method": method, "echo": payload }))
    }

    pub fn read_agent_path(&self, path: &str) -> Result<Option<String>, PluginError> {
        if !self.capabilities.agent_paths.iter().any(|p| p == path) {
            return Err(PluginError::new(
                "capability-denied",
                format!("agent path `{path}` not declared in agent_paths"),
            ));
        }
        Ok(self.agent_files.get(path).cloned())
    }

    pub fn activate_slot(&mut self, slot: &str, plugin_id: &str) -> Result<(), PluginError> {
        if EXCLUSIVE_SLOTS.contains(&slot) {
            if let Some(existing) = self.exclusive_occupants.get(slot)
                && existing != plugin_id
            {
                return Err(PluginError::new(
                    "slot-conflict",
                    format!(
                        "exclusive slot `{slot}` already occupied by `{existing}`, cannot activate `{plugin_id}`"
                    ),
                ));
            }
            self.exclusive_occupants
                .insert(slot.to_string(), plugin_id.to_string());
        }
        Ok(())
    }

    pub fn switch_exclusive_slot(
        &mut self,
        slot: &str,
        plugin_id: &str,
    ) -> Result<Option<String>, PluginError> {
        if !EXCLUSIVE_SLOTS.contains(&slot) {
            return Err(PluginError::invalid_input(format!(
                "`{slot}` is not an exclusive slot"
            )));
        }
        let previous = self
            .exclusive_occupants
            .insert(slot.to_string(), plugin_id.to_string());
        Ok(previous)
    }

    pub fn exclusive_occupant(&self, slot: &str) -> Option<&str> {
        self.exclusive_occupants.get(slot).map(String::as_str)
    }

    pub fn open_body(&mut self, chunks: Vec<Vec<u8>>) -> u64 {
        let id = self.next_body_id;
        self.next_body_id += 1;
        self.bodies.insert(
            id,
            FakeBodyState {
                chunks,
                cursor: 0,
                closed: false,
            },
        );
        id
    }

    pub fn read_body_chunk(&mut self, handle: u64) -> Result<Option<Vec<u8>>, PluginError> {
        let Some(state) = self.bodies.get_mut(&handle) else {
            return Err(PluginError::invalid_input(format!(
                "unknown body handle {handle}"
            )));
        };
        if state.closed {
            return Err(PluginError::invalid_input(format!(
                "body handle {handle} already closed"
            )));
        }
        if state.cursor >= state.chunks.len() {
            return Ok(None);
        }
        let chunk = state.chunks[state.cursor].clone();
        state.cursor += 1;
        Ok(Some(chunk))
    }

    pub fn close_body(&mut self, handle: u64) -> Result<(), PluginError> {
        let Some(state) = self.bodies.get_mut(&handle) else {
            return Err(PluginError::invalid_input(format!(
                "unknown body handle {handle}"
            )));
        };
        state.closed = true;
        Ok(())
    }

    pub fn leaked_body_handles(&self) -> Vec<u64> {
        self.bodies
            .iter()
            .filter_map(|(id, st)| (!st.closed).then_some(*id))
            .collect()
    }

    pub fn acquire_key(&self, pool: &str) -> Result<FakeKeyEntry, PluginError> {
        let keys = self
            .keypools
            .get(pool)
            .ok_or_else(|| PluginError::new("quota-exhausted", format!("pool `{pool}` empty")))?;
        keys.iter().find(|k| k.healthy).cloned().ok_or_else(|| {
            PluginError::quota_exhausted(format!("pool `{pool}` exhausted"), Some(1000))
        })
    }

    pub fn report_key_outcome(&mut self, pool: &str, key_id: u64, status_code: u16) {
        if let Some(keys) = self.keypools.get_mut(pool)
            && let Some(entry) = keys.iter_mut().find(|k| k.id == key_id)
        {
            entry.last_status = Some(status_code);
            if status_code == 429 || status_code == 401 {
                entry.healthy = false;
            }
        }
    }

    pub fn invoke_fenced<F, T>(&self, f: F) -> Result<T, PluginError>
    where
        F: FnOnce() -> Result<T, PluginError>,
    {
        match catch_unwind(AssertUnwindSafe(f)) {
            Ok(inner) => inner,
            Err(payload) => {
                let msg = payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "plugin trapped".to_string());
                Err(PluginError::internal(format!("trapped: {msg}")))
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ManifestCheckInput {
    pub id: String,
    pub version: String,
    pub abi_version: String,
    pub decl_version: String,
    pub slots: Vec<String>,
    pub worlds: Vec<String>,
    pub capabilities: PluginCapabilitiesSpec,
    pub decl_layout: PageLayout,
    pub decl_nodes: Vec<DeclNode>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConformanceReport {
    pub checks: Vec<CheckResult>,
    pub decl_snapshot_json: Option<String>,
}

impl ConformanceReport {
    pub fn all_passed(&self) -> bool {
        !self.checks.is_empty() && self.checks.iter().all(|c| c.passed)
    }

    pub fn failed_checks(&self) -> Vec<&CheckResult> {
        self.checks.iter().filter(|c| !c.passed).collect()
    }
}

#[derive(Debug, Default)]
pub struct ConformanceSuite;

impl ConformanceSuite {
    pub fn run(input: &ManifestCheckInput) -> ConformanceReport {
        let mut checks = Vec::with_capacity(7);

        checks.push(Self::check_manifest_consistency(input));

        checks.push(Self::check_capability_denied_isolation(input));

        checks.push(Self::check_exclusive_slot_mutex(input));

        checks.push(Self::check_trap_and_panic_fence(input));

        checks.push(Self::check_body_handle_zero_leak(input));

        let (decl_check, decl_snapshot_json) = Self::check_dump_decl_limits(input);
        checks.push(decl_check);

        checks.push(Self::check_decl_forward_compat());

        ConformanceReport {
            checks,
            decl_snapshot_json,
        }
    }

    fn check_manifest_consistency(input: &ManifestCheckInput) -> CheckResult {
        let mut issues = Vec::new();
        if input.id.trim().is_empty() {
            issues.push("empty plugin id".to_string());
        }
        let generation = abi::GENERATIONS.iter().find(|g| g.abi == input.abi_version);
        if generation.is_none() {
            issues.push(format!(
                "abi_version `{}` is not supported (expected one of {:?})",
                input.abi_version,
                abi::GENERATIONS.iter().map(|g| g.abi).collect::<Vec<_>>()
            ));
        }
        if input.slots.is_empty() {
            issues.push("plugin declares no slots".to_string());
        }
        let world_set: BTreeSet<&str> = input.worlds.iter().map(String::as_str).collect();
        for slot in &input.slots {
            match abi::world_for_slot(slot) {
                Some(expected_world) => {
                    if !world_set.contains(expected_world.name) {
                        issues.push(format!(
                            "slot `{slot}` requires world `{}`, found {:?}",
                            expected_world.name, input.worlds
                        ));
                    }
                    if let Some(abi_gen) = generation
                        && !abi::world_supported_in_generation(expected_world.name, abi_gen)
                    {
                        issues.push(format!(
                            "slot `{slot}` (world `{}`) is not supported by abi_version `{}`",
                            expected_world.name, abi_gen.abi
                        ));
                    }
                }
                None => issues.push(format!("unknown slot `{slot}`")),
            }
        }
        if issues.is_empty() {
            CheckResult {
                name: "manifest_consistency".into(),
                passed: true,
                detail: format!(
                    "id={} abi={} slots={:?} worlds={:?}",
                    input.id, input.abi_version, input.slots, input.worlds
                ),
            }
        } else {
            CheckResult {
                name: "manifest_consistency".into(),
                passed: false,
                detail: issues.join("; "),
            }
        }
    }

    fn check_capability_denied_isolation(input: &ManifestCheckInput) -> CheckResult {
        let mut host = FakeHost::new(input.capabilities.clone());
        let mut failures = Vec::new();

        let forbidden_url = "https://unlisted.invalid.zenpie.test/secret";
        match host.http_fetch("GET", forbidden_url, BTreeMap::new(), Vec::new()) {
            Err(e) if e.code == "capability-denied" => {}
            other => failures.push(format!("http bypass: {other:?}")),
        }

        if !input.capabilities.storage {
            match host.kv_get("probe") {
                Err(e) if e.code == "capability-denied" => {}
                other => failures.push(format!("storage bypass: {other:?}")),
            }
        }

        match host.call_slot("undeclared-slot-sentinel", "ping", json!({})) {
            Err(e) if e.code == "capability-denied" => {}
            other => failures.push(format!("slot bypass: {other:?}")),
        }

        match host.read_agent_path("/etc/shadow") {
            Err(e) if e.code == "capability-denied" => {}
            other => failures.push(format!("agent_path bypass: {other:?}")),
        }

        if failures.is_empty() {
            CheckResult {
                name: "capability_denied_isolation".into(),
                passed: true,
                detail: "all undeclared http/storage/slot/agent_path probes denied".into(),
            }
        } else {
            CheckResult {
                name: "capability_denied_isolation".into(),
                passed: false,
                detail: failures.join("; "),
            }
        }
    }

    fn check_exclusive_slot_mutex(input: &ManifestCheckInput) -> CheckResult {
        let mut host = FakeHost::new(input.capabilities.clone());
        let slot_to_test = input
            .slots
            .iter()
            .find(|s| EXCLUSIVE_SLOTS.contains(&s.as_str()))
            .map(String::as_str)
            .unwrap_or("router");

        let first = host.activate_slot(slot_to_test, &input.id);
        let second = host.activate_slot(slot_to_test, "rival-exclusive-plugin");
        let kept = host.exclusive_occupant(slot_to_test) == Some(input.id.as_str());

        if first.is_ok() && matches!(second, Err(ref e) if e.code == "slot-conflict") && kept {
            CheckResult {
                name: "exclusive_slot_mutex".into(),
                passed: true,
                detail: format!("slot `{slot_to_test}` rejected rival occupant with slot-conflict"),
            }
        } else {
            CheckResult {
                name: "exclusive_slot_mutex".into(),
                passed: false,
                detail: format!("first={first:?} second={second:?} kept={kept}"),
            }
        }
    }

    fn check_trap_and_panic_fence(input: &ManifestCheckInput) -> CheckResult {
        let host = FakeHost::new(input.capabilities.clone());
        let trapped: Result<(), PluginError> = host.invoke_fenced(|| {
            panic!("simulated guest trap");
        });
        let after = host.invoke_fenced(|| Ok(42usize));

        if matches!(trapped, Err(ref e) if e.code == "internal" && e.message.contains("simulated guest trap"))
            && matches!(after, Ok(42))
        {
            CheckResult {
                name: "trap_and_panic_fence".into(),
                passed: true,
                detail: "guest trap contained and host remained healthy".into(),
            }
        } else {
            CheckResult {
                name: "trap_and_panic_fence".into(),
                passed: false,
                detail: format!("trapped={trapped:?} after={after:?}"),
            }
        }
    }

    fn check_body_handle_zero_leak(input: &ManifestCheckInput) -> CheckResult {
        let mut host = FakeHost::new(input.capabilities.clone());
        let handle = host.open_body(vec![b"chunk-1".to_vec(), b"chunk-2".to_vec()]);
        let c1 = host.read_body_chunk(handle);
        let c2 = host.read_body_chunk(handle);
        let eof = host.read_body_chunk(handle);
        let leaked_before_close = host.leaked_body_handles();
        let closed = host.close_body(handle);
        let leaked_after_close = host.leaked_body_handles();

        if matches!(c1, Ok(Some(ref b)) if b == b"chunk-1")
            && matches!(c2, Ok(Some(ref b)) if b == b"chunk-2")
            && matches!(eof, Ok(None))
            && leaked_before_close == vec![handle]
            && closed.is_ok()
            && leaked_after_close.is_empty()
        {
            CheckResult {
                name: "body_handle_zero_leak".into(),
                passed: true,
                detail: "streamed body handle drained and closed with 0 leaks".into(),
            }
        } else {
            CheckResult {
                name: "body_handle_zero_leak".into(),
                passed: false,
                detail: format!(
                    "before={leaked_before_close:?} after={leaked_after_close:?} closed={closed:?}"
                ),
            }
        }
    }

    fn check_dump_decl_limits(input: &ManifestCheckInput) -> (CheckResult, Option<String>) {
        if let Err(e) = validate_layout(&input.decl_layout) {
            return (
                CheckResult {
                    name: "dump_decl_limits".into(),
                    passed: false,
                    detail: format!("invalid layout: {e}"),
                },
                None,
            );
        }
        let total_nodes: usize = input.decl_nodes.iter().map(DeclNode::node_count).sum();
        if total_nodes > MAX_NODES {
            return (
                CheckResult {
                    name: "dump_decl_limits".into(),
                    passed: false,
                    detail: format!("too many nodes: {total_nodes} > {MAX_NODES}"),
                },
                None,
            );
        }
        for node in &input.decl_nodes {
            if let Err(e) = validate_tree(node) {
                return (
                    CheckResult {
                        name: "dump_decl_limits".into(),
                        passed: false,
                        detail: format!("invalid decl tree: {e}"),
                    },
                    None,
                );
            }
        }
        let snapshot = json!({
            "plugin_id": input.id,
            "decl_version": input.decl_version,
            "layout": input.decl_layout,
            "nodes": input.decl_nodes,
            "limits": { "max_depth": MAX_DEPTH, "max_nodes": MAX_NODES },
        });
        match serde_json::to_string_pretty(&snapshot) {
            Ok(rendered) => (
                CheckResult {
                    name: "dump_decl_limits".into(),
                    passed: true,
                    detail: format!("validated {} top-level decl nodes", input.decl_nodes.len()),
                },
                Some(rendered),
            ),
            Err(e) => (
                CheckResult {
                    name: "dump_decl_limits".into(),
                    passed: false,
                    detail: format!("snapshot serialize error: {e}"),
                },
                None,
            ),
        }
    }

    fn check_decl_forward_compat() -> CheckResult {
        let payload = json!([
            {
                "type": "key_value",
                "label": "Status",
                "value": "Known sibling remains intact"
            },
            {
                "type": "future_timeline_widget",
                "version": "1.2",
                "payload": { "bins": [1, 2, 3] }
            }
        ]);
        match serde_json::from_value::<Vec<DeclNode>>(payload) {
            Ok(nodes) => {
                let first_known = matches!(nodes.first(), Some(DeclNode::KeyValue { .. }));
                let second_unknown = matches!(nodes.get(1), Some(DeclNode::Unknown));
                let tree_ok = nodes.iter().all(|n| validate_tree(n).is_ok());
                if first_known && second_unknown && tree_ok {
                    CheckResult {
                        name: "decl_forward_compat".into(),
                        passed: true,
                        detail: "1.x unknown node degraded to DeclNode::Unknown without breaking siblings"
                            .into(),
                    }
                } else {
                    CheckResult {
                        name: "decl_forward_compat".into(),
                        passed: false,
                        detail: format!(
                            "first_known={first_known} second_unknown={second_unknown} tree_ok={tree_ok}"
                        ),
                    }
                }
            }
            Err(e) => CheckResult {
                name: "decl_forward_compat".into(),
                passed: false,
                detail: format!("failed to deserialize 1.x forward-compat decl tree: {e}"),
            },
        }
    }
}

fn extract_host(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    if host_port.starts_with('[') {
        host_port
            .split(']')
            .next()
            .map(|s| s.trim_start_matches('[').to_lowercase())
    } else {
        let host = host_port.split(':').next()?;
        (!host.is_empty()).then(|| host.to_lowercase())
    }
}

fn host_matches(pattern: &str, host: &str) -> bool {
    let p = pattern.trim().to_lowercase();
    let h = host.trim().to_lowercase();
    if let Some(suffix) = p.strip_prefix("*.") {
        h == suffix || h.ends_with(&format!(".{suffix}"))
    } else {
        p == h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_input() -> ManifestCheckInput {
        ManifestCheckInput {
            id: "provider-demo".into(),
            version: "1.0.0".into(),
            abi_version: abi::ABI_VERSION.into(),
            decl_version: "1.0".into(),
            slots: vec!["provider".into()],
            worlds: vec!["provider-plugin".into()],
            capabilities: PluginCapabilitiesSpec {
                http_allow_hosts: vec!["api.openai.com".into(), "*.example.com".into()],
                storage: false,
                use_slots: vec!["observer".into()],
                agent_paths: vec![],
            },
            decl_layout: PageLayout::FormSettings,
            decl_nodes: vec![DeclNode::Section {
                title: "Demo Provider Settings".into(),
                children: vec![
                    DeclNode::KeyValue {
                        label: "Endpoint".into(),
                        value: "https://api.openai.com".into(),
                    },
                    DeclNode::Meter {
                        label: "健康度".into(),
                        value: 0.95,
                    },
                ],
            }],
        }
    }

    #[test]
    fn conformance_suite_passes_all_seven_checks() {
        let report = ConformanceSuite::run(&sample_input());
        assert_eq!(report.checks.len(), 7);
        assert!(
            report.all_passed(),
            "failed checks: {:?}",
            report.failed_checks()
        );
        let snap = report.decl_snapshot_json.expect("decl snapshot");
        assert!(snap.contains("provider-demo"));
        assert!(snap.contains("Demo Provider Settings"));
    }

    #[test]
    fn conformance_suite_catches_world_mismatch_and_deep_decl_tree() {
        let mut bad = sample_input();
        bad.worlds = vec!["router-plugin".into()];
        let mut nested = DeclNode::KeyValue {
            label: "leaf".into(),
            value: "deep".into(),
        };
        for i in 0..=MAX_DEPTH {
            nested = DeclNode::Section {
                title: format!("level-{i}"),
                children: vec![nested],
            };
        }
        bad.decl_nodes = vec![nested];

        let report = ConformanceSuite::run(&bad);
        assert!(!report.all_passed());
        let failed: Vec<&str> = report
            .failed_checks()
            .into_iter()
            .map(|c| c.name.as_str())
            .collect();
        assert!(failed.contains(&"manifest_consistency"));
        assert!(failed.contains(&"dump_decl_limits"));
    }

    #[test]
    fn fake_host_enforces_wildcard_http_and_keypool_backoff() {
        let mut host = FakeHost::new(PluginCapabilitiesSpec {
            http_allow_hosts: vec!["*.openai.com".into()],
            storage: true,
            use_slots: vec!["router".into()],
            agent_paths: vec!["~/.claude/settings.json".into()],
        });
        host.add_pool_key("default", 1, "sk-one");
        host.add_pool_key("default", 2, "sk-two");

        assert!(
            host.http_fetch(
                "POST",
                "https://api.openai.com/v1/chat",
                BTreeMap::new(),
                vec![]
            )
            .is_ok()
        );
        assert_eq!(host.recorded_http().len(), 1);
        assert_eq!(
            host.http_fetch("GET", "https://evil.org/steal", BTreeMap::new(), vec![])
                .expect_err("denied")
                .code,
            "capability-denied"
        );

        let k1 = host.acquire_key("default").expect("k1");
        assert_eq!(k1.id, 1);
        host.report_key_outcome("default", 1, 429);
        let k2 = host.acquire_key("default").expect("k2");
        assert_eq!(k2.id, 2);
        host.report_key_outcome("default", 2, 401);
        assert_eq!(
            host.acquire_key("default").expect_err("exhausted").code,
            "quota-exhausted"
        );
    }

    #[test]
    fn fake_host_enforces_protocol_exclusive_slot_mutex() {
        let mut host = FakeHost::new(PluginCapabilitiesSpec::default());
        host.activate_slot("protocol", "protocol-bridge")
            .expect("first protocol plugin activates");
        assert_eq!(host.exclusive_occupant("protocol"), Some("protocol-bridge"));
        let err = host
            .activate_slot("protocol", "protocol-alt")
            .expect_err("rival protocol plugin must conflict");
        assert_eq!(err.code, "slot-conflict");
        let prev = host
            .switch_exclusive_slot("protocol", "protocol-alt")
            .expect("atomic switch");
        assert_eq!(prev.as_deref(), Some("protocol-bridge"));
        assert_eq!(host.exclusive_occupant("protocol"), Some("protocol-alt"));
    }
}
