//! 桌面端「插件中心」双宿主控制器（05-plugin-discovery-update.md §6.3 / §7、02-layout.md §4.3）。
//!
//! 协同本机网关（`zenpied` via `AdminClient`）与桌面端内嵌本机宿主（`zenpie-agent::LocalHost`）：
//! - 统一汇总新插件自发现（`NewInRegistry`，只展示不自动安装）与双宿主已装插件更新数；
//! - 生成系统级不可伪造的原生更新/安装确认模型（双 SHA-256 + 逐项权限 Diff + 琥珀色高危提示）；
//! - 批量更新严格只放行「无权限扩张且未升格 `rust-dylib`」的补丁，高危项强制留待逐个独立确认；
//! - 支持双宿主不断流热更新、保留 `data/` 与一键回退至本地上一版本快照。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use thiserror::Error;
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    ApplyUpdateResult, PluginState, PluginSyncRequest, PluginUpdateDiff, PluginUpdateStatus,
    RegistryEntryInfo, SourceInfo, SourceSyncInfo,
};
use zenpie_client::AdminClient;

/// 四个独占能力槽位（01-architecture.md §1.1、14-protocol-translation.md；WebSearch 作为 MCP 工具归入 `mcp`）。
pub const EXCLUSIVE_SLOTS: [&str; 4] = ["router", "protocol", "mcp", "skills"];

/// 插件所属运行宿主（D5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PluginHost {
    /// 网关宿主（`zenpied`：`router` / `protocol` / `mcp` / `provider` / `middleware` / `observer`）。
    Gateway,
    /// 本机宿主（`zenpie-agent`：`skills` / `agent`）。
    Local,
}

impl PluginHost {
    /// 根据槽位列表判定归属宿主。
    pub fn for_slots(slots: &[String]) -> Self {
        if slots.iter().any(|s| s == "skills" || s == "agent") {
            Self::Local
        } else {
            Self::Gateway
        }
    }

    /// 展示名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Gateway => "网关",
            Self::Local => "本机",
        }
    }
}

/// 插件中心错误。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PluginCenterError {
    /// 网关管理 API 失败。
    #[error("网关管理 API 失败：{0}")]
    Gateway(String),
    /// 本机 `zenpie-agent` 失败。
    #[error("本机宿主失败：{0}")]
    Local(String),
    /// 未连接本机 `zenpie-agent`。
    #[error("未启用本机 zenpie-agent 宿主")]
    LocalUnavailable,
    /// 用户确认的联合 SHA-256 与当前弹窗不一致（防 TOCTOU）。
    #[error("确认的联合 SHA-256 与待应用版本不一致")]
    ConfirmMismatch,
    /// 序列化/反序列化失败。
    #[error("数据解析失败：{0}")]
    Decode(String),
}

/// 已安装插件合并视图的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPluginRow {
    /// 插件 id。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 当前版本。
    pub version: String,
    /// 执行形态（`declarative` / `wasm` / `rust-dylib`）。
    pub kind: String,
    /// 槽位列表。
    pub slots: Vec<String>,
    /// 所属宿主。
    pub host: PluginHost,
    /// 来源标签。
    pub source: String,
    /// 是否启用。
    pub enabled: bool,
    /// 当前是否处于激活运行态。
    pub active: bool,
    /// 素净状态文案。
    pub state_label: String,
    /// 联合摘要（用于待确认时直接确认）。
    pub sha256: Option<String>,
    /// 更新检查结果。
    pub update: Option<PluginUpdateStatus>,
    /// 是否有本地上一版本快照可供一键回退。
    pub can_rollback: bool,
    /// 是否已锁定版本（不提示自动更新）。
    pub pinned: bool,
    /// 待确认态原因列表（非空表示当前处于 `PendingConfirmation`）。
    pub pending_reasons: Vec<String>,
    /// 清单声明的能力（供「权限与设置」抽屉只读展示）。
    pub capabilities: Value,
}

/// 卸载二次确认弹窗数据模型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveConfirmModel {
    /// 插件 id。
    pub id: String,
    /// 展示名称。
    pub name: String,
    /// 当前版本。
    pub version: String,
    /// 所属宿主。
    pub host: PluginHost,
    /// 声明槽位。
    pub slots: Vec<String>,
    /// 当前是否处于激活态。
    pub active: bool,
}

/// 单个插件的「权限与设置」抽屉快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDetailSnapshot {
    /// 插件 id。
    pub id: String,
    /// 所属宿主。
    pub host: PluginHost,
    /// 模块名（默认 `"default"`）。
    pub module: String,
    /// 网关运行期授权出站域名（本机插件恒为空）。
    pub granted_hosts: Vec<String>,
    /// 当前模块设置 JSON 对象。
    pub settings: Value,
}

