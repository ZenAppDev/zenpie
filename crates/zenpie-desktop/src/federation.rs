//! 桌面端远程服务器工作区与独立密钥存储（`ADR-0005`，`<data-dir>/desktop-nodes.json` + OS Keyring）。
//!
//! 职责边界：
//! - 维护当前视图工作区 [`InstanceScope`]（本机服务 vs 单台远程服务器）；
//! - 封装 [`InstanceManager`]，支持对本机与受管远程服务器执行密钥读写与状态刷新；
//! - 将桌面端远程服务器清单独立落盘于 `<data-dir>/desktop-nodes.json`（`0600` 权限），
//!   与 `gateway.json` 彻底隔离，确保远程服务器管理密钥绝不混入本地服务配置；
//!   管理密钥优先存操作系统安全存储（macOS Keychain / Windows Credential Manager /
//!   Linux Secret Service），不可用时才回退写进这份 `0600` 文件（`ADR-0005`）；
//! - 强制执行本机文件边界：聚焦远程服务器时禁止直接改写本机电脑上的 AI 编程工具配置文件。

pub mod uri;

pub use uri::{
    ParsedRemoteConnect, RemoteUriError, derive_endpoints, extract_pairing_uri_token,
    infer_network_zone, looks_like_pairing_uri, mask_secret_preview, parse_connect_input,
    parse_pairing_uri, percent_decode, sanitize_server_id,
};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use zenpie_api::{AddPoolKeyRequest, NetworkZone, PoolStatus, RequestTrace, TraceHop};
use zenpie_client::{
    AdminClient, ClientError, DiscoveredPeerHint, InstanceConfig, InstanceManager,
    InstanceSnapshot, NodeAccessMode, NodeTrace,
};

/// 桌面端远程服务器工作区错误。
#[derive(Debug, Error)]
pub enum FederationError {
    /// 目标远程服务器不存在。
    #[error("未找到远程服务器 {0}")]
    UnknownNode(String),
    /// 目标服务器未配置管理密钥（仅只读调用模式），无法修改其管理设置。
    #[error("远程服务器 {0} 未填写管理密钥（当前为只读调用模式），无法修改该服务器设置")]
    ReadOnlyNode(String),
    /// 服务器管理接口调用失败。
    #[error("服务器管理接口请求失败：{0}")]
    Client(#[from] ClientError),
    /// 远程服务器列表持久化失败。
    #[error("远程服务器列表读写失败：{0}")]
    Io(#[from] std::io::Error),
    /// 远程服务器列表 JSON 编解码失败。
    #[error("远程服务器列表解析失败：{0}")]
    Json(#[from] serde_json::Error),
}

/// 顶栏工作区切换器的当前作用范围。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum InstanceScope {
    /// 本机工作区（默认）。
    #[default]
    FederationAll,
    /// 聚焦到单台已保存的远程服务器（按服务器 ID）。
    Node(String),
}

/// 按网络范围分组后的服务器视图。
#[derive(Debug, Clone)]
pub struct ZoneGroup {
    /// 网络范围。
    pub zone: NetworkZone,
    /// 中文分组标题（`本机` / `局域网` / `公网`）。
    pub label: &'static str,
    /// 该分组下的服务器快照列表。
    pub nodes: Vec<InstanceSnapshot>,
}

/// 带所属服务器归属标注的密钥状态视图。
#[derive(Debug, Clone)]
pub struct ScopedPoolView {
    /// 所属服务器 ID。
    pub node_id: String,
    /// 所属服务器显示名。
    pub node_name: String,
    /// 所属服务器网络范围。
    pub zone: NetworkZone,
    /// 所属服务器的管理访问模式。
    pub access: NodeAccessMode,
    /// 该服务器上的密钥状态。
    pub pool: PoolStatus,
}

/// 高风险确认弹窗顶部展示的目标服务器头部信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetNodeHeader {
    /// 服务器 ID。
    pub node_id: String,
    /// 服务器展示名。
    pub node_name: String,
    /// 网络范围中文标签。
    pub zone_label: &'static str,
    /// 服务器不可变 `instance_id`（离线尚未拉取时为 `None`）。
    pub instance_id: Option<String>,
    /// 服务器管理接口 URL（只读模式为 `None`）。
    pub admin_url: Option<String>,
}

/// 持久化于 `<data-dir>/desktop-nodes.json` 的远程服务器记录（与 `gateway.json` 严格隔离）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopNodeRecord {
    /// 本地服务器标识。
    pub id: String,
    /// 展示名称。
    pub name: String,
    /// 网络范围。
    pub zone: NetworkZone,
    /// 可选环境备注。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// AI 接口地址。
    pub inference_url: String,
    /// 管理接口地址（配置后可在桌面端直接管理该服务器）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_url: Option<String>,
    /// 该服务器管理密钥明文（内存形态；落盘时优先进系统钥匙串，绝不写入 `gateway.json`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_key: Option<String>,
}

