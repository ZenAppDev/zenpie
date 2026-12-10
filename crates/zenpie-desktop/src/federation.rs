//! 桌面端多实例对等联邦零黑盒工作区（08-multi-instance-federation.md §6，02-layout.md §4.5）。
//!
//! 职责边界：
//! - 维护当前视图作用域 [`InstanceScope`]（全部节点联邦汇总 vs 单一受管节点）；
//! - 封装 [`InstanceManager`]，支持对本机与任意远端/内网受管节点执行平等的 `KeyPool` 读写与状态刷新；
//! - 将桌面端自己的节点清单独立落盘于 `<data-dir>/desktop-nodes.json`（`0600` 权限），
//!   与 `gateway.json` 彻底隔离，确保远端管理 Key 绝不污染网关推理配置（§7.1）；
//!   各节点管理 Key 优先存系统安全存储（macOS Keychain / Windows Credential Manager /
//!   Linux Secret Service），不可用时才回退写进这份 `0600` 文件（ADR-0005，见 [`SecretBackend`]）；
//! - 强制执行 D5 边界：切到远端无头节点作用域时禁止「同步本机 Agent 配置」，仅作只读说明。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use zenpie_api::{AddPoolKeyRequest, NetworkZone, PoolStatus, RequestTrace, TraceHop};
use zenpie_client::{
    AdminClient, ClientError, DiscoveredPeerHint, InstanceConfig, InstanceManager,
    InstanceSnapshot, NodeAccessMode, NodeTrace,
};

/// 桌面端联邦工作区错误。
#[derive(Debug, Error)]
pub enum FederationError {
    /// 目标节点不存在。
    #[error("节点 {0} 不存在")]
    UnknownNode(String),
    /// 目标节点为仅推理只读接入，不支持管理面写操作（08 规范 §6.3）。
    #[error("节点 {0} 未配置管理 Key（仅推理只读模式），无法修改其管理面配置")]
    ReadOnlyNode(String),
    /// 管理面 API 调用失败。
    #[error("管理面请求失败：{0}")]
    Client(#[from] ClientError),
    /// 本地节点清单持久化失败。
    #[error("节点清单读写失败：{0}")]
    Io(#[from] std::io::Error),
    /// 本地节点清单 JSON 编解码失败。
    #[error("节点清单解析失败：{0}")]
    Json(#[from] serde_json::Error),
}

/// 顶部栏作用域切换器的当前视图范围（02-layout.md §4.5）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum InstanceScope {
    /// 全部节点（联邦汇总视角）。
    #[default]
    FederationAll,
    /// 聚焦到单个受管或只读节点（按节点 ID）。
    Node(String),
}

/// 按安全域分组后的节点视图。
#[derive(Debug, Clone)]
pub struct ZoneGroup {
    /// 安全域。
    pub zone: NetworkZone,
    /// 中文分组标题（`本机` / `内网` / `远端`）。
    pub label: &'static str,
    /// 该分组下的节点快照列表。
    pub nodes: Vec<InstanceSnapshot>,
}

/// 带所属节点归属标注的 `KeyPool` 视图（用于全局汇总或单节点编辑）。
#[derive(Debug, Clone)]
pub struct ScopedPoolView {
    /// 所属节点 ID。
    pub node_id: String,
    /// 所属节点显示名。
    pub node_name: String,
    /// 所属节点安全域。
    pub zone: NetworkZone,
    /// 所属节点的控制面访问模式。
    pub access: NodeAccessMode,
    /// 该节点上的 `KeyPool` 状态（含每把 Key 的掩码、健康态与冷却倒计时）。
    pub pool: PoolStatus,
}

/// 高危确认弹窗顶部必须展示的目标节点头部信息（08 规范 §6.4）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetNodeHeader {
    /// 节点 ID。
    pub node_id: String,
    /// 节点展示名。
    pub node_name: String,
    /// 安全域中文标签。
    pub zone_label: &'static str,
    /// 节点不可变 `instance_id`（离线尚未拉取时为 `None`）。
    pub instance_id: Option<String>,
    /// 节点管理面 URL（仅推理只读节点为 `None`）。
    pub admin_url: Option<String>,
}

/// 持久化于 `<data-dir>/desktop-nodes.json` 的受管节点记录（与 `gateway.json` 严格隔离）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopNodeRecord {
    /// 本地索引 ID。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 安全域。
    pub zone: NetworkZone,
    /// 可选环境标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// 推理面地址。
    pub inference_url: String,
    /// 管理面地址（配置后允许直连管理面）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_url: Option<String>,
    /// 该节点管理 Key 明文（内存形态；落盘时优先进系统安全存储，绝不写入 `gateway.json`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_key: Option<String>,
}

/// 管理 Key 的实际存放位置（ADR-0005）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminKeyStorage {
    /// 系统安全存储（Keychain / Credential Manager / Secret Service）。
    System,
    /// 系统安全存储不可用，降级写进 `desktop-nodes.json`（`0600`）。
    File,
}

/// 系统安全存储后端：按节点 ID 存取管理 Key（阻塞调用，勿在异步任务里直接调用）。
pub trait SecretBackend: Send + Sync + std::fmt::Debug {
    /// 写入；返回 `Err` 时调用方回退到 `0600` 文件。
    fn set(&self, node_id: &str, secret: &str) -> Result<(), String>;
    /// 读取；不存在返回 `Ok(None)`。
    fn get(&self, node_id: &str) -> Result<Option<String>, String>;
    /// 删除；不存在视为成功。
    fn delete(&self, node_id: &str) -> Result<(), String>;
}