/// 插件中心原生抽屉异步请求（订阅源 / 单仓库安装 / 权限与设置）。
#[derive(Debug, Clone)]
pub enum PluginDrawerRequest {
    /// 读取全部订阅源清单。
    ListSources,
    /// 添加社区或团队插件索引订阅源。
    AddSource {
        /// 订阅源 id。
        id: String,
        /// 仓库地址（https）。
        repository: String,
        /// 可选自定义 `registry.json` URL。
        index_url: Option<String>,
    },
    /// 移除订阅源。
    RemoveSource {
        /// 订阅源 id。
        id: String,
    },
    /// 从无 `registry.json` 的社区单插件 GitHub 仓库暂存预览安装。
    PreviewInstallRepo {
        /// 仓库地址（https）。
        repository: String,
    },
    /// 读取单个插件的授权主机与模块设置。
    LoadDetail {
        /// 插件 id。
        id: String,
        /// 所属宿主。
        host: PluginHost,
        /// 模块名。
        module: String,
    },
    /// 保存单个插件的授权主机与模块设置。
    SaveDetail {
        /// 插件 id。
        id: String,
        /// 所属宿主。
        host: PluginHost,
        /// 模块名。
        module: String,
        /// 网关插件的新授权主机列表（本机插件为 `None`）。
        granted_hosts: Option<Vec<String>>,
        /// 新的模块设置 JSON 对象。
        settings: Value,
    },
}

/// 插件中心原生抽屉异步响应。
#[derive(Debug, Clone)]
pub enum PluginDrawerResponse {
    /// 订阅源列表。
    Sources(Vec<SourceInfo>),
    /// 单仓库暂存预览已推送至原生权限审批框。
    PreviewReady,
    /// 单个插件的权限与设置快照。
    Detail(PluginDetailSnapshot),
}

/// 独占能力槽位视图的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExclusiveSlotRow {
    /// 槽位名（`router` / `protocol` / `mcp` / `skills`）。
    pub slot: String,
    /// 所属宿主。
    pub host: PluginHost,
    /// 当前激活插件 id。
    pub active_id: Option<String>,
    /// 已安装的候选插件 id 列表。
    pub candidates: Vec<String>,
}

/// 索引目录发现视图的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogPluginRow {
    /// 订阅源 id。
    pub source_id: String,
    /// 索引条目元数据。
    pub entry: RegistryEntryInfo,
    /// 目标运行宿主。
    pub host: PluginHost,
    /// 本机是否已安装。
    pub installed: bool,
    /// 新上架未读标记（素净文案 `新上架`，绝不自动安装）。
    pub new_in_registry: bool,
    /// 不兼容原因。
    pub incompatible: Option<String>,
}

/// 单个已安装插件的更新诊断与迁移提示（用于向 UI 解释非 `UpdateAvailable` 状态并提供一键处理入口）。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginUpdateDiagnostic {
    /// 当插件处于 `LocalOnly`（如 `dev_dir` / `local_archive`）且其 `plugin.toml` 声明仓库
    /// 严格匹配已启用订阅源且该源提供该插件时，记录可切换的订阅源 id（如 `"official"`）。
    #[serde(default)]
    pub switchable_source_id: Option<String>,
    /// 当旧插件已更名或被取代（如 `protocol-hub` -> `protocol-bridge`）时，记录替代插件 id。
    #[serde(default)]
    pub replacement_id: Option<String>,
    /// 替代插件展示名称。
    #[serde(default)]
    pub replacement_name: Option<String>,
    /// 提供替代插件的订阅源 id（供 `Command::PreviewInstall` 直接使用）。
    #[serde(default)]
    pub replacement_source_id: Option<String>,
    /// 替代插件是否属于本机宿主（`skills` / `agent`）；`false` 表示网关宿主（`zenpied`）。
    #[serde(default)]
    pub replacement_is_local: bool,
}

/// 本机已安装插件与独占槽位快照（纯本地确定性状态，严禁依赖外网，11-persistence-and-caching.md §4.3）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalPluginsSnapshot {
    /// 双宿主已安装插件合并列表。
    pub installed: Vec<InstalledPluginRow>,
    /// 4 个独占能力槽位状态。
    pub exclusive_slots: Vec<ExclusiveSlotRow>,
    /// 可升级插件数（基于本地共享缓存比对；为 0 时完全安静）。
    pub update_count: usize,
    /// 按插件 id 索引的更新诊断与迁移提示（可切回官方源 / 更名替代插件）。
    pub diagnostics: BTreeMap<String, PluginUpdateDiagnostic>,
}

impl LocalPluginsSnapshot {
    /// 查询指定插件的可操作更新诊断（如可切回同仓库订阅源，或更名后的替代插件）。
    pub fn diagnostic(&self, id: &str) -> Option<&PluginUpdateDiagnostic> {
        self.diagnostics.get(id)
    }
}

/// 远端仓库目录快照（基于本地共享索引缓存渲染，附同步时间与过期标记，11-persistence-and-caching.md §4.3）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteCatalogSnapshot {
    /// 订阅源索引目录。
    pub catalog: Vec<CatalogPluginRow>,
    /// 新上架未读插件数（来自 `state/discovery-seen.json`）。
    pub new_count: usize,
    /// 最近一次成功同步时间（Unix 秒）。
    pub last_synced_at: Option<u64>,
    /// 缓存是否为空或已过 Fresh TTL。
    pub stale: bool,
    /// 各订阅源状态摘要。
    pub sources: Vec<SourceSyncInfo>,
}