/// 管理密钥的实际存放位置（`ADR-0005`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminKeyStorage {
    /// 系统安全存储（Keychain / Credential Manager / Secret Service）。
    System,
    /// 系统安全存储不可用，降级写进 `desktop-nodes.json`（`0600`）。
    File,
}

/// 系统安全存储后端：按服务器 ID 存取管理密钥（阻塞调用，勿在异步任务里直接调用）。
pub trait SecretBackend: Send + Sync + std::fmt::Debug {
    /// 写入；返回 `Err` 时调用方回退到 `0600` 文件。
    fn set(&self, node_id: &str, secret: &str) -> Result<(), String>;
    /// 读取；不存在返回 `Ok(None)`。
    fn get(&self, node_id: &str) -> Result<Option<String>, String>;
    /// 删除；不存在视为成功。
    fn delete(&self, node_id: &str) -> Result<(), String>;
}

/// 系统安全存储服务名（与 macOS Bundle ID 一致）。
pub const KEYRING_SERVICE: &str = "com.zenappdev.zenpie";

/// 强制只用 `0600` 文件存储的环境变量：`ZENPIE_SECRET_STORE=file`。
pub const SECRET_STORE_ENV: &str = "ZENPIE_SECRET_STORE";

/// 操作系统安全存储（`keyring` v4）：macOS Keychain、Windows Credential Manager、
/// Linux 经纯 Rust `zbus` 访问 Secret Service（`ADR-0005`）。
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

/// 永远不可用的后端：所有管理密钥都走 `0600` 文件（`ZENPIE_SECRET_STORE=file`）。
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

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredNode {
    #[serde(flatten)]
    record: DesktopNodeRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    admin_key_storage: Option<AdminKeyStorage>,
}

const DESKTOP_NODES_FILE: &str = "desktop-nodes.json";
const DESKTOP_NODE_KEYS_FILE: &str = "desktop-nodes.keys.json";

fn node_key_context(node_id: &str) -> String {
    format!("desktop_nodes/{node_id}/admin_key")
}

/// 桌面端远程服务器列表存储（`<data-dir>/desktop-nodes.json` + 系统安全存储 + `desktop-nodes.keys.json` 加密备份）。
#[derive(Debug, Clone)]
pub struct DesktopNodeStore {
    path: PathBuf,
    secrets: Arc<dyn SecretBackend>,
}