/// 系统安全存储服务名（与 macOS Bundle ID 一致，01-architecture.md §11）。
pub const KEYRING_SERVICE: &str = "com.zenappdev.zenpie";

/// 强制只用 `0600` 文件（无头 CI、没有 Secret Service 的 Linux 发行版或用户显式选择）的环境变量：`ZENPIE_SECRET_STORE=file`。
pub const SECRET_STORE_ENV: &str = "ZENPIE_SECRET_STORE";

/// 操作系统安全存储（`keyring` v4）：macOS Keychain、Windows Credential Manager、
/// Linux 经纯 Rust `zbus` 访问 Secret Service（`crypto-rust`，零 C 编译，ADR-0005）。
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemKeyring;

fn keyring_entry(node_id: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, &format!("node-admin-key:{node_id}"))
        .map_err(|e| e.to_string())
}

impl SecretBackend for SystemKeyring {
    fn set(&self, node_id: &str, secret: &str) -> Result<(), String> {
        keyring_entry(node_id)?
            .set_password(secret)
            .map_err(|e| e.to_string())
    }

    fn get(&self, node_id: &str) -> Result<Option<String>, String> {
        match keyring_entry(node_id)?.get_password() {
            Ok(s) => Ok(Some(s)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn delete(&self, node_id: &str) -> Result<(), String> {
        match keyring_entry(node_id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// 永远不可用的后端：所有管理 Key 都走 `0600` 文件（`ZENPIE_SECRET_STORE=file`）。
#[derive(Debug, Default, Clone, Copy)]
pub struct FileOnly;

impl SecretBackend for FileOnly {
    fn set(&self, _: &str, _: &str) -> Result<(), String> {
        Err("已配置为只使用 0600 文件存储".into())
    }
    fn get(&self, _: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn delete(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

/// 内存后端（测试与无持久化场景）。
#[derive(Debug, Default)]
pub struct MemorySecrets(std::sync::Mutex<std::collections::BTreeMap<String, String>>);

impl MemorySecrets {
    fn map(&self) -> std::sync::MutexGuard<'_, std::collections::BTreeMap<String, String>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl SecretBackend for MemorySecrets {
    fn set(&self, node_id: &str, secret: &str) -> Result<(), String> {
        self.map().insert(node_id.to_string(), secret.to_string());
        Ok(())
    }
    fn get(&self, node_id: &str) -> Result<Option<String>, String> {
        Ok(self.map().get(node_id).cloned())
    }
    fn delete(&self, node_id: &str) -> Result<(), String> {
        self.map().remove(node_id);
        Ok(())
    }
}

/// 按环境选择默认后端：`ZENPIE_SECRET_STORE=file` 时只用文件，否则用系统安全存储。
pub fn default_secret_backend() -> Arc<dyn SecretBackend> {
    match std::env::var(SECRET_STORE_ENV) {
        Ok(v) if v.eq_ignore_ascii_case("file") => Arc::new(FileOnly),
        _ => Arc::new(SystemKeyring),
    }
}

/// 落盘形态：管理 Key 进了系统安全存储时文件里只留存放位置标记。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredNode {
    #[serde(flatten)]
    record: DesktopNodeRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    admin_key_storage: Option<AdminKeyStorage>,
}

/// 桌面端独立节点清单存储（`<data-dir>/desktop-nodes.json` + 系统安全存储）。
#[derive(Debug, Clone)]
pub struct DesktopNodeStore {
    path: PathBuf,
    secrets: Arc<dyn SecretBackend>,
}

impl DesktopNodeStore {
    /// 构造指向 `<data-dir>/desktop-nodes.json` 的存储对象，管理 Key 用 [`default_secret_backend`]。
    pub fn in_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self::with_backend(data_dir, default_secret_backend())
    }

    /// 指定管理 Key 存储后端。
    pub fn with_backend(data_dir: impl AsRef<Path>, secrets: Arc<dyn SecretBackend>) -> Self {
        Self {
            path: data_dir.as_ref().join("desktop-nodes.json"),
            secrets,
        }
    }

    /// 返回清单文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load_stored(&self) -> Result<Vec<StoredNode>, FederationError> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let raw = std::fs::read(&self.path)?;
        Ok(serde_json::from_slice(&raw)?)
    }

    /// 读取节点清单；文件尚不存在时返回空列表。
    ///
    /// 存在系统安全存储里的管理 Key 读不到（被用户在钥匙串里删除、换了机器）时该节点 `admin_key = None`，
    /// 桌面端按只读推理节点降级，提示用户重新填写，不阻断其他节点。
    pub fn load(&self) -> Result<Vec<DesktopNodeRecord>, FederationError> {
        Ok(self
            .load_stored()?
            .into_iter()
            .map(|n| {
                let mut r = n.record;
                if n.admin_key_storage == Some(AdminKeyStorage::System) {
                    r.admin_key = self.secrets.get(&r.id).ok().flatten();
                }
                r
            })
            .collect())
    }

    /// 每个节点管理 Key 的实际存放位置（没有管理 Key 的节点不出现）。
    pub fn storage_of(&self) -> Result<Vec<(String, AdminKeyStorage)>, FederationError> {
        Ok(self
            .load_stored()?
            .into_iter()
            .filter_map(|n| {
                let storage = match n.admin_key_storage {
                    Some(s) => s,
                    None if n.record.admin_key.is_some() => AdminKeyStorage::File,
                    None => return None,
                };
                Some((n.record.id, storage))
            })
            .collect())
    }

    /// 原子保存节点清单，并收紧文件权限为仅当前用户可读写（`0600`）。
    ///
    /// 管理 Key 先尝试写系统安全存储，成功则文件里不留明文；失败时回退写进本文件并标记 `file`（ADR-0005）。
    /// 已从清单移除的节点，其系统安全存储条目一并清理。
    pub fn save(&self, records: &[DesktopNodeRecord]) -> Result<(), FederationError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let previous = self.load_stored().unwrap_or_default();
        let stored: Vec<StoredNode> = records
            .iter()
            .map(|r| {
                let mut record = r.clone();
                let storage = match record.admin_key.as_deref() {
                    None => {
                        let _ = self.secrets.delete(&record.id);
                        None
                    }
                    Some(secret) => match self.secrets.set(&record.id, secret) {
                        Ok(()) => {
                            record.admin_key = None;
                            Some(AdminKeyStorage::System)
                        }
                        Err(_) => Some(AdminKeyStorage::File),
                    },
                };
                StoredNode {
                    record,
                    admin_key_storage: storage,
                }
            })
            .collect();
        let bytes = serde_json::to_vec_pretty(&stored)?;
        zenpie_x::atomic_write(&self.path, &bytes)?;
        zenpie_x::dirs::restrict_file(&self.path)?;
        for old in previous {
            if old.admin_key_storage == Some(AdminKeyStorage::System)
                && !records.iter().any(|r| r.id == old.record.id)
            {
                let _ = self.secrets.delete(&old.record.id);
            }
        }
        Ok(())
    }
}

/// 安全域对应的中文标签。
pub fn zone_label(zone: NetworkZone) -> &'static str {
    match zone {
        NetworkZone::Local => "本机",
        NetworkZone::Intranet => "内网",
        NetworkZone::External => "远端",
        _ => "未知",
    }
}

/// 「用量与日志」联邦视图的一行：一次请求从入口节点到对端节点的完整调用链（08 规范 §6.2）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TraceRow {
    /// 跨节点共享追踪 ID。
    pub request_id: String,
    /// 开始时间（Unix 毫秒）。
    pub started_at_ms: u64,
    /// `inference` / `mcp`。
    pub kind: String,
    /// 调用方 Agent。
    pub agent: String,
    /// 调用方 API Key id。
    pub key_id: Option<String>,
    /// 请求的模型或工具。
    pub target: String,
    /// 入站协议（`openai_chat` / `openai_responses` / `anthropic` / `gemini`；MCP 为空）。
    pub protocol: Option<String>,
    /// 上游目标协议（跨协议转换时有值）。
    pub upstream_protocol: Option<String>,
    /// 是否触发跨协议转换。
    pub translated: bool,
    /// 跨协议转换告警摘要。
    pub translation_warnings: Vec<String>,
    /// 实际路由发往上游的模型 ID。
    pub actual_model: Option<String>,
    /// 上游响应载荷回传的实际服务模型 ID。
    pub served_model: Option<String>,
    /// 生效的思考强度（入站解析或网关注入）。
    pub reasoning_effort: Option<String>,
    /// 最终承接本次请求的供应商 / 节点标签（如 `zenmux`、`peer:corp-gpu`、`MCP`）。
    pub provider: String,
    /// 返回给调用方的 HTTP 状态。
    pub status: u16,
    /// 入口节点总耗时（毫秒）。
    pub total_ms: u64,
    /// 首字耗时 TTFT（毫秒）。
    pub ttft_ms: Option<u64>,
    /// 输入 Token 总数（统一含缓存读取与写入）。
    pub input_tokens: Option<u64>,
    /// 输出 Token 总数。
    pub output_tokens: Option<u64>,
    /// 思考/推理 Token 数。
    pub reasoning_tokens: Option<u64>,
    /// 响应中是否观测到思考内容块。
    pub reasoning_observed: bool,
    /// Prompt Cache 命中读取 Token 数。
    pub cache_read_tokens: Option<u64>,
    /// Prompt Cache 写入创建 Token 数。
    pub cache_write_tokens: Option<u64>,
    /// 上游结束原因。
    pub stop_reason: Option<String>,
    /// 已脱敏错误摘要。
    pub error_summary: Option<String>,
    /// 调用链（每跳带状态与延迟），如 `claude → 本机 → corp-gpu 200·42ms ⟶ [公司机房] provider-std/openai:qwen 200·38ms`。
    pub chain: String,
    /// 完整路由跳数链。
    pub hops: Vec<TraceHop>,
    /// 是否触发了用户显式放行的跨安全域回退。
    pub cross_zone_fallback: bool,
    /// 对端节点记录是否已关联上（对端未纳入桌面端直管时为 `false`）。
    pub linked: bool,
}

fn hop_label(h: &TraceHop) -> String {
    let what = match h.target.as_str() {
        "peer" => format!(
            "{}{}",
            h.peer_id.as_deref().unwrap_or("?"),
            h.model
                .as_deref()
                .map(|m| format!("/{m}"))
                .unwrap_or_default()
        ),
        "mcp" => format!("MCP {}", h.model.as_deref().unwrap_or("?")),
        _ => format!(
            "{}/{}:{}",
            h.plugin.as_deref().unwrap_or("?"),
            h.provider.as_deref().unwrap_or("?"),
            h.model.as_deref().unwrap_or("—")
        ),
    };
    match h.outcome.as_str() {
        "skipped" => format!(
            "{what}（跳过{}）",
            h.detail
                .as_deref()
                .map(|d| format!("：{d}"))
                .unwrap_or_default()
        ),
        "blocked" => format!(
            "{what}（拦截{}）",
            h.detail
                .as_deref()
                .map(|d| format!("：{d}"))
                .unwrap_or_default()
        ),
        _ => {
            let status = h
                .status
                .map_or_else(|| h.outcome.clone(), |s| s.to_string());
            let mut label = format!("{what} {status}·{}ms", h.latency_ms);
            if h.translated {
                let target_proto = h.upstream_protocol.as_deref().unwrap_or("?");
                if h.translation_warnings.is_empty() {
                    label.push_str(&format!(" [⇄{target_proto}]"));
                } else {
                    label.push_str(&format!(
                        " [⇄{target_proto} · 告警:{}]",
                        h.translation_warnings.join(",")
                    ));
                }
            }
            label
        }
    }
}

/// 把入口节点的一条追踪与对端节点上同 `request_id` 的记录拼成一行调用链（纯函数）。
///
/// `linked` 为 [`FederationWorkspace::trace_request`] 的结果；对端记录按 `via` 含入口节点 `instance_id` 关联到对应的 Peer 跳。
pub fn trace_row(entry: &RequestTrace, linked: &[NodeTrace]) -> TraceRow {
    let downstream: Vec<&NodeTrace> = linked
        .iter()
        .filter(|t| {
            t.trace.request_id == entry.request_id
                && t.trace.instance_id != entry.instance_id
                && t.trace.via.iter().any(|v| v == &entry.instance_id)
        })
        .collect();
    let mut parts = vec![
        entry
            .agent
            .clone()
            .unwrap_or_else(|| "（未绑定 Agent）".into()),
    ];
    let mut used = vec![false; downstream.len()];
    let mut any_linked = false;
    for h in &entry.hops {
        let mut seg = hop_label(h);
        if h.target == "peer" && h.status.is_some() {
            // 同一请求可能先后转发到多个 Peer：按顺序取第一条尚未使用的对端记录
            if let Some((i, remote)) = downstream.iter().enumerate().find(|(i, _)| !used[*i]) {
                used[i] = true;
                any_linked = true;
                let inner: Vec<String> = remote.trace.hops.iter().map(hop_label).collect();
                seg.push_str(&format!(" ⟶ [{}] {}", remote.node_name, inner.join(" → ")));
            }
        }
        parts.push(seg);
    }
    let winning_hop = entry
        .hops
        .iter()
        .rev()
        .find(|h| h.outcome == "ok")
        .or_else(|| entry.hops.last());
    let resolved_provider = winning_hop
        .map(|h| match h.target.as_str() {
            "peer" => format!("peer:{}", h.peer_id.as_deref().unwrap_or("?")),
            "mcp" => "MCP".into(),
            _ => match (h.provider.as_deref(), h.plugin.as_deref()) {
                (Some(prov), _) if !prov.is_empty() => prov.to_string(),
                (_, Some(plug)) if !plug.is_empty() => plug.to_string(),
                _ => "provider".into(),
            },
        })
        .unwrap_or_else(|| "—".into());

    let downstream_tel = downstream.first().map(|r| &r.trace);
    let actual_model = entry
        .actual_model
        .clone()
        .or_else(|| winning_hop.and_then(|h| h.model.clone()))
        .or_else(|| downstream_tel.and_then(|d| d.actual_model.clone()));
    TraceRow {
        request_id: entry.request_id.clone(),
        started_at_ms: entry.started_at_ms,
        kind: entry.kind.clone(),
        agent: entry.agent.clone().unwrap_or_else(|| "—".into()),
        key_id: entry.key_id.clone(),
        target: entry.model.clone().unwrap_or_else(|| "—".into()),
        protocol: entry.protocol.clone(),
        upstream_protocol: winning_hop.and_then(|h| h.upstream_protocol.clone()),
        translated: winning_hop.is_some_and(|h| h.translated),
        translation_warnings: winning_hop
            .map(|h| h.translation_warnings.clone())
            .unwrap_or_default(),
        actual_model,
        served_model: entry
            .served_model
            .clone()
            .or_else(|| downstream_tel.and_then(|d| d.served_model.clone())),
        reasoning_effort: entry
            .reasoning_effort
            .clone()
            .or_else(|| downstream_tel.and_then(|d| d.reasoning_effort.clone())),
        provider: resolved_provider,
        status: entry.status,
        total_ms: entry.total_ms,
        ttft_ms: entry
            .ttft_ms
            .or_else(|| downstream_tel.and_then(|d| d.ttft_ms)),
        input_tokens: entry
            .input_tokens
            .or_else(|| downstream_tel.and_then(|d| d.input_tokens)),
        output_tokens: entry
            .output_tokens
            .or_else(|| downstream_tel.and_then(|d| d.output_tokens)),
        reasoning_tokens: entry
            .reasoning_tokens
            .or_else(|| downstream_tel.and_then(|d| d.reasoning_tokens)),
        reasoning_observed: entry.reasoning_observed
            || downstream_tel.is_some_and(|d| d.reasoning_observed),
        cache_read_tokens: entry
            .cache_read_tokens
            .or_else(|| downstream_tel.and_then(|d| d.cache_read_tokens)),
        cache_write_tokens: entry
            .cache_write_tokens
            .or_else(|| downstream_tel.and_then(|d| d.cache_write_tokens)),
        stop_reason: entry
            .stop_reason
            .clone()
            .or_else(|| downstream_tel.and_then(|d| d.stop_reason.clone())),
        error_summary: entry
            .error_summary
            .clone()
            .or_else(|| downstream_tel.and_then(|d| d.error_summary.clone())),
        chain: parts.join(" → "),
        hops: entry.hops.clone(),
        cross_zone_fallback: entry.cross_zone_fallback,
        linked: any_linked,
    }
}

/// 多实例联邦零黑盒工作区控制器。
#[derive(Debug, Default)]
pub struct FederationWorkspace {
    manager: InstanceManager,
    scope: InstanceScope,
}

impl FederationWorkspace {
    /// 创建空工作区（默认视角为 `FederationAll`）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记本机托管节点（固定 `id = "local"`, `zone = Local`, `is_local = true`）。
    pub fn register_local(
        &mut self,
        name: impl Into<String>,
        inference_url: impl Into<String>,
        admin_url: impl Into<String>,
        client: AdminClient,
    ) {
        self.manager.register_managed(
            InstanceConfig {
                id: "local".into(),
                name: name.into(),
                zone: NetworkZone::Local,
                env: Some("本机".into()),
                inference_url: inference_url.into(),
                admin_url: Some(admin_url.into()),
                is_local: true,
            },
            client,
        );
    }

    /// 登记任意远端或内网受管节点（拥有管理 Key，零黑盒直连）。
    pub fn add_managed_node(&mut self, config: InstanceConfig, client: AdminClient) {
        self.manager.register_managed(config, client);
    }

    /// 登记仅推理节点（无管理 Key，只读优雅降级）。
    pub fn add_inference_only_node(&mut self, config: InstanceConfig) {
        self.manager.register_inference_only(config);
    }

    /// 移除节点；若当前作用域正聚焦在该节点，则自动回到 `FederationAll`。
    pub fn remove_node(&mut self, id: &str) -> bool {
        let removed = self.manager.unregister(id);
        if removed && matches!(&self.scope, InstanceScope::Node(cur) if cur == id) {
            self.scope = InstanceScope::FederationAll;
        }
        removed
    }

    /// 刷新全部已登记节点。
    pub async fn refresh_all(&mut self) -> Vec<InstanceSnapshot> {
        self.manager.refresh_all().await
    }

    /// 刷新指定节点。
    pub async fn refresh_node(&mut self, id: &str) -> Result<InstanceSnapshot, FederationError> {
        Ok(self.manager.refresh_node(id).await?)
    }

    /// 当前作用域。
    pub fn scope(&self) -> &InstanceScope {
        &self.scope
    }

    /// 切换作用域（若目标节点未登记则保持原作用域并返回 `false`）。
    pub fn set_scope(&mut self, scope: InstanceScope) -> bool {
        match &scope {
            InstanceScope::FederationAll => {
                self.scope = scope;
                true
            }
            InstanceScope::Node(id) => {
                if self.manager.snapshot(id).is_some() {
                    self.scope = scope;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// 返回指定节点最新快照。
    pub fn snapshot(&self, id: &str) -> Option<&InstanceSnapshot> {
        self.manager.snapshot(id)
    }

    /// 返回全部节点快照。
    pub fn snapshots(&self) -> Vec<InstanceSnapshot> {
        self.manager.snapshots()
    }

    /// 返回 `(在线节点数, 离线或受限节点数)` 汇总。
    pub fn online_summary(&self) -> (usize, usize) {
        let snaps = self.manager.snapshots();
        let online = snaps.iter().filter(|s| s.online).count();
        (online, snaps.len().saturating_sub(online))
    }

    /// 按 `本机 → 内网 → 远端` 顺序分组返回全部节点（02-layout.md §4.5）。
    pub fn grouped_nodes(&self) -> Vec<ZoneGroup> {
        let snaps = self.manager.snapshots();
        let order = [
            NetworkZone::Local,
            NetworkZone::Intranet,
            NetworkZone::External,
        ];
        order
            .into_iter()
            .filter_map(|zone| {
                let nodes: Vec<InstanceSnapshot> = snaps
                    .iter()
                    .filter(|s| s.config.zone == zone)
                    .cloned()
                    .collect();
                if nodes.is_empty() {
                    None
                } else {
                    Some(ZoneGroup {
                        zone,
                        label: zone_label(zone),
                        nodes,
                    })
                }
            })
            .collect()
    }

    /// 当前处于远端/非本机单节点作用域时，返回顶部提示条文案（02-layout.md §4.5）。
    pub fn active_node_banner(&self) -> Option<String> {
        let InstanceScope::Node(id) = &self.scope else {
            return None;
        };
        let snap = self.manager.snapshot(id)?;
        if snap.config.is_local {
            return None;
        }
        let access_hint = match snap.access {
            NodeAccessMode::Managed => "管理面直连",
            NodeAccessMode::InferenceOnly => "仅推理只读",
        };
        Some(format!(
            "当前正在管理远端节点：{}（{} · {}）—— 修改将实时作用于该节点",
            snap.config.name,
            zone_label(snap.config.zone),
            access_hint
        ))
    }

    /// 构造高危操作确认弹窗头部的目标节点标识（08 规范 §6.4）。
    pub fn target_node_dialog_header(&self, node_id: &str) -> Option<TargetNodeHeader> {
        let snap = self.manager.snapshot(node_id)?;
        Some(TargetNodeHeader {
            node_id: snap.config.id.clone(),
            node_name: snap.config.name.clone(),
            zone_label: zone_label(snap.config.zone),
            instance_id: snap.status.as_ref().map(|s| s.instance_id.clone()),
            admin_url: snap.config.admin_url.clone(),
        })
    }

    /// D5 边界检查：是否允许在当前作用域下执行本机 Agent 配置同步（08 规范 §6.2）。
    ///
    /// 远端无头服务器没有本机桌面端 IDE 配置文件，因此切换到任意非本机节点时返回 `false`。
    pub fn agent_sync_allowed_in_scope(&self) -> bool {
        match &self.scope {
            InstanceScope::FederationAll => true,
            InstanceScope::Node(id) => self.manager.snapshot(id).is_some_and(|s| s.config.is_local),
        }
    }

    /// 汇总当前作用域与可选安全域筛选下的全部 `KeyPool`（零黑盒查看各节点 Key 明细）。
    pub fn aggregated_keypools(&self, zone_filter: Option<NetworkZone>) -> Vec<ScopedPoolView> {
        let snaps: Vec<InstanceSnapshot> = match &self.scope {
            InstanceScope::FederationAll => self.manager.snapshots(),
            InstanceScope::Node(id) => self.manager.snapshot(id).into_iter().cloned().collect(),
        };
        let mut out = Vec::new();
        for snap in snaps {
            if let Some(z) = zone_filter
                && snap.config.zone != z
            {
                continue;
            }
            for pool in snap.keypools {
                out.push(ScopedPoolView {
                    node_id: snap.config.id.clone(),
                    node_name: snap.config.name.clone(),
                    zone: snap.config.zone,
                    access: snap.access,
                    pool,
                });
            }
        }
        out
    }

    /// 直连目标节点修改指定 `KeyPool` 的调度策略，并即时刷新该节点快照。
    pub async fn edit_node_pool_strategy(
        &mut self,
        node_id: &str,
        plugin: &str,
        pool: &str,
        strategy: &str,
    ) -> Result<serde_json::Value, FederationError> {
        let client = self.writable_client(node_id)?;
        let updated = client.set_pool_strategy(plugin, pool, strategy).await?;
        let _ = self.manager.refresh_node(node_id).await;
        Ok(updated)
    }

    /// 直连目标节点向指定 `KeyPool` 添加一把 Key，并即时刷新该节点快照。
    pub async fn add_node_pool_key(
        &mut self,
        node_id: &str,
        plugin: &str,
        pool: &str,
        req: &AddPoolKeyRequest,
    ) -> Result<serde_json::Value, FederationError> {
        let client = self.writable_client(node_id)?;
        let updated = client.add_pool_key(plugin, pool, req).await?;
        let _ = self.manager.refresh_node(node_id).await;
        Ok(updated)
    }

    /// 直连目标节点移除指定 `KeyPool` 中的一把 Key，并即时刷新该节点快照。
    pub async fn remove_node_pool_key(
        &mut self,
        node_id: &str,
        plugin: &str,
        pool: &str,
        key_id: u64,
    ) -> Result<serde_json::Value, FederationError> {
        let client = self.writable_client(node_id)?;
        let updated = client.remove_pool_key(plugin, pool, key_id).await?;
        let _ = self.manager.refresh_node(node_id).await;
        Ok(updated)
    }

    /// 列出已连接节点上报但尚未纳入桌面端控制面直管的关联对等节点提示（仅提示，不自动直连）。
    pub fn discovered_hints(&self) -> Vec<DiscoveredPeerHint> {
        self.manager.discovered_unmanaged_peers()
    }

    /// 「用量与日志」联邦视图：在全部受管节点上按 `X-Zenpie-Request-Id` 串起一次请求的完整调用链（08 规范 §6.2）。
    pub async fn trace_request(&self, request_id: &str) -> Vec<NodeTrace> {
        self.manager.trace_request(request_id).await
    }

    fn writable_client(&self, node_id: &str) -> Result<AdminClient, FederationError> {
        let Some(snap) = self.manager.snapshot(node_id) else {
            return Err(FederationError::UnknownNode(node_id.to_string()));
        };
        if snap.access == NodeAccessMode::InferenceOnly {
            return Err(FederationError::ReadOnlyNode(node_id.to_string()));
        }
        self.manager
            .client(node_id)
            .cloned()
            .ok_or_else(|| FederationError::ReadOnlyNode(node_id.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_client(url: &str) -> AdminClient {
        AdminClient::new(url, "test-admin-key").expect("valid client")
    }

    #[test]
    fn groups_nodes_in_local_intranet_external_order_and_enforces_d5_boundary() {
        let mut ws = FederationWorkspace::new();
        ws.add_managed_node(
            InstanceConfig {
                id: "cloud-hk".into(),
                name: "香港云网关".into(),
                zone: NetworkZone::External,
                env: Some("远端云".into()),
                inference_url: "https://hk.example.com".into(),
                admin_url: Some("https://hk-admin.example.com".into()),
                is_local: false,
            },
            dummy_client("https://hk-admin.example.com"),
        );
        ws.register_local(
            "本机网关",
            "http://127.0.0.1:3625",
            "http://127.0.0.1:3626",
            dummy_client("http://127.0.0.1:3626"),
        );
        ws.add_inference_only_node(InstanceConfig {
            id: "corp-gpu".into(),
            name: "公司机房 GPU".into(),
            zone: NetworkZone::Intranet,
            env: Some("公司".into()),
            inference_url: "https://gpu.corp.local".into(),
            admin_url: None,
            is_local: false,
        });

        let groups = ws.grouped_nodes();
        let zones: Vec<NetworkZone> = groups.iter().map(|g| g.zone).collect();
        assert_eq!(
            zones,
            vec![
                NetworkZone::Local,
                NetworkZone::Intranet,
                NetworkZone::External
            ]
        );

        // 全局与本机作用域允许 Agent 同步；远端节点禁止（D5 边界）
        assert!(ws.agent_sync_allowed_in_scope());
        assert!(ws.active_node_banner().is_none());

        assert!(ws.set_scope(InstanceScope::Node("local".into())));
        assert!(ws.agent_sync_allowed_in_scope());
        assert!(ws.active_node_banner().is_none());

        assert!(ws.set_scope(InstanceScope::Node("cloud-hk".into())));
        assert!(!ws.agent_sync_allowed_in_scope());
        let banner = ws.active_node_banner().expect("remote banner");
        assert!(banner.contains("香港云网关"));
        assert!(banner.contains("远端"));

        // 高危确认弹窗头部必须带节点名、安全域与管理面 URL
        let header = ws
            .target_node_dialog_header("cloud-hk")
            .expect("target header");
        assert_eq!(header.zone_label, "远端");
        assert_eq!(
            header.admin_url.as_deref(),
            Some("https://hk-admin.example.com")
        );

        // 移除正在聚焦的节点时自动回到 FederationAll
        assert!(ws.remove_node("cloud-hk"));
        assert_eq!(ws.scope(), &InstanceScope::FederationAll);
    }

    #[tokio::test]
    async fn inference_only_node_rejects_pool_writes_with_clear_error() {
        let mut ws = FederationWorkspace::new();
        ws.add_inference_only_node(InstanceConfig {
            id: "readonly-peer".into(),
            name: "只读节点".into(),
            zone: NetworkZone::External,
            env: None,
            inference_url: "https://ro.example.com".into(),
            admin_url: None,
            is_local: false,
        });
        let err = ws
            .edit_node_pool_strategy("readonly-peer", "provider-openai", "default", "failover")
            .await
            .expect_err("readonly node must reject writes");
        assert!(matches!(err, FederationError::ReadOnlyNode(_)));
        assert!(err.to_string().contains("只读"));
    }

    fn sample_records() -> Vec<DesktopNodeRecord> {
        vec![DesktopNodeRecord {
            id: "corp-gpu".into(),
            name: "公司机房".into(),
            zone: NetworkZone::Intranet,
            env: Some("公司".into()),
            inference_url: "https://gpu.corp.local:3625".into(),
            admin_url: Some("https://gpu.corp.local:3626".into()),
            admin_key: Some("adm-secret-for-desktop-only".into()),
        }]
    }

    fn trace(instance: &str, via: &[&str], hops: Vec<TraceHop>) -> RequestTrace {
        RequestTrace {
            request_id: "req_1".into(),
            instance_id: instance.into(),
            started_at_ms: 0,
            kind: "inference".into(),
            agent: Some("claude".into()),
            key_id: Some("key_x".into()),
            model: Some("code-model".into()),
            protocol: Some("openai".into()),
            via: via.iter().map(|s| s.to_string()).collect(),
            status: 200,
            total_ms: 80,
            ttft_ms: Some(25),
            input_tokens: Some(400),
            output_tokens: Some(80),
            cache_read_tokens: Some(200),
            cache_write_tokens: Some(50),
            cross_zone_fallback: false,
            actual_model: Some("code-model-wire".into()),
            served_model: Some("code-model-20260201".into()),
            reasoning_effort: Some("high".into()),
            reasoning_tokens: Some(32),
            reasoning_observed: true,
            stop_reason: Some("end_turn".into()),
            error_summary: None,
            hops,
            decision: None,
            web_search_requests: None,
            web_search_mode: None,
        }
    }

    fn th(target: &str, outcome: &str) -> TraceHop {
        TraceHop {
            target: target.into(),
            plugin: None,
            provider: None,
            peer_id: None,
            model: None,
            status: None,
            latency_ms: 0,
            outcome: outcome.into(),
            detail: None,
            upstream_protocol: None,
            translated: false,
            translation_warnings: Vec::new(),
        }
    }

    #[test]
    fn trace_row_links_peer_hop_to_downstream_node_record() {
        let entry = trace(
            "inst_a",
            &[],
            vec![
                TraceHop {
                    peer_id: Some("corp-gpu".into()),
                    model: Some("corp-code".into()),
                    detail: Some("节点不可达（0 ms 快速失败）".into()),
                    ..th("peer", "skipped")
                },
                TraceHop {
                    peer_id: Some("cloud-hk".into()),
                    model: Some("cloud-code".into()),
                    status: Some(200),
                    latency_ms: 42,
                    ..th("peer", "ok")
                },
            ],
        );
        let remote = NodeTrace {
            node_id: "cloud-hk".into(),
            node_name: "香港云".into(),
            zone: NetworkZone::External,
            trace: trace(
                "inst_hk",
                &["inst_a"],
                vec![TraceHop {
                    plugin: Some("provider-std".into()),
                    provider: Some("openai".into()),
                    model: Some("gpt-hk".into()),
                    status: Some(200),
                    latency_ms: 30,
                    ..th("provider", "ok")
                }],
            ),
        };
        let local_echo = NodeTrace {
            node_id: "local".into(),
            node_name: "本机".into(),
            zone: NetworkZone::Local,
            trace: entry.clone(),
        };
        let row = trace_row(&entry, &[local_echo, remote]);
        assert!(row.linked);
        assert_eq!(
            row.chain,
            "claude → corp-gpu/corp-code（跳过：节点不可达（0 ms 快速失败））→ cloud-hk/cloud-code 200·42ms ⟶ [香港云] provider-std/openai:gpt-hk 200·30ms"
                .replace("）→", "） →")
        );
        let unlinked = trace_row(&entry, &[]);
        assert!(!unlinked.linked, "对端未纳入直管时只展示本节点视角");
        assert_eq!(unlinked.target, "code-model");
        assert_eq!(unlinked.provider, "peer:cloud-hk");
        assert_eq!(unlinked.ttft_ms, Some(25));
        assert_eq!(unlinked.input_tokens, Some(400));
        assert_eq!(unlinked.output_tokens, Some(80));
        assert_eq!(unlinked.cache_read_tokens, Some(200));
        assert_eq!(unlinked.cache_write_tokens, Some(50));
        assert_eq!(unlinked.key_id.as_deref(), Some("key_x"));
        assert_eq!(unlinked.protocol.as_deref(), Some("openai"));
        assert_eq!(unlinked.actual_model.as_deref(), Some("code-model-wire"));
        assert_eq!(
            unlinked.served_model.as_deref(),
            Some("code-model-20260201")
        );
        assert_eq!(unlinked.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(unlinked.reasoning_tokens, Some(32));
        assert!(unlinked.reasoning_observed);
        assert_eq!(unlinked.stop_reason.as_deref(), Some("end_turn"));
        assert_eq!(unlinked.hops.len(), 2);
    }

    #[test]
    fn admin_keys_go_to_secret_store_and_never_hit_the_file() {
        let tmp = tempdir("keyring");
        let secrets = Arc::new(MemorySecrets::default());
        let store = DesktopNodeStore::with_backend(&tmp, secrets.clone());
        store.save(&sample_records()).expect("save");
        let raw = std::fs::read_to_string(store.path()).expect("read");
        assert!(
            !raw.contains("adm-secret-for-desktop-only"),
            "明文不得落进文件"
        );
        assert!(raw.contains("\"admin_key_storage\": \"system\""));
        assert_eq!(
            store.load().expect("load"),
            sample_records(),
            "读回时从安全存储取回"
        );
        assert_eq!(
            store.storage_of().expect("storage"),
            vec![("corp-gpu".to_string(), AdminKeyStorage::System)]
        );
        // 安全存储条目丢失：降级为无管理 Key（只读推理），不报错
        secrets.delete("corp-gpu").expect("delete");
        assert!(store.load().expect("load")[0].admin_key.is_none());
        // 从清单移除节点时一并清理安全存储
        store.save(&sample_records()).expect("save");
        store.save(&[]).expect("save empty");
        assert_eq!(secrets.get("corp-gpu").expect("get"), None);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn falls_back_to_0600_file_when_secret_store_unavailable() {
        let tmp = tempdir("fallback");
        let store = DesktopNodeStore::with_backend(&tmp, Arc::new(FileOnly));
        store.save(&sample_records()).expect("save");
        assert_eq!(store.load().expect("load"), sample_records());
        assert_eq!(
            store.storage_of().expect("storage"),
            vec![("corp-gpu".to_string(), AdminKeyStorage::File)]
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn tempdir(tag: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("zenpie-desktop-nodes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn desktop_node_store_persists_isolated_file() {
        let tmp =
            std::env::temp_dir().join(format!("zenpie-desktop-nodes-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let store = DesktopNodeStore::with_backend(&tmp, Arc::new(FileOnly));
        assert!(store.load().expect("empty load").is_empty());

        let records = vec![DesktopNodeRecord {
            id: "corp-gpu".into(),
            name: "公司机房".into(),
            zone: NetworkZone::Intranet,
            env: Some("公司".into()),
            inference_url: "https://gpu.corp.local:3625".into(),
            admin_url: Some("https://gpu.corp.local:3626".into()),
            admin_key: Some("adm-secret-for-desktop-only".into()),
        }];
        store.save(&records).expect("save");
        assert_eq!(store.load().expect("reload"), records);
        assert!(store.path().ends_with("desktop-nodes.json"));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