/// 插件中心全量快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginCenterSnapshot {
    /// 双宿主已安装插件合并列表。
    pub installed: Vec<InstalledPluginRow>,
    /// 订阅源索引目录。
    pub catalog: Vec<CatalogPluginRow>,
    /// 4 个独占能力槽位状态。
    pub exclusive_slots: Vec<ExclusiveSlotRow>,
    /// 可升级插件数（侧栏「插件中心」素净计数；为 0 时完全安静）。
    pub update_count: usize,
    /// 新上架未读插件数。
    pub new_count: usize,
}

/// 权限确认框内的一条逐项权限 Diff。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionDiffLine {
    /// 权限类别（`HTTP(S) 域名` / `内网访问` / `总线槽位` / `持久化存储` / `本地只读路径` / `探测二进制`）。
    pub category: &'static str,
    /// 新增的权限值。
    pub value: String,
}

/// 原生权限确认对话框数据模型（系统级模态，插件不可伪造，05-plugin-discovery-update.md §6.3）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalDialogModel {
    /// 插件 id。
    pub plugin_id: String,
    /// 目标宿主。
    pub host: PluginHost,
    /// 来源仓库 URL。
    pub repository: String,
    /// 旧版本（首次安装为空）。
    pub from_version: Option<String>,
    /// 新版本。
    pub to_version: String,
    /// 旧联合 SHA-256。
    pub old_combined_sha256: Option<String>,
    /// 新联合 SHA-256（点击「确认并更新」时必须原样回传）。
    pub new_combined_sha256: String,
    /// 归档包 SHA-256。
    pub package_sha256: String,
    /// 执行形态。
    pub kind: String,
    /// 是否升格为 `rust-dylib`。
    pub kind_escalated: bool,
    /// 高危琥珀色标记：存在权限扩张或形态升格，禁止纳入一键批量更新。
    pub high_risk_amber: bool,
    /// 本次更新未请求新增权限且未升格。
    pub no_new_permissions: bool,
    /// 逐条新增权限清单。
    pub permission_diffs: Vec<PermissionDiffLine>,
    /// 底部唯一主按钮文案（`确认并更新` / `确认并安装`）。
    pub primary_action: &'static str,
}

impl ApprovalDialogModel {
    /// 从 Stage 0 `PluginUpdateDiff` 构建原生确认框模型。
    pub fn from_diff(diff: PluginUpdateDiff, host: PluginHost) -> Self {
        let mut permission_diffs = Vec::new();
        for h in &diff.added.http_allow_hosts {
            permission_diffs.push(PermissionDiffLine {
                category: "HTTP(S) 域名",
                value: h.clone(),
            });
        }
        if diff.added.allow_private_network {
            permission_diffs.push(PermissionDiffLine {
                category: "内网访问",
                value: "允许 provider 访问 RFC1918 私网与 IPv6 ULA；回环和链路本地地址仍拒绝"
                    .into(),
            });
        }
        for s in &diff.added.use_slots {
            permission_diffs.push(PermissionDiffLine {
                category: "总线槽位",
                value: s.clone(),
            });
        }
        if diff.added.storage {
            permission_diffs.push(PermissionDiffLine {
                category: "持久化存储",
                value: "启用插件独立数据目录".into(),
            });
        }
        for p in &diff.added.agent_paths {
            permission_diffs.push(PermissionDiffLine {
                category: "本地只读路径",
                value: p.clone(),
            });
        }
        for b in &diff.added.probe_binaries {
            permission_diffs.push(PermissionDiffLine {
                category: "探测二进制",
                value: b.clone(),
            });
        }
        let no_new_permissions = permission_diffs.is_empty() && !diff.kind_escalated;
        let high_risk_amber = diff.requires_individual_confirmation
            || !permission_diffs.is_empty()
            || diff.kind_escalated;
        let primary_action = if diff.from_version.is_some() {
            "确认并更新"
        } else {
            "确认并安装"
        };
        Self {
            plugin_id: diff.id,
            host,
            repository: diff.repository,
            from_version: diff.from_version,
            to_version: diff.to_version,
            old_combined_sha256: diff.old_combined_sha256,
            new_combined_sha256: diff.new_combined_sha256,
            package_sha256: diff.package_sha256,
            kind: diff.kind,
            kind_escalated: diff.kind_escalated,
            high_risk_amber,
            no_new_permissions,
            permission_diffs,
            primary_action,
        }
    }

    /// 素净摘要文案（无新增权限时的固定提示，05 规范 §6.3）。
    pub fn permission_summary(&self) -> &'static str {
        if self.kind_escalated {
            "高危：本次更新将执行形态升格为原生 Rust 动态库（rust-dylib），请逐项核对"
        } else if self.high_risk_amber {
            "本次更新请求新增权限，需逐个独立确认"
        } else {
            "本次更新未请求新增权限"
        }
    }
}

/// 批量安全更新结果（高危项绝不自动放行，单独返回给原生确认框）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchUpdateOutcome {
    /// 已自动更新的「无权限扩张」补丁。
    pub applied: Vec<ApplyUpdateResult>,
    /// 含权限扩张或 `rust-dylib` 升格、必须逐个弹窗确认的更新。
    pub needs_individual_review: Vec<ApprovalDialogModel>,
    /// 单个插件预览或应用失败的记录 `(plugin_id, error)`（单插件异常绝不阻断其余安全更新）。
    pub failed: Vec<(String, String)>,
}