impl DesktopNodeStore {
    /// 构造指向 `<data-dir>/desktop-nodes.json` 的存储对象，管理密钥用 [`default_secret_backend`]。
    pub fn in_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self::with_backend(data_dir, default_secret_backend())
    }

    /// 指定管理密钥存储后端。
    pub fn with_backend(data_dir: impl AsRef<Path>, secrets: Arc<dyn SecretBackend>) -> Self {
        Self {
            path: data_dir.as_ref().join(DESKTOP_NODES_FILE),
            secrets,
        }
    }

    /// 返回清单文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 返回加密密钥备份文件路径（`<data-dir>/desktop-nodes.keys.json`）。
    pub fn keys_path(&self) -> PathBuf {
        self.path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(DESKTOP_NODE_KEYS_FILE)
    }

    fn master_key_path(&self) -> PathBuf {
        self.path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("master.key")
    }

    fn load_stored(&self) -> Result<Vec<StoredNode>, FederationError> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let raw = std::fs::read(&self.path)?;
        Ok(serde_json::from_slice(&raw)?)
    }

    fn load_encrypted_keys(&self) -> std::collections::BTreeMap<String, String> {
        let kp = self.keys_path();
        if !kp.is_file() {
            return std::collections::BTreeMap::new();
        }
        std::fs::read(&kp)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default()
    }

    fn save_encrypted_keys(
        &self,
        keys: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), FederationError> {
        let kp = self.keys_path();
        if keys.is_empty() && !kp.exists() {
            return Ok(());
        }
        let bytes = serde_json::to_vec_pretty(keys)?;
        zenpie_x::atomic_write_restricted(&kp, &bytes)?;
        Ok(())
    }

    /// 读取远程服务器列表；优先读系统安全存储并同步补齐加密备份，缺失时从 `desktop-nodes.keys.json` 解密恢复并回填。
    pub fn load(&self) -> Result<Vec<DesktopNodeRecord>, FederationError> {
        let stored = self.load_stored()?;
        let mut enc_keys = self.load_encrypted_keys();
        let mut enc_dirty = false;
        let mut master_key =
            zenpie_x::crypto::load_master_key_bytes_if_present(&self.master_key_path())
                .ok()
                .flatten();

        let records = stored
            .into_iter()
            .map(|n| {
                let mut r = n.record;
                if let Some(plain) = r.admin_key.clone() {
                    if !enc_keys.contains_key(&r.id) {
                        if master_key.is_none() {
                            master_key = zenpie_x::crypto::load_or_create_master_key_bytes(
                                &self.master_key_path(),
                            )
                            .ok();
                        }
                        if let Some(mk) = master_key
                            && let Ok(sealed) = zenpie_x::crypto::seal_enc_v1(
                                &mk,
                                &node_key_context(&r.id),
                                plain.as_bytes(),
                            )
                        {
                            enc_keys.insert(r.id.clone(), sealed);
                            enc_dirty = true;
                        }
                    }
                    return r;
                }
                if matches!(n.admin_key_storage, Some(AdminKeyStorage::System) | None) {
                    if let Some(secret) = self.secrets.get(&r.id).ok().flatten() {
                        if !enc_keys.contains_key(&r.id) {
                            if master_key.is_none() {
                                master_key = zenpie_x::crypto::load_or_create_master_key_bytes(
                                    &self.master_key_path(),
                                )
                                .ok();
                            }
                            if let Some(mk) = master_key
                                && let Ok(sealed) = zenpie_x::crypto::seal_enc_v1(
                                    &mk,
                                    &node_key_context(&r.id),
                                    secret.as_bytes(),
                                )
                            {
                                enc_keys.insert(r.id.clone(), sealed);
                                enc_dirty = true;
                            }
                        }
                        r.admin_key = Some(secret);
                    } else if let Some(sealed) = enc_keys.get(&r.id)
                        && let Some(mk) = master_key
                        && let Ok(plain_bytes) =
                            zenpie_x::crypto::open_enc_v1(&mk, &node_key_context(&r.id), sealed)
                        && let Ok(plain) = String::from_utf8(plain_bytes)
                    {
                        let _ = self.secrets.set(&r.id, &plain);
                        r.admin_key = Some(plain);
                    }
                }
                r
            })
            .collect();

        if enc_dirty {
            let _ = self.save_encrypted_keys(&enc_keys);
        }
        Ok(records)
    }

    /// 每台服务器管理密钥的实际存放位置。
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

    /// 原子保存远程服务器列表与加密密钥备份，并收紧文件权限为仅当前用户可读写（`0600`）。
    pub fn save(&self, records: &[DesktopNodeRecord]) -> Result<(), FederationError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let previous = self.load_stored().unwrap_or_default();
        let has_any_secret = records.iter().any(|r| r.admin_key.is_some());
        let master_key = if has_any_secret {
            Some(
                zenpie_x::crypto::load_or_create_master_key_bytes(&self.master_key_path())
                    .map_err(|e| FederationError::Io(std::io::Error::other(e.to_string())))?,
            )
        } else {
            None
        };
        let mut enc_keys = std::collections::BTreeMap::new();
        let stored: Vec<StoredNode> = records
            .iter()
            .map(|r| {
                let mut record = r.clone();
                let storage = match record.admin_key.as_deref() {
                    None => {
                        let _ = self.secrets.delete(&record.id);
                        None
                    }
                    Some(secret) => {
                        if let Some(mk) = master_key
                            && let Ok(sealed) = zenpie_x::crypto::seal_enc_v1(
                                &mk,
                                &node_key_context(&record.id),
                                secret.as_bytes(),
                            )
                        {
                            enc_keys.insert(record.id.clone(), sealed);
                        }
                        match self.secrets.set(&record.id, secret) {
                            Ok(()) => {
                                record.admin_key = None;
                                Some(AdminKeyStorage::System)
                            }
                            Err(_) => Some(AdminKeyStorage::File),
                        }
                    }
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
        self.save_encrypted_keys(&enc_keys)?;
        for old in previous {
            if old.admin_key_storage == Some(AdminKeyStorage::System)
                && !records.iter().any(|r| r.id == old.record.id)
            {
                let _ = self.secrets.delete(&old.record.id);
            }
        }
        Ok(())
    }

    /// 新增或更新单台远程服务器记录并返回最新全量列表。
    pub fn upsert(
        &self,
        record: DesktopNodeRecord,
    ) -> Result<Vec<DesktopNodeRecord>, FederationError> {
        let mut list = self.load().unwrap_or_default();
        if let Some(existing) = list.iter_mut().find(|r| r.id == record.id) {
            *existing = record;
        } else {
            list.push(record);
        }
        self.save(&list)?;
        self.load()
    }

    /// 按 ID 移除单台远程服务器记录（同时清理系统安全存储中的管理密钥）并返回最新全量列表。
    pub fn remove(&self, id: &str) -> Result<Vec<DesktopNodeRecord>, FederationError> {
        let mut list = self.load().unwrap_or_default();
        list.retain(|r| r.id != id);
        self.save(&list)?;
        self.load()
    }
}

/// 网络范围对应的平实中文标签（`本机` / `局域网` / `公网`）。
pub fn zone_label(zone: NetworkZone) -> &'static str {
    match zone {
        NetworkZone::Local => "本机",
        NetworkZone::Intranet => "局域网",
        NetworkZone::External => "公网",
        _ => "未知",
    }
}

