//! 插件一致性测试套件：`FakeHost`、越权与基数冲突检测、`BodyHandle` 零泄漏验证、
//! Trap/Panic 围栏与 `dump_decl` 声明式快照一致性（03-plugin-abi.md 的「合规测试套件」一节；`E2E-PLUGIN-001` 见 tests/e2e/tests/conformance_plugin.rs）。

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::PluginError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zenpie_abi::core as abi;
use zenpie_decl::{DeclNode, MAX_DEPTH, MAX_NODES, PageLayout, validate_layout, validate_tree};

/// 独占槽位列表（01-architecture.md 的「槽位：核心组件与扩展插件」一节、12-protocol-translation.md：全系统最多 1 个激活实例）。
pub const EXCLUSIVE_SLOTS: &[&str] = &["router", "protocol", "mcp", "skills"];

/// 插件在测试中声明的最小权限集合，对齐 `plugin.toml` 的 `[capabilities]`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCapabilitiesSpec {
    /// 允许出站访问的主机白名单（支持精确域名与 `*.example.com` 前缀通配）。
    #[serde(default)]
    pub http_allow_hosts: Vec<String>,
    /// 是否允许读写插件私有 KV 存储。
    #[serde(default)]
    pub storage: bool,
    /// 允许经能力总线调用的其他槽位名称。
    #[serde(default)]
    pub use_slots: Vec<String>,
    /// 允许读取的本机 Agent 配置路径白名单（仅 `agent.*` 插件）。
    #[serde(default)]
    pub agent_paths: Vec<String>,
}

/// `FakeHost` 记录到的出站 HTTP 请求。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordedHttpRequest {
    /// HTTP 方法（大写）。
    pub method: String,
    /// 目标 URL。
    pub url: String,
    /// 请求头。
    pub headers: BTreeMap<String, String>,
    /// 请求体字节。
    pub body: Vec<u8>,
}

/// `FakeHost` 对出站 HTTP 请求的桩响应。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FakeHttpResponse {
    /// HTTP 状态码。
    pub status: u16,
    /// 响应头。
    pub headers: BTreeMap<String, String>,
    /// 响应体字节。
    pub body: Vec<u8>,
}

impl FakeHttpResponse {
    /// 构造 `200 OK` JSON 响应。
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

/// 模拟的流式 `BodyHandle` 内部状态。
#[derive(Debug, Clone)]
struct FakeBodyState {
    chunks: Vec<Vec<u8>>,
    cursor: usize,
    closed: bool,
}

/// 模拟的 `KeyPool` 条目状态。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FakeKeyEntry {
    /// 凭据 ID。
    pub id: u64,
    /// 凭据密文。
    pub secret: String,
    /// 是否处于健康可用状态（遇到 429/401 会进入冷却或失效）。
    pub healthy: bool,
    /// 最近上报的状态码。
    pub last_status: Option<u16>,
}