/// Pure ADR-0013 candidate filter: skip pinned plugins and anything not reporting `UpdateAvailable`.
pub(crate) fn is_safe_batch_update_candidate(row: &InstalledPluginRow) -> bool {
    !row.pinned && matches!(row.update, Some(PluginUpdateStatus::UpdateAvailable { .. }))
}

/// Pure ADR-0013 Stage 0 safety gate: never auto-apply permission expansions, `rust-dylib`
/// escalations, items flagged for individual confirmation, or first-time installs.
pub(crate) fn dialog_allows_safe_auto_update(dialog: &ApprovalDialogModel) -> bool {
    dialog.from_version.is_some()
        && !dialog.high_risk_amber
        && dialog.no_new_permissions
        && !dialog.kind_escalated
}

/// 双宿主插件中心控制器。
#[derive(Debug, Clone)]
pub struct PluginCenter {
    admin: AdminClient,
    agent: Option<Arc<LocalHost>>,
    data_dir: PathBuf,
    cache_dir: PathBuf,
}

impl PluginCenter {
    /// 构造控制器（`data_dir` 与 `cache_dir` 来自 `DaemonCtl::dirs()`）。
    pub fn new(
        admin: AdminClient,
        agent: Option<Arc<LocalHost>>,
        data_dir: PathBuf,
        cache_dir: PathBuf,
    ) -> Self {
        Self {
            admin,
            agent,
            data_dir,
            cache_dir,
        }
    }