/// 请求记录视图的一行：一次请求从本机到远程服务器的完整调用链。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TraceRow {
    /// 跨服务器共享追踪 ID。
    pub request_id: String,
    /// 开始时间（Unix 毫秒）。
    pub started_at_ms: u64,
    /// `inference` / `mcp`。
    pub kind: String,
    /// 调用方 AI 工具。
    pub agent: String,
    /// 调用方密钥 ID。
    pub key_id: Option<String>,
    /// 请求的模型或工具。
    pub target: String,
    /// 入站格式（`openai_chat` / `openai_responses` / `anthropic` / `gemini`；MCP 为空）。
    pub protocol: Option<String>,
    /// 上游目标格式（跨格式转换时有值）。
    pub upstream_protocol: Option<String>,
    /// 是否触发接口格式转换。
    pub translated: bool,
    /// 格式转换告警摘要。
    pub translation_warnings: Vec<String>,
    /// 实际发往上游的模型 ID。
    pub actual_model: Option<String>,
    /// 上游响应回传的实际模型 ID。
    pub served_model: Option<String>,
    /// 生效的思考强度。
    pub reasoning_effort: Option<String>,
    /// 最终承接本次请求的供应商 / 远程服务器标签。
    pub provider: String,
    /// 返回给调用方的 HTTP 状态。
    pub status: u16,
    /// 总耗时（毫秒）。
    pub total_ms: u64,
    /// 首字耗时 TTFT（毫秒）。
    pub ttft_ms: Option<u64>,
    /// 输入 Token 总数。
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
    /// 本次请求声明可供模型调用的工具数量。
    pub tools_offered: Option<u32>,
    /// 本次请求实际触发的工具调用列表。
    pub tool_calls: Vec<zenpie_api::TraceToolCall>,
    /// 本次请求触发的联网搜索次数。
    pub web_search_requests: Option<u32>,
    /// 本次请求生效的联网搜索模式。
    pub web_search_mode: Option<String>,
    /// 已脱敏错误摘要。
    pub error_summary: Option<String>,
    /// 完整调用链摘要。
    pub chain: String,
    /// 完整路由跳数链。
    pub hops: Vec<TraceHop>,
    /// 是否触发了切换到远程服务器备用。
    pub cross_zone_fallback: bool,
    /// 远程服务器记录是否已关联上。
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