/// 供插件作者在离线单元测试中复现宿主沙箱约束的确定性假宿主。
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
    /// 按指定能力声明构造 `FakeHost`。
    pub fn new(capabilities: PluginCapabilitiesSpec) -> Self {
        Self {
            capabilities,
            next_body_id: 1,
            ..Self::default()
        }
    }

    /// 预置某个 URL 前缀对应的桩 HTTP 响应。
    pub fn stub_http(&mut self, url: impl Into<String>, response: FakeHttpResponse) {
        self.http_stubs.insert(url.into(), response);
    }

    /// 预置某槽位某方法的桩返回。
    pub fn stub_slot(
        &mut self,
        slot: impl Into<String>,
        method: impl Into<String>,
        response: Value,
    ) {
        self.slot_stubs
            .insert((slot.into(), method.into()), response);
    }

    /// 预置 Agent 配置文件内容。
    pub fn stub_agent_file(&mut self, path: impl Into<String>, content: impl Into<String>) {
        self.agent_files.insert(path.into(), content.into());
    }

    /// 预置模拟 `KeyPool` 凭据。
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

    /// 查看所有已放行的 HTTP 请求记录。
    pub fn recorded_http(&self) -> &[RecordedHttpRequest] {
        &self.recorded_http
    }

    /// 模拟宿主 `http.fetch`：严格校验 host 白名单，未声明返回 `capability-denied`。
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

    /// 模拟宿主 `kv.get`：未声明 `storage` 能力返回 `capability-denied`。
    pub fn kv_get(&self, key: &str) -> Result<Option<Vec<u8>>, PluginError> {
        if !self.capabilities.storage {
            return Err(PluginError::new(
                "capability-denied",
                "storage capability not declared",
            ));
        }
        Ok(self.kv.get(key).cloned())
    }

    /// 模拟宿主 `kv.set`：未声明 `storage` 能力返回 `capability-denied`。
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

    /// 模拟宿主能力总线跨槽位调用：未在 `use_slots` 中声明时返回 `capability-denied`。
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

    /// 模拟宿主受控读取本机 Agent 配置文件：超出 `agent_paths` 白名单时返回 `capability-denied`。
    pub fn read_agent_path(&self, path: &str) -> Result<Option<String>, PluginError> {
        if !self.capabilities.agent_paths.iter().any(|p| p == path) {
            return Err(PluginError::new(
                "capability-denied",
                format!("agent path `{path}` not declared in agent_paths"),
            ));
        }
        Ok(self.agent_files.get(path).cloned())
    }

    /// 在能力槽位总线上激活一个插件；若槽位为独占槽位且已有其他激活者则返回 `slot-conflict`。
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

    /// 原子切换独占槽位占据者（对应 `POST /api/v1/plugins/{id}/activate-exclusive`）。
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

    /// 查询独占槽位当前活跃插件 ID。
    pub fn exclusive_occupant(&self, slot: &str) -> Option<&str> {
        self.exclusive_occupants.get(slot).map(String::as_str)
    }

    /// 打开一个流式 `BodyHandle`，返回唯一句柄 ID。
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

    /// 读取下一段流式分片；读尽返回 `Ok(None)`。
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

    /// 显式关闭 `BodyHandle`，释放宿主侧流资源。
    pub fn close_body(&mut self, handle: u64) -> Result<(), PluginError> {
        let Some(state) = self.bodies.get_mut(&handle) else {
            return Err(PluginError::invalid_input(format!(
                "unknown body handle {handle}"
            )));
        };
        state.closed = true;
        Ok(())
    }

    /// 返回所有已打开但未关闭的泄漏 `BodyHandle` ID 列表。
    pub fn leaked_body_handles(&self) -> Vec<u64> {
        self.bodies
            .iter()
            .filter_map(|(id, st)| (!st.closed).then_some(*id))
            .collect()
    }

    /// 从模拟 `KeyPool` 借用一把健康凭据。
    pub fn acquire_key(&self, pool: &str) -> Result<FakeKeyEntry, PluginError> {
        let keys = self
            .keypools
            .get(pool)
            .ok_or_else(|| PluginError::new("quota-exhausted", format!("pool `{pool}` empty")))?;
        keys.iter().find(|k| k.healthy).cloned().ok_or_else(|| {
            PluginError::quota_exhausted(format!("pool `{pool}` exhausted"), Some(1000))
        })
    }

    /// 上报某把凭据的调用结果（`429` / `401` 将该凭据标为不健康）。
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

    /// 以 trap/panic 围栏执行插件逻辑，捕获 panic 并转为结构化 `PluginError` 而不拖垮宿主。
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