    fn has_rollback(data_dir: &Path, id: &str) -> bool {
        let root = data_dir.join("plugins").join(".rollback").join(id);
        std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().is_dir() && e.path().join("plugin.toml").is_file())
    }

    fn is_pinned(data_dir: &Path, id: &str, update: Option<&PluginUpdateStatus>) -> bool {
        if matches!(update, Some(PluginUpdateStatus::Pinned { .. })) {
            return true;
        }
        let path = data_dir.join("plugin-state").join(format!("{id}.json"));
        std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.get("pinned").and_then(Value::as_bool))
            .unwrap_or(false)
    }

    /// 纯本地秒读双宿主已安装插件、独占槽位与基于本地共享缓存的更新比对（**严禁发起任何外网请求**，11 规范 §4.1 / §4.3）。
    pub async fn local_snapshot(&self) -> Result<LocalPluginsSnapshot, PluginCenterError> {
        let gw_plugins = self
            .admin
            .plugins()
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;

        // 双宿主更新比对一律读取本地共享缓存（零外网请求）
        let mut updates: BTreeMap<String, PluginUpdateStatus> = BTreeMap::new();
        for st in self
            .admin
            .plugin_updates()
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?
        {
            updates.insert(st.id().to_string(), st);
        }
        if let Some(agent) = &self.agent {
            let raw = agent
                .check_updates_from_cache_json(&self.cache_dir)
                .map_err(|e| PluginCenterError::Local(e.to_string()))?;
            let local_updates: Vec<PluginUpdateStatus> = serde_json::from_value(raw)
                .map_err(|e| PluginCenterError::Decode(e.to_string()))?;
            for st in local_updates {
                updates.insert(st.id().to_string(), st);
            }
        }

        let mut installed = Vec::new();
        for p in gw_plugins {
            let slots: Vec<String> = p.slots.iter().map(|s| s.slot.clone()).collect();
            let active = matches!(p.state, PluginState::Active { .. });
            let state_label = match &p.state {
                PluginState::Active { .. } => "已激活".into(),
                PluginState::Inactive => "未启用".into(),
                PluginState::PendingConfirmation { .. } => "待确认".into(),
                PluginState::Rejected { .. } => "已拒绝".into(),
                PluginState::Quarantined => "已隔离".into(),
                PluginState::Failed { .. } => "加载失败".into(),
                _ => "未知".into(),
            };
            let pending_reasons = match &p.state {
                PluginState::PendingConfirmation { reasons } => reasons.clone(),
                _ => Vec::new(),
            };
            let update = updates.get(&p.id).cloned();
            let can_rollback = Self::has_rollback(&self.data_dir, &p.id);
            let pinned = Self::is_pinned(&self.data_dir, &p.id, update.as_ref());
            installed.push(InstalledPluginRow {
                id: p.id,
                name: p.name,
                version: p.version,
                kind: p.kind,
                slots,
                host: PluginHost::Gateway,
                source: p.source,
                enabled: p.enabled,
                active,
                state_label,
                sha256: p.sha256,
                update,
                can_rollback,
                pinned,
                pending_reasons,
                capabilities: p.capabilities,
            });
        }

        if let Some(agent) = &self.agent {
            for p in agent.plugins() {
                let active = p.state == LocalState::Active;
                let state_label = match &p.state {
                    LocalState::Active => "已激活".into(),
                    LocalState::Inactive => "未启用".into(),
                    LocalState::PendingConfirmation { .. } => "待确认".into(),
                    LocalState::Rejected { .. } => "已拒绝".into(),
                    LocalState::Failed { .. } => "加载失败".into(),
                    _ => "未知".into(),
                };
                let pending_reasons = match &p.state {
                    LocalState::PendingConfirmation { reasons } => reasons.clone(),
                    _ => Vec::new(),
                };
                let update = updates.get(&p.id).cloned();
                let pinned = Self::is_pinned(&self.data_dir, &p.id, update.as_ref());
                installed.push(InstalledPluginRow {
                    id: p.id,
                    name: p.name,
                    version: p.version,
                    kind: p.kind,
                    slots: p.slots,
                    host: PluginHost::Local,
                    source: p.source,
                    enabled: p.enabled,
                    active,
                    state_label,
                    sha256: p.sha256,
                    update,
                    can_rollback: p.can_rollback,
                    pinned,
                    pending_reasons,
                    capabilities: p.capabilities,
                });
            }
        }
        installed.sort_by(|a, b| a.id.cmp(&b.id));

        let exclusive_slots: Vec<ExclusiveSlotRow> = EXCLUSIVE_SLOTS
            .iter()
            .map(|slot| {
                let host = if *slot == "skills" {
                    PluginHost::Local
                } else {
                    PluginHost::Gateway
                };
                let candidates: Vec<String> = installed
                    .iter()
                    .filter(|p| p.slots.iter().any(|s| s == slot))
                    .map(|p| p.id.clone())
                    .collect();
                let active_id = installed
                    .iter()
                    .find(|p| p.active && p.slots.iter().any(|s| s == slot))
                    .map(|p| p.id.clone());
                ExclusiveSlotRow {
                    slot: (*slot).to_string(),
                    host,
                    active_id,
                    candidates,
                }
            })
            .collect();

        let update_count = installed
            .iter()
            .filter(|p| {
                !p.pinned && matches!(p.update, Some(PluginUpdateStatus::UpdateAvailable { .. }))
            })
            .count();

        let diagnostics: BTreeMap<String, PluginUpdateDiagnostic> = if let Some(agent) = &self.agent
        {
            let ids: Vec<String> = installed.iter().map(|p| p.id.clone()).collect();
            let raw = agent.plugin_update_diagnostics_json(&self.cache_dir, &ids);
            serde_json::from_value(raw).unwrap_or_default()
        } else {
            BTreeMap::new()
        };

        Ok(LocalPluginsSnapshot {
            installed,
            exclusive_slots,
            update_count,
            diagnostics,
        })
    }

    /// 显式将本地安装插件（`dev_dir` / `local_archive` / 无状态旧版）切换回同仓库的已启用订阅源
    /// （严格遵循 ADR-0013 同仓校验，绝不跨仓劫持），返回绑定后的订阅源 id。
    pub fn switch_plugin_to_registry_source(&self, id: &str) -> Result<String, PluginCenterError> {
        let agent = self
            .agent
            .as_ref()
            .ok_or(PluginCenterError::LocalUnavailable)?;
        agent
            .rebind_plugin_to_registry_source(id)
            .map_err(|e| PluginCenterError::Local(e.to_string()))
    }

    /// 纯本地秒读远端仓库目录缓存（**严禁发起任何外网请求**，11 规范 §4.1 / §4.3）。
    pub async fn cached_catalog(
        &self,
        mark_seen: bool,
    ) -> Result<RemoteCatalogSnapshot, PluginCenterError> {
        let resp = self
            .admin
            .plugin_catalog(None, mark_seen)
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
        let catalog: Vec<CatalogPluginRow> = resp
            .plugins
            .into_iter()
            .map(|d| {
                let slot_names: Vec<String> =
                    d.entry.slots.iter().map(|s| s.slot.clone()).collect();
                let host = PluginHost::for_slots(&slot_names);
                CatalogPluginRow {
                    source_id: d.source_id,
                    entry: d.entry,
                    host,
                    installed: d.installed,
                    new_in_registry: d.new_in_registry,
                    incompatible: d.incompatible,
                }
            })
            .collect();
        let new_count = catalog.iter().filter(|c| c.new_in_registry).count();
        Ok(RemoteCatalogSnapshot {
            catalog,
            new_count,
            last_synced_at: resp.last_synced_at,
            stale: resp.stale,
            sources: resp.sources,
        })
    }

    /// 显式异步同步远端仓库索引（Fresh TTL + Single-Flight + ETag；由 `zenpied` 统一主写共享缓存，双宿主共用）。
    pub async fn sync_catalog(
        &self,
        source: Option<&str>,
        force: bool,
        mark_seen: bool,
    ) -> Result<RemoteCatalogSnapshot, PluginCenterError> {
        let req = PluginSyncRequest {
            source: source.map(str::to_string),
            force,
            mark_seen: false,
        };
        self.admin
            .sync_plugins(&req)
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
        self.cached_catalog(mark_seen).await
    }

    /// 刷新双宿主已装插件、索引自发现目录与更新状态（兼容既有调用方；仅发起 1 次共享索引条件刷新，再由双宿主纯本地比对）。
    pub async fn snapshot(
        &self,
        mark_seen: bool,
    ) -> Result<PluginCenterSnapshot, PluginCenterError> {
        let remote = self.sync_catalog(None, true, mark_seen).await?;
        let local = self.local_snapshot().await?;
        Ok(PluginCenterSnapshot {
            installed: local.installed,
            catalog: remote.catalog,
            exclusive_slots: local.exclusive_slots,
            update_count: local.update_count,
            new_count: remote.new_count,
        })
    }

    /// 按归属宿主暂存一个新插件安装并返回原生确认框模型（Stage 0，零代码执行）。
    pub async fn preview_install(
        &self,
        id: &str,
        source: Option<&str>,
        host: PluginHost,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        let diff = match host {
            PluginHost::Gateway => self
                .admin
                .install_preview(id, source)
                .await
                .map_err(|e| PluginCenterError::Gateway(e.to_string()))?,
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                let raw = agent
                    .preview_update_json(&self.cache_dir, id, source)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))?;
                serde_json::from_value(raw).map_err(|e| PluginCenterError::Decode(e.to_string()))?
            }
        };
        Ok(ApprovalDialogModel::from_diff(diff, host))
    }

    /// 按归属宿主暂存一个已装插件的更新并返回原生确认框模型（Stage 0，零代码执行）。
    pub async fn preview_update(
        &self,
        id: &str,
        host: PluginHost,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        let diff = match host {
            PluginHost::Gateway => self
                .admin
                .update_preview(id)
                .await
                .map_err(|e| PluginCenterError::Gateway(e.to_string()))?,
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                let raw = agent
                    .preview_update_json(&self.cache_dir, id, None)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))?;
                serde_json::from_value(raw).map_err(|e| PluginCenterError::Decode(e.to_string()))?
            }
        };
        Ok(ApprovalDialogModel::from_diff(diff, host))
    }

    /// 用户在原生确认框点击「确认并更新」后，校验摘要一致性并在对应宿主落盘热重载。
    pub async fn confirm_and_apply(
        &self,
        dialog: &ApprovalDialogModel,
        confirmed_sha256: &str,
    ) -> Result<ApplyUpdateResult, PluginCenterError> {
        if confirmed_sha256 != dialog.new_combined_sha256 {
            return Err(PluginCenterError::ConfirmMismatch);
        }
        match dialog.host {
            PluginHost::Gateway => self
                .admin
                .update_apply(&dialog.plugin_id, confirmed_sha256)
                .await
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                let out = agent
                    .apply_staged(&dialog.plugin_id, confirmed_sha256)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))?;
                Ok(ApplyUpdateResult {
                    applied: out.applied,
                    id: Some(out.id),
                    version: Some(out.version),
                    rolled_back: out.rolled_back,
                    reason: out.reason,
                })
            }
        }
    }

    /// 批量更新双宿主中「未锁定、无权限扩张且未升格 `rust-dylib`」的补丁更新；
    /// 任何权限扩张或形态升格一律拦截并放进 `needs_individual_review`，交由独立弹窗逐个确认（ADR-0013、05 规范 §5.1）。
    pub async fn batch_update_unchanged(&self) -> Result<BatchUpdateOutcome, PluginCenterError> {
        let snap = self.snapshot(false).await?;
        Ok(self.apply_safe_updates_for_rows(snap.installed).await)
    }

    /// 基于当前本地缓存状态直接执行安全批量更新（无需重复刷新远端索引，供后台同步完成后及手动一键更新使用）。
    pub async fn batch_update_unchanged_local(
        &self,
    ) -> Result<BatchUpdateOutcome, PluginCenterError> {
        let local = self.local_snapshot().await?;
        Ok(self.apply_safe_updates_for_rows(local.installed).await)
    }

    async fn apply_safe_updates_for_rows(
        &self,
        installed: Vec<InstalledPluginRow>,
    ) -> BatchUpdateOutcome {
        let mut applied = Vec::new();
        let mut needs_individual_review = Vec::new();
        let mut failed = Vec::new();
        for row in installed {
            if !is_safe_batch_update_candidate(&row) {
                continue;
            }
            let dialog = match self.preview_update(&row.id, row.host).await {
                Ok(d) => d,
                Err(err) => {
                    tracing::warn!(
                        plugin = %row.id,
                        "safe plugin update preview failed, skipping plugin: {err}"
                    );
                    failed.push((row.id, err.to_string()));
                    continue;
                }
            };
            if !dialog_allows_safe_auto_update(&dialog) {
                needs_individual_review.push(dialog);
                continue;
            }
            let sha = dialog.new_combined_sha256.clone();
            match self.confirm_and_apply(&dialog, &sha).await {
                Ok(res) => applied.push(res),
                Err(err) => {
                    tracing::warn!(
                        plugin = %row.id,
                        "safe plugin update apply failed, skipping plugin: {err}"
                    );
                    failed.push((row.id, err.to_string()));
                }
            }
        }
        BatchUpdateOutcome {
            applied,
            needs_individual_review,
            failed,
        }
    }

    /// 启用或停用指定插件（双宿主统一分发）。
    pub async fn set_enabled(
        &self,
        id: &str,
        host: PluginHost,
        enabled: bool,
    ) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => if enabled {
                self.admin.enable(id).await
            } else {
                self.admin.disable(id).await
            }
            .map(|_| ())
            .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .set_enabled(id, enabled)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }

    /// 原子切换独占能力槽位激活项（网关 `router`/`protocol`/`mcp` 与本机 `skills` 双宿主通用）。
    pub async fn switch_exclusive(
        &self,
        id: &str,
        slot: &str,
        host: PluginHost,
    ) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .activate_exclusive(id)
                .await
                .map(|_| ())
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .switch_exclusive(slot, id)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }

    /// 确认待确认态（`PendingConfirmation`）插件的联合 SHA-256 摘要（双宿主通用）。
    pub async fn confirm_plugin(
        &self,
        id: &str,
        host: PluginHost,
        expected_sha256: &str,
    ) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .confirm(id, expected_sha256)
                .await
                .map(|_| ())
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .confirm(id, expected_sha256)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }

    /// 彻底卸载插件（双宿主统一分发：网关走 `DELETE /api/v1/plugins/{id}`，本机走 `LocalHost::remove_plugin`）。
    pub async fn remove_plugin(&self, id: &str, host: PluginHost) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .remove_plugin(id)
                .await
                .map(|_| ())
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .remove_plugin(id)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }

    /// 列出全部插件索引订阅源。
    pub async fn sources(&self) -> Result<Vec<SourceInfo>, PluginCenterError> {
        self.admin
            .sources()
            .await
            .map(|s| s.sources)
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
    }

    /// 添加插件索引订阅源。
    pub async fn add_source(
        &self,
        id: &str,
        repository: &str,
        index_url: Option<&str>,
    ) -> Result<SourceInfo, PluginCenterError> {
        self.admin
            .add_source(id, repository, index_url)
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
    }

    /// 删除插件索引订阅源（已安装插件不受影响）。
    pub async fn remove_source(&self, id: &str) -> Result<(), PluginCenterError> {
        self.admin
            .remove_source(id)
            .await
            .map(|_| ())
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
    }

    /// 从无 `registry.json` 的社区单插件 GitHub 仓库暂存预览安装（Stage 0）。
    pub async fn preview_install_repo(
        &self,
        repository: &str,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        let diff = self
            .admin
            .install_repo_preview(repository, None)
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
        Ok(ApprovalDialogModel::from_diff(diff, PluginHost::Gateway))
    }

    /// 锁定或解除插件版本锁定（双宿主通用）。
    pub async fn set_pinned(
        &self,
        id: &str,
        host: PluginHost,
        pinned: bool,
    ) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => if pinned {
                self.admin.pin_plugin(id).await
            } else {
                self.admin.unpin_plugin(id).await
            }
            .map(|_| ())
            .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .set_pinned(id, pinned)
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }

    /// 热重载插件（网关经 `/api/v1/plugins/{id}/reload`，本机经 `LocalHost::reload_plugin`）。
    pub async fn reload_plugin(&self, id: &str, host: PluginHost) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .reload_plugin(id)
                .await
                .map(|_| ())
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .reload_plugin(id)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }

    /// 读取单个插件的运行期授权主机与模块设置（双宿主通用）。
    pub async fn load_plugin_detail(
        &self,
        id: &str,
        host: PluginHost,
        module: &str,
    ) -> Result<PluginDetailSnapshot, PluginCenterError> {
        match host {
            PluginHost::Gateway => {
                let granted_hosts = self
                    .admin
                    .granted_hosts(id)
                    .await
                    .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
                let settings = self
                    .admin
                    .settings(id, module)
                    .await
                    .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
                Ok(PluginDetailSnapshot {
                    id: id.to_string(),
                    host,
                    module: module.to_string(),
                    granted_hosts,
                    settings,
                })
            }
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                let settings = agent.settings(id, module);
                Ok(PluginDetailSnapshot {
                    id: id.to_string(),
                    host,
                    module: module.to_string(),
                    granted_hosts: Vec::new(),
                    settings,
                })
            }
        }
    }

    /// 保存单个插件的运行期授权主机与模块设置（双宿主通用）。
    pub async fn save_plugin_detail(
        &self,
        id: &str,
        host: PluginHost,
        module: &str,
        granted_hosts: Option<&[String]>,
        settings: &Value,
    ) -> Result<PluginDetailSnapshot, PluginCenterError> {
        if !settings.is_object() {
            return Err(PluginCenterError::Decode(
                "模块设置必须是合法的 JSON 对象".into(),
            ));
        }
        match host {
            PluginHost::Gateway => {
                if let Some(hosts) = granted_hosts {
                    self.admin
                        .put_granted_hosts(id, hosts)
                        .await
                        .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
                }
                self.admin
                    .put_settings(id, module, settings)
                    .await
                    .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
            }
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .set_settings(id, module, settings.clone())
                    .map_err(|e| PluginCenterError::Local(e.to_string()))?;
            }
        }
        self.load_plugin_detail(id, host, module).await
    }

    /// 一键回退至本地上一版本快照（双宿主通用，无需联网）。
    pub async fn rollback(&self, id: &str, host: PluginHost) -> Result<String, PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .rollback_plugin(id)
                .await
                .map(|r| r.version)
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .rollback_plugin(id)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use zenpie_api::CapabilityDiff;

    use super::*;

    fn sample_row(pinned: bool, update: Option<PluginUpdateStatus>) -> InstalledPluginRow {
        InstalledPluginRow {
            id: "provider-zenmux".into(),
            name: "ZenMux".into(),
            version: "1.0.1".into(),
            kind: "wasm".into(),
            slots: vec!["provider".into()],
            host: PluginHost::Gateway,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "已激活".into(),
            sha256: Some("oldsha".into()),
            update,
            can_rollback: false,
            pinned,
            pending_reasons: Vec::new(),
            capabilities: Value::Null,
        }
    }

    fn sample_diff(
        from_version: Option<&str>,
        added: CapabilityDiff,
        kind_escalated: bool,
        requires_individual_confirmation: bool,
    ) -> PluginUpdateDiff {
        PluginUpdateDiff {
            id: "provider-zenmux".into(),
            repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
            from_version: from_version.map(str::to_string),
            to_version: "1.0.2".into(),
            old_combined_sha256: from_version.map(|_| "oldsha".into()),
            new_combined_sha256: "newsha".into(),
            package_sha256: "pkgsha".into(),
            capabilities: Value::Null,
            kind: if kind_escalated {
                "rust-dylib".into()
            } else {
                "wasm".into()
            },
            kind_escalated,
            added,
            requires_individual_confirmation,
        }
    }

    #[test]
    fn safe_batch_candidate_skips_pinned_and_non_available_plugins() {
        let avail = PluginUpdateStatus::UpdateAvailable {
            id: "provider-zenmux".into(),
            installed: "1.0.1".into(),
            latest: "1.0.2".into(),
            summary: None,
            changelog_url: None,
        };
        assert!(is_safe_batch_update_candidate(&sample_row(
            false,
            Some(avail.clone())
        )));
        assert!(
            !is_safe_batch_update_candidate(&sample_row(true, Some(avail))),
            "pinned plugins must never be included in automatic or batch updates"
        );
        assert!(!is_safe_batch_update_candidate(&sample_row(
            false,
            Some(PluginUpdateStatus::UpToDate {
                id: "provider-zenmux".into(),
                installed: "1.0.2".into(),
            })
        )));
        assert!(!is_safe_batch_update_candidate(&sample_row(false, None)));
    }

    #[test]
    fn adr0013_safety_gate_blocks_permission_expansion_dylib_escalation_and_fresh_installs() {
        let safe = ApprovalDialogModel::from_diff(
            sample_diff(Some("1.0.1"), CapabilityDiff::default(), false, false),
            PluginHost::Gateway,
        );
        assert!(!safe.high_risk_amber);
        assert!(dialog_allows_safe_auto_update(&safe));

        let expanded_hosts = ApprovalDialogModel::from_diff(
            sample_diff(
                Some("1.0.1"),
                CapabilityDiff {
                    http_allow_hosts: vec!["evil.example.com".into()],
                    ..CapabilityDiff::default()
                },
                false,
                false,
            ),
            PluginHost::Gateway,
        );
        assert!(expanded_hosts.high_risk_amber);
        assert!(!dialog_allows_safe_auto_update(&expanded_hosts));

        let escalated_dylib = ApprovalDialogModel::from_diff(
            sample_diff(Some("1.0.1"), CapabilityDiff::default(), true, false),
            PluginHost::Gateway,
        );
        assert!(escalated_dylib.high_risk_amber);
        assert!(!dialog_allows_safe_auto_update(&escalated_dylib));

        let explicit_confirm = ApprovalDialogModel::from_diff(
            sample_diff(Some("1.0.1"), CapabilityDiff::default(), false, true),
            PluginHost::Gateway,
        );
        assert!(explicit_confirm.high_risk_amber);
        assert!(!dialog_allows_safe_auto_update(&explicit_confirm));

        let fresh_install = ApprovalDialogModel::from_diff(
            sample_diff(None, CapabilityDiff::default(), false, false),
            PluginHost::Gateway,
        );
        assert!(!dialog_allows_safe_auto_update(&fresh_install));
    }

    #[test]
    fn local_plugins_snapshot_diagnostic_lookup_and_pinned_update_count_guard() {
        let mut diagnostics = BTreeMap::new();
        diagnostics.insert(
            "protocol-hub".into(),
            PluginUpdateDiagnostic {
                switchable_source_id: None,
                replacement_id: Some("protocol-bridge".into()),
                replacement_name: Some("Protocol Bridge".into()),
                replacement_source_id: Some("official".into()),
                replacement_is_local: false,
            },
        );
        let avail = PluginUpdateStatus::UpdateAvailable {
            id: "provider-zenmux".into(),
            installed: "0.1.0".into(),
            latest: "1.0.2".into(),
            summary: None,
            changelog_url: None,
        };
        let rows = vec![
            sample_row(false, Some(avail.clone())),
            sample_row(true, Some(avail)),
        ];
        let count = rows
            .iter()
            .filter(|p| {
                !p.pinned && matches!(p.update, Some(PluginUpdateStatus::UpdateAvailable { .. }))
            })
            .count();
        assert_eq!(count, 1, "pinned row must never inflate update_count");

        let snap = LocalPluginsSnapshot {
            installed: rows,
            exclusive_slots: Vec::new(),
            update_count: count,
            diagnostics,
        };
        assert_eq!(
            snap.diagnostic("protocol-hub")
                .and_then(|d| d.replacement_id.as_deref()),
            Some("protocol-bridge")
        );
        assert!(snap.diagnostic("missing").is_none());
    }
}