/// 把入口服务的一条追踪与远程服务器上同 `request_id` 的记录拼成一行调用链（纯函数）。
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
            .unwrap_or_else(|| "（未识别工具）".into()),
    ];
    let mut used = vec![false; downstream.len()];
    let mut any_linked = false;
    for h in &entry.hops {
        let mut seg = hop_label(h);
        if h.target == "peer"
            && h.status.is_some()
            && let Some((i, remote)) = downstream.iter().enumerate().find(|(i, _)| !used[*i])
        {
            used[i] = true;
            any_linked = true;
            let inner: Vec<String> = remote.trace.hops.iter().map(hop_label).collect();
            seg.push_str(&format!(" ⟶ [{}] {}", remote.node_name, inner.join(" → ")));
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
        tools_offered: entry
            .tools_offered
            .or_else(|| downstream_tel.and_then(|d| d.tools_offered)),
        tool_calls: if !entry.tool_calls.is_empty() {
            entry.tool_calls.clone()
        } else {
            downstream_tel
                .map(|d| d.tool_calls.clone())
                .unwrap_or_default()
        },
        web_search_requests: entry
            .web_search_requests
            .or_else(|| downstream_tel.and_then(|d| d.web_search_requests)),
        web_search_mode: entry
            .web_search_mode
            .clone()
            .or_else(|| downstream_tel.and_then(|d| d.web_search_mode.clone())),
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

/// 远程服务器工作区控制器。
#[derive(Debug, Default)]
pub struct FederationWorkspace {
    manager: InstanceManager,
    scope: InstanceScope,
}

impl FederationWorkspace {
    /// 创建空工作区（默认视角为本机）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记本机服务（固定 `id = "local"`, `zone = Local`, `is_local = true`）。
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

    /// 登记拥有管理密钥的远程服务器。
    pub fn add_managed_node(&mut self, config: InstanceConfig, client: AdminClient) {
        self.manager.register_managed(config, client);
    }

    /// 登记仅调用的远程服务器（无管理密钥，只读模式）。
    pub fn add_inference_only_node(&mut self, config: InstanceConfig) {
        self.manager.register_inference_only(config);
    }

    /// 移除服务器；若当前作用域正聚焦在该服务器，则自动切回本机。
    pub fn remove_node(&mut self, id: &str) -> bool {
        let removed = self.manager.unregister(id);
        if removed && matches!(&self.scope, InstanceScope::Node(cur) if cur == id) {
            self.scope = InstanceScope::FederationAll;
        }
        removed
    }

    /// 刷新全部已登记服务器。
    pub async fn refresh_all(&mut self) -> Vec<InstanceSnapshot> {
        self.manager.refresh_all().await
    }

    /// 刷新指定服务器。
    pub async fn refresh_node(&mut self, id: &str) -> Result<InstanceSnapshot, FederationError> {
        Ok(self.manager.refresh_node(id).await?)
    }

    /// 当前工作区范围。
    pub fn scope(&self) -> &InstanceScope {
        &self.scope
    }

    /// 切换工作区范围（若目标服务器未登记则保持不变并返回 `false`）。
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

    /// 返回指定服务器最新快照。
    pub fn snapshot(&self, id: &str) -> Option<&InstanceSnapshot> {
        self.manager.snapshot(id)
    }

    /// 返回全部服务器快照。
    pub fn snapshots(&self) -> Vec<InstanceSnapshot> {
        self.manager.snapshots()
    }

    /// 返回 `(在线数, 离线或受限数)` 汇总。
    pub fn online_summary(&self) -> (usize, usize) {
        let snaps = self.manager.snapshots();
        let online = snaps.iter().filter(|s| s.online).count();
        (online, snaps.len().saturating_sub(online))
    }

    /// 按 `本机 → 局域网 → 公网` 顺序分组返回全部服务器。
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

    /// 当前聚焦远程服务器时，返回顶部提示横幅文案。
    pub fn active_node_banner(&self) -> Option<String> {
        let InstanceScope::Node(id) = &self.scope else {
            return None;
        };
        let snap = self.manager.snapshot(id)?;
        if snap.config.is_local {
            return None;
        }
        let access_hint = match snap.access {
            NodeAccessMode::Managed => "可管理",
            NodeAccessMode::InferenceOnly => "仅调用（只读）",
        };
        Some(format!(
            "当前正在操作远程服务器：{}（{} · {}）—— 修改将直接在该服务器生效",
            snap.config.name,
            zone_label(snap.config.zone),
            access_hint
        ))
    }

    /// 构造高风险操作确认弹窗头部的目标服务器标识。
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

    /// 本机文件边界检查：是否允许在当前工作区下直接改写本机电脑的 AI 编程工具配置。
    pub fn agent_sync_allowed_in_scope(&self) -> bool {
        match &self.scope {
            InstanceScope::FederationAll => true,
            InstanceScope::Node(id) => self.manager.snapshot(id).is_some_and(|s| s.config.is_local),
        }
    }

    /// 汇总当前工作区与可选网络范围筛选下的全部已保存密钥状态。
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

    /// 直连目标服务器修改指定密钥轮换策略，并即时刷新快照。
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

    /// 直连目标服务器添加一把密钥，并即时刷新快照。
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

    /// 直连目标服务器移除一把密钥，并即时刷新快照。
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

    /// 列出已连接服务器上报但尚未纳入桌面端直接管理的其他远程服务器提示。
    pub fn discovered_hints(&self) -> Vec<DiscoveredPeerHint> {
        self.manager.discovered_unmanaged_peers()
    }

    /// 在全部受管服务器上按 `X-Zenpie-Request-Id` 串起一次请求的完整调用链。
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
mod tests;
