use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::default_true;

/// 一个索引订阅源（`GET /api/v1/plugins/sources`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SourceInfo {
    /// 源 id。
    pub id: String,
    /// 展示名。
    #[serde(default)]
    pub name: String,
    /// 来源仓库地址。
    pub repository: String,
    /// `registry.json` 地址。
    pub index_url: String,
    /// 是否启用。
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// 订阅源清单响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SourcesList {
    /// 格式版本。
    pub schema_version: u32,
    /// 源列表。
    #[serde(default)]
    pub sources: Vec<SourceInfo>,
}

/// 索引条目的槽位声明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RegistrySlot {
    /// 槽位名。
    pub slot: String,
    /// 基数（`exclusive` / `multi`）。
    pub cardinality: String,
}

/// `registry.json` 条目视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RegistryEntryInfo {
    /// 插件 id。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 简介。
    #[serde(default)]
    pub description: String,
    /// 许可证。
    #[serde(default)]
    pub license: Option<String>,
    /// 仓内路径。
    pub path: String,
    /// 最新稳定版本。
    pub version: String,
    /// Release Tag。
    pub tag: String,
    /// 兼容 ABI 版本。
    pub abi_version: String,
    /// 声明式 UI 版本。
    #[serde(default)]
    pub decl_version: Option<String>,
    /// 最低宿主版本。
    #[serde(default)]
    pub min_host_version: Option<String>,
    /// 执行形态（`declarative` / `wasm` / `rust-dylib`）。
    pub kind: String,
    /// 目标平台三元组。
    #[serde(default)]
    pub targets: Vec<String>,
    /// 槽位声明。
    #[serde(default)]
    pub slots: Vec<RegistrySlot>,
    /// 下载地址。
    pub download_url: String,
    /// 归档 SHA-256。
    pub sha256: String,
    /// 发布时间。
    #[serde(default)]
    pub published_at: String,
    /// 变更摘要。
    #[serde(default)]
    pub summary: Option<String>,
    /// 变更链接。
    #[serde(default)]
    pub changelog_url: Option<String>,
    /// 弃用标记。
    #[serde(default)]
    pub deprecated: Option<Value>,
}

/// 自发现目录中的一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DiscoveredPlugin {
    /// 订阅源 id。
    pub source_id: String,
    /// 条目元数据。
    pub entry: RegistryEntryInfo,
    /// 本机是否已安装。
    pub installed: bool,
    /// 是否为本次新发现的未读上架插件（`NewInRegistry`）。
    pub new_in_registry: bool,
    /// 不兼容原因（为空表示兼容）。
    #[serde(default)]
    pub incompatible: Option<String>,
}

/// `POST /api/v1/plugins/discover` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DiscoverResponse {
    /// 发现列表。
    #[serde(default)]
    pub plugins: Vec<DiscoveredPlugin>,
    /// 新上架数量。
    #[serde(default)]
    pub new: usize,
    /// 各订阅源同步摘要。
    #[serde(default)]
    pub sources: Vec<Value>,
}

/// 索引读取/刷新缓存模式（09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CacheMode {
    /// 仅读本地缓存，绝不发外网请求。
    CacheOnly,
    /// Fresh TTL（15 分钟）内零网络；过期走 Single-Flight + ETag 刷新。
    #[default]
    Swr,
    /// 绕过 Fresh TTL，仍走 Single-Flight + ETag 条件刷新。
    ForceRefresh,
}

/// 单个订阅源的同步/缓存状态摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SourceSyncInfo {
    /// 订阅源 id。
    pub source: String,
    /// 来源结果（`cached` / `fetched` / `not_modified` / `offline` / `empty` / `error`）。
    #[serde(default)]
    pub outcome: String,
    /// 上次成功拉取时间（Unix 秒）。
    #[serde(default)]
    pub fetched_at: Option<u64>,
    /// 索引修订号。
    #[serde(default)]
    pub revision: Option<u64>,
    /// 缓存是否已过 Fresh TTL。
    #[serde(default)]
    pub stale: bool,
    /// 限流冷却截止时间（Unix 秒）。
    #[serde(default)]
    pub rate_limit_until: Option<u64>,
    /// 错误信息（有缓存时仍不阻断离线展示）。
    #[serde(default)]
    pub error: Option<String>,
}