/// 一致性套件对插件清单与 UI 声明的输入描述。
#[derive(Debug, Clone, Default)]
pub struct ManifestCheckInput {
    /// 插件 ID。
    pub id: String,
    /// 插件 SemVer 版本号。
    pub version: String,
    /// 声明的 ABI 版本（如 `"1.0"`）。
    pub abi_version: String,
    /// 声明的 `zenpie-decl` 版本（如 `"1.0"`）。
    pub decl_version: String,
    /// 插件声明的槽位列表（如 `["provider"]` 或 `["router"]`）。
    pub slots: Vec<String>,
    /// 插件二进制 `zenpie:abi` 段声明的 worlds（如 `["provider-plugin"]`）。
    pub worlds: Vec<String>,
    /// 插件能力声明。
    pub capabilities: PluginCapabilitiesSpec,
    /// 插件 `dump_decl` 导出的页面模板。
    pub decl_layout: PageLayout,
    /// 插件 `dump_decl` 导出的声明式节点树。
    pub decl_nodes: Vec<DeclNode>,
}

/// 单项一致性检查结果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    /// 检查名称（固定英文标识）。
    pub name: String,
    /// 是否通过。
    pub passed: bool,
    /// 诊断信息或快照摘要。
    pub detail: String,
}

/// 一致性套件完整报告。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConformanceReport {
    /// 全部检查项结果。
    pub checks: Vec<CheckResult>,
    /// `dump_decl` 产出的确定性快照 JSON（便于版本间对比）。
    pub decl_snapshot_json: Option<String>,
}

impl ConformanceReport {
    /// 是否 7 项检查全部通过。
    pub fn all_passed(&self) -> bool {
        !self.checks.is_empty() && self.checks.iter().all(|c| c.passed)
    }

    /// 返回所有未通过的检查项。
    pub fn failed_checks(&self) -> Vec<&CheckResult> {
        self.checks.iter().filter(|c| !c.passed).collect()
    }
}

/// 插件 7 项核心一致性测试套件（`E2E-PLUGIN-001`）。
#[derive(Debug, Default)]
pub struct ConformanceSuite;

impl ConformanceSuite {
    /// 针对单个插件描述执行全部 7 项一致性校验。
    pub fn run(input: &ManifestCheckInput) -> ConformanceReport {
        let mut checks = Vec::with_capacity(7);

        // 1. manifest_consistency: ABI 版本与 slots/worlds 一致性
        checks.push(Self::check_manifest_consistency(input));

        // 2. capability_denied_isolation: 越权 HTTP / Storage / 跨槽位 / Agent 路径均返回 capability-denied
        checks.push(Self::check_capability_denied_isolation(input));

        // 3. exclusive_slot_mutex: 独占槽位互斥检测
        checks.push(Self::check_exclusive_slot_mutex(input));

        // 4. trap_and_panic_fence: Trap / Panic 围栏不拖垮宿主
        checks.push(Self::check_trap_and_panic_fence(input));

        // 5. body_handle_zero_leak: BodyHandle 零泄漏检测
        checks.push(Self::check_body_handle_zero_leak(input));

        // 6. dump_decl_limits: 声明式界面树深度/节点数校验与确定性快照
        let (decl_check, decl_snapshot_json) = Self::check_dump_decl_limits(input);
        checks.push(decl_check);

        // 7. decl_forward_compat: decl_version 1.x 未知节点降级为 DeclNode::Unknown 且不影响同级节点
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

        // 必然不在白名单里的未授权域名
        let forbidden_url = "https://unlisted.invalid.zenpie.test/secret";
        match host.http_fetch("GET", forbidden_url, BTreeMap::new(), Vec::new()) {
            Err(e) if e.code == "capability-denied" => {}
            other => failures.push(format!("http bypass: {other:?}")),
        }

        // 未声明 storage 时测试 KV 拒绝
        if !input.capabilities.storage {
            match host.kv_get("probe") {
                Err(e) if e.code == "capability-denied" => {}
                other => failures.push(format!("storage bypass: {other:?}")),
            }
        }

        // 未声明的跨槽位调用
        match host.call_slot("undeclared-slot-sentinel", "ping", json!({})) {
            Err(e) if e.code == "capability-denied" => {}
            other => failures.push(format!("slot bypass: {other:?}")),
        }

        // 未声明的敏感本机路径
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
        // 模拟 1.x 插件发送包含未知未来节点类型（`future_timeline_widget`）的声明树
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