/// `GET /api/v1/plugins/catalog` 纯本地只读响应（09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginCatalogResponse {
    /// 发现列表（来自本地共享索引缓存）。
    #[serde(default)]
    pub plugins: Vec<DiscoveredPlugin>,
    /// 未读新上架插件数（基于 `state/discovery-seen.json`）。
    #[serde(default)]
    pub new: usize,
    /// 所有源中最近一次成功同步时间（Unix 秒）。
    #[serde(default)]
    pub last_synced_at: Option<u64>,
    /// 是否至少有一个启用源缺少缓存或已过 Fresh TTL。
    #[serde(default)]
    pub stale: bool,
    /// 各订阅源缓存摘要。
    #[serde(default)]
    pub sources: Vec<SourceSyncInfo>,
}

/// `POST /api/v1/plugins/sync` 请求载荷（09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginSyncRequest {
    /// 指定单个订阅源 id；为空时同步全部启用源。
    #[serde(default)]
    pub source: Option<String>,
    /// 为 `true` 时绕过 Fresh TTL 强制条件刷新（仍走 Single-Flight + ETag）。
    #[serde(default)]
    pub force: bool,
    /// 同步后将目录中插件记为已读。
    #[serde(default)]
    pub mark_seen: bool,
}

/// `POST /api/v1/plugins/sync` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginSyncResponse {
    /// 实际发起网络同步的源数。
    #[serde(default)]
    pub synced: usize,
    /// Fresh TTL 内直接跳过的源数。
    #[serde(default)]
    pub skipped_fresh: usize,
    /// 当前未读新上架数。
    #[serde(default)]
    pub new: usize,
    /// 最近一次同步时间（Unix 秒）。
    #[serde(default)]
    pub last_synced_at: Option<u64>,
    /// 各订阅源同步摘要。
    #[serde(default)]
    pub sources: Vec<SourceSyncInfo>,
}

/// `GET /api/v1/storage` 存储占用统计（09-persistence-and-caching.md 的「目录分工」一节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StorageStats {
    /// 实例根目录路径（`~/.zenpie` 或 `ZENPIE_HOME`）。
    #[serde(default)]
    pub home_dir: String,
    /// 用户真源占用字节（`config/` + `data/`）。
    #[serde(default)]
    pub source_bytes: u64,
    /// 可重建缓存占用字节（`cache/`）。
    #[serde(default)]
    pub cache_bytes: u64,
    /// 可轮转日志占用字节（`logs/`）。
    #[serde(default)]
    pub logs_bytes: u64,
    /// 运行态占用字节（`state/`）。
    #[serde(default)]
    pub state_bytes: u64,
}

/// `POST /api/v1/storage/clear-cache` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ClearCacheResult {
    /// 释放的缓存字节数。
    #[serde(default)]
    pub freed_bytes: u64,
}

/// 已安装插件的版本更新检查状态（ADR-0013）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[non_exhaustive]
pub enum PluginUpdateStatus {
    /// 已是最新。
    UpToDate {
        /// 插件 id。
        id: String,
        /// 当前版本。
        installed: String,
    },
    /// 有可用更新。
    UpdateAvailable {
        /// 插件 id。
        id: String,
        /// 当前版本。
        installed: String,
        /// 最新版本。
        latest: String,
        /// 变更摘要。
        #[serde(default)]
        summary: Option<String>,
        /// 变更链接。
        #[serde(default)]
        changelog_url: Option<String>,
    },
    /// 新版存在但需升级宿主。
    UpdateIncompatible {
        /// 插件 id。
        id: String,
        /// 当前版本。
        installed: String,
        /// 最新版本。
        latest: String,
        /// 不兼容原因。
        reason: String,
    },
    /// 已锁定版本。
    Pinned {
        /// 插件 id。
        id: String,
        /// 当前版本。
        installed: String,
    },
    /// 本地安装或开发目录。
    LocalOnly {
        /// 插件 id。
        id: String,
    },
    /// 来源不可用。
    SourceUnavailable {
        /// 插件 id。
        id: String,
        /// 原因。
        reason: String,
    },
    /// 槽位变化被拒绝。
    Rejected {
        /// 插件 id。
        id: String,
        /// 原因。
        reason: String,
    },
}

impl PluginUpdateStatus {
    /// 插件 id。
    pub fn id(&self) -> &str {
        match self {
            Self::UpToDate { id, .. }
            | Self::UpdateAvailable { id, .. }
            | Self::UpdateIncompatible { id, .. }
            | Self::Pinned { id, .. }
            | Self::LocalOnly { id }
            | Self::SourceUnavailable { id, .. }
            | Self::Rejected { id, .. } => id,
        }
    }
}

/// 权限增量（ADR-0013）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityDiff {
    /// 新增允许访问的 HTTP(S) 域名；普通插件仅 HTTPS，provider 可访问 HTTP。
    #[serde(default)]
    pub http_allow_hosts: Vec<String>,
    /// 新允许 provider 访问 RFC1918 私网与 IPv6 ULA（含 DNS 解析结果）。
    #[serde(default)]
    pub allow_private_network: bool,
    /// 新允许 MCP 插件访问回环 HTTP 端点。
    #[serde(default)]
    pub allow_local_http: bool,
    /// 新允许 MCP 插件启动 stdio MCP 进程。
    #[serde(default)]
    pub mcp_stdio: bool,
    /// 新增总线调用槽位。
    #[serde(default)]
    pub use_slots: Vec<String>,
    /// 新开启持久化存储。
    #[serde(default)]
    pub storage: bool,
    /// 新增本地只读探测路径。
    #[serde(default)]
    pub agent_paths: Vec<String>,
    /// 新增允许 provider 在用户确认后导入的本机凭据路径。
    #[serde(default)]
    pub local_import_paths: Vec<String>,
    /// 新增本地探测二进制名。
    #[serde(default)]
    pub probe_binaries: Vec<String>,
    /// 新允许宿主为该 Agent 安装受管 Shell 包装函数。
    #[serde(default)]
    pub shell_wrapper: bool,
}

impl CapabilityDiff {
    /// 是否没有任何新增权限。
    pub fn is_empty(&self) -> bool {
        self.http_allow_hosts.is_empty()
            && !self.allow_private_network
            && !self.allow_local_http
            && !self.mcp_stdio
            && self.use_slots.is_empty()
            && !self.storage
            && self.agent_paths.is_empty()
            && self.local_import_paths.is_empty()
            && self.probe_binaries.is_empty()
            && !self.shell_wrapper
    }
}

/// Stage 0 版本与权限 Diff（原生更新确认对话框真源，ADR-0013）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginUpdateDiff {
    /// 插件 id。
    pub id: String,
    /// 来源仓库。
    pub repository: String,
    /// 旧版本（首次安装为空）。
    #[serde(default)]
    pub from_version: Option<String>,
    /// 新版本。
    pub to_version: String,
    /// 旧联合摘要。
    #[serde(default)]
    pub old_combined_sha256: Option<String>,
    /// 新联合摘要（确认时必须回传）。
    pub new_combined_sha256: String,
    /// 归档包摘要。
    pub package_sha256: String,
    /// 新增权限。
    #[serde(default)]
    pub added: CapabilityDiff,
    /// 新版完整权限声明。
    #[serde(default)]
    pub capabilities: Value,
    /// 执行形态（`declarative` / `wasm` / `rust-dylib`）。
    pub kind: String,
    /// 是否升格为 `rust-dylib`。
    #[serde(default)]
    pub kind_escalated: bool,
    /// 是否必须逐个独立确认（禁止纳入一键批量更新）。
    #[serde(default)]
    pub requires_individual_confirmation: bool,
}

/// 应用暂存更新的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ApplyUpdateResult {
    /// 是否成功落盘激活（失败自动回滚时为 `false`）。
    pub applied: bool,
    /// 插件 id。
    #[serde(default)]
    pub id: Option<String>,
    /// 新版本号。
    #[serde(default)]
    pub version: Option<String>,
    /// 自动回滚到的旧版本。
    #[serde(default)]
    pub rolled_back: Option<String>,
    /// 失败并自动回滚的原因。
    #[serde(default)]
    pub reason: Option<String>,
}

/// 回滚结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RollbackResult {
    /// 已还原到的旧版本号。
    pub version: String,
}
