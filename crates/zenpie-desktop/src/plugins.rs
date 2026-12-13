//! 桌面端「插件管理」双宿主控制器与状态模型（05-plugin-discovery-update.md §6.3 / §7）。
//!
//! 协同后台服务（`AdminClient`）与桌面端本机插件环境（`zenpie-agent::LocalHost`）：
//! - 统一汇总新上架插件发现（只展示不自动安装）、已安装插件一句话简介与双宿主更新计数；
//! - 生成系统级不可伪造的原生安装/更新权限确认模型（双 SHA-256 + 逐项权限变更 + 高风险提示）；
//! - 常规插件批量更新严格只放行「无需新增权限且未切换 `rust-dylib`」的更新，其余留待逐个确认；
//! - 支持双宿主平滑更新、单仓库自动识别后台/本机插件、保留 `data/` 与一键回退至上一版本快照。

pub(crate) mod icons;
mod ops;
mod preview;

pub use preview::*;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::client::AdminClient;
use serde_json::Value;
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    PluginState, PluginSyncRequest, PluginUpdateStatus, RegistryEntryInfo, SourceInfo,
    SourceSyncInfo,
};

/// 四个核心组件（独占槽位：`router` / `protocol` / `mcp` / `skills`）。
pub const EXCLUSIVE_SLOTS: [&str; 4] = ["router", "protocol", "mcp", "skills"];

/// 插件所属运行环境。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PluginHost {
    /// 后台服务（`router` / `protocol` / `mcp` / `provider` / `tools` / `middleware` / `observer`）。
    Gateway,
    /// 本机环境（`zenpie-agent`：`skills` / `agent`）。
    Local,
}

impl PluginHost {
    /// 根据槽位列表判定归属运行环境。
    pub fn for_slots(slots: &[String]) -> Self {
        if slots.iter().any(|s| s == "skills" || s == "agent") {
            Self::Local
        } else {
            Self::Gateway
        }
    }

    /// 平实中文归属标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::Gateway => "后台服务",
            Self::Local => "本机",
        }
    }
}

/// 插件管理错误。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PluginCenterError {
    /// 后台服务管理接口请求失败。
    #[error("后台服务请求失败：{0}")]
    Gateway(String),
    /// 本机插件环境运行异常。
    #[error("本机插件环境异常：{0}")]
    Local(String),
    /// 本机插件环境未启用或当前正在管理远程服务器。
    #[error("本机插件环境未就绪")]
    LocalUnavailable,
    /// 用户确认的校验摘要与待应用版本不一致（防 TOCTOU）。
    #[error("安装包校验摘要已变化，请重新打开确认框核对")]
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
    /// 所属运行环境。
    pub host: PluginHost,
    /// 来源标签。
    pub source: String,
    /// 是否启用。
    pub enabled: bool,
    /// 当前是否处于激活运行态。
    pub active: bool,
    /// 平实状态文案。
    pub state_label: String,
    /// 完整校验摘要（用于待确认权限时直接确认）。
    pub sha256: Option<String>,
    /// 更新检查结果。
    pub update: Option<PluginUpdateStatus>,
    /// 是否有本地上一版本快照可供一键回退。
    pub can_rollback: bool,
    /// 是否已锁定版本（不纳入自动更新）。
    pub pinned: bool,
    /// 待确认权限原因列表（非空表示当前处于 `PendingConfirmation`）。
    pub pending_reasons: Vec<String>,
    /// 清单声明的权限能力（供详情抽屉只读展示）。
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
    /// 所属运行环境。
    pub host: PluginHost,
    /// 声明槽位。
    pub slots: Vec<String>,
    /// 当前是否处于激活态。
    pub active: bool,
}

/// 单个插件的「设置与详情」抽屉快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDetailSnapshot {
    /// 插件 id。
    pub id: String,
    /// 所属运行环境。
    pub host: PluginHost,
    /// 模块名（默认 `"default"`）。
    pub module: String,
    /// 后台服务运行期额外允许访问的域名（本机插件为空）。
    pub granted_hosts: Vec<String>,
    /// 当前模块设置 JSON 对象。
    pub settings: Value,
}

/// 插件管理抽屉异步请求（插件来源 / 单仓库安装 / 设置与详情）。
#[derive(Debug, Clone)]
pub enum PluginDrawerRequest {
    /// 读取全部插件来源清单。
    ListSources,
    /// 添加自定义插件来源。
    AddSource {
        /// 来源标识。
        id: String,
        /// 仓库地址（https）。
        repository: String,
        /// 可选自定义 `registry.json` URL。
        index_url: Option<String>,
    },
    /// 移除插件来源。
    RemoveSource {
        /// 来源标识。
        id: String,
    },
    /// 从无 `registry.json` 的社区单插件 GitHub 仓库暂存预览安装。
    PreviewInstallRepo {
        /// 仓库地址（https）。
        repository: String,
    },
    /// 读取单个插件的授权域名与模块设置。
    LoadDetail {
        /// 插件 id。
        id: String,
        /// 所属运行环境。
        host: PluginHost,
        /// 模块名。
        module: String,
    },
    /// 保存单个插件的授权域名与模块设置。
    SaveDetail {
        /// 插件 id。
        id: String,
        /// 所属运行环境。
        host: PluginHost,
        /// 模块名。
        module: String,
        /// 后台服务插件的新授权域名列表（本机插件为 `None`）。
        granted_hosts: Option<Vec<String>>,
        /// 新的模块设置 JSON 对象。
        settings: Value,
    },
}

/// 插件管理抽屉异步响应。
#[derive(Debug, Clone)]
pub enum PluginDrawerResponse {
    /// 插件来源列表。
    Sources(Vec<SourceInfo>),
    /// 单仓库暂存预览已推送至原生权限确认框。
    PreviewReady,
    /// 单个插件的权限与设置快照。
    Detail(PluginDetailSnapshot),
}

/// 插件管理界面派发的可观测动作（用于无头 UI 集成测试验证抽屉与卡片交互闭环）。
#[derive(Debug)]
pub enum PluginDispatchedEvent {
    /// 抽屉请求（读取/保存详情、管理来源、单仓库预览）。
    DrawerAction {
        /// 请求体。
        request: PluginDrawerRequest,
        /// 响应回传通道。
        reply: oneshot::Sender<Result<PluginDrawerResponse, String>>,
    },
    /// 调用插件声明式 `ActionSpec`。
    InvokeAction {
        /// 插件 id。
        plugin_id: String,
        /// 动作 id。
        action_id: String,
        /// 输入载荷。
        payload: Value,
    },
    /// 请求加载插件声明式 UI。
    LoadUi(String),
    /// 请求同步插件市场索引 `(force, mark_seen)`。
    SyncCatalog {
        /// 是否强制联网刷新。
        force: bool,
        /// 是否标记新插件已读。
        mark_seen: bool,
    },
    /// 请求预览安装市场插件。
    PreviewInstall {
        /// 插件 id。
        id: String,
        /// 插件来源 id。
        source: Option<String>,
        /// 目标运行环境。
        host: PluginHost,
    },
    /// 请求预览更新已安装插件。
    PreviewUpdate {
        /// 插件 id。
        id: String,
        /// 目标运行环境。
        host: PluginHost,
    },
    /// 请求一键更新常规插件。
    ApplySafeUpdates,
}

/// 插件详情抽屉内部运行态只读快照（用于无头 UI 集成测试断言加载、超时、防覆盖与切页防串页）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginInspectorDebugSnapshot {
    /// 当前抽屉绑定的插件 id。
    pub loaded_plugin_id: String,
    /// 是否正在读写后台配置。
    pub busy: bool,
    /// 当前设置是否已成功读回（未读回时禁止保存以防覆盖）。
    pub detail_loaded: bool,
    /// 当前错误横幅文案。
    pub error: Option<String>,
    /// 当前成功提示文案。
    pub notice: Option<String>,
    /// 原始 JSON 编辑器当前文本。
    pub raw_json_text: String,
    /// 底部开发者原始设置区是否展开。
    pub show_raw_json: bool,
}

/// 插件管理 UI 集成测试事件接收器。
#[derive(Debug)]
pub struct PluginSessionTap {
    rx: mpsc::UnboundedReceiver<PluginDispatchedEvent>,
}

impl PluginSessionTap {
    pub(crate) fn new(rx: mpsc::UnboundedReceiver<PluginDispatchedEvent>) -> Self {
        Self { rx }
    }

    /// 非阻塞读取下一条事件。
    pub fn try_recv(&mut self) -> Option<PluginDispatchedEvent> {
        self.rx.try_recv().ok()
    }
}

/// 核心组件（独占槽位）状态栏的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExclusiveSlotRow {
    /// 槽位名（`router` / `protocol` / `mcp` / `skills`）。
    pub slot: String,
    /// 所属运行环境。
    pub host: PluginHost,
    /// 当前启用中的插件 id。
    pub active_id: Option<String>,
    /// 已安装的同槽位候选插件 id 列表。
    pub candidates: Vec<String>,
}

/// 插件市场目录的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogPluginRow {
    /// 插件来源 id。
    pub source_id: String,
    /// 索引条目元数据。
    pub entry: RegistryEntryInfo,
    /// 目标运行环境。
    pub host: PluginHost,
    /// 缓存记录中是否已安装（UI 展示时始终再与 `LocalPluginsSnapshot` 实时核对）。
    pub installed: bool,
    /// 新上架未读标记（绝不自动安装）。
    pub new_in_registry: bool,
    /// 不兼容原因。
    pub incompatible: Option<String>,
}

/// 单个已安装插件的更新诊断与迁移提示。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginUpdateDiagnostic {
    /// 当本地安装插件声明的仓库严格匹配已添加插件来源时，记录可一键切换的来源 id。
    #[serde(default)]
    pub switchable_source_id: Option<String>,
    /// 当旧插件已更名或被取代（如 `protocol-hub` -> `protocol-bridge`）时，记录替代插件 id。
    #[serde(default)]
    pub replacement_id: Option<String>,
    /// 替代插件展示名称。
    #[serde(default)]
    pub replacement_name: Option<String>,
    /// 提供替代插件的来源 id。
    #[serde(default)]
    pub replacement_source_id: Option<String>,
    /// 替代插件是否属于本机环境（`skills` / `agent`）。
    #[serde(default)]
    pub replacement_is_local: bool,
}

/// 本机已安装插件与核心组件快照（纯本地确定性状态，严禁依赖外网）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalPluginsSnapshot {
    /// 双宿主已安装插件合并列表。
    pub installed: Vec<InstalledPluginRow>,
    /// 4 个核心组件槽位状态。
    pub exclusive_slots: Vec<ExclusiveSlotRow>,
    /// 可升级未锁定插件数。
    pub update_count: usize,
    /// 按插件 id 索引的更新诊断与迁移提示。
    pub diagnostics: BTreeMap<String, PluginUpdateDiagnostic>,
    /// 按插件 id 索引的一句话功能简介（直接取自 `PluginInfo.description` 与 `LocalPlugin.description`）。
    pub descriptions: BTreeMap<String, String>,
    /// 按插件 id 索引的安全 SVG 图标源码（直接取自已安装插件的 `icon.svg`）。
    pub icons: BTreeMap<String, String>,
}

impl LocalPluginsSnapshot {
    /// 查询指定插件的可操作更新诊断。
    pub fn diagnostic(&self, id: &str) -> Option<&PluginUpdateDiagnostic> {
        self.diagnostics.get(id)
    }

    /// 查询指定已安装插件自身的清单简介（若为空返回 `None`）。
    pub fn description(&self, id: &str) -> Option<&str> {
        self.descriptions
            .get(id)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// 解析已安装插件的功能简介：优先使用已安装清单简介，缺失时自动回退至插件市场目录中的同 ID 简介。
    pub fn resolve_description<'a>(
        &'a self,
        id: &str,
        remote: Option<&'a RemoteCatalogSnapshot>,
    ) -> &'a str {
        if let Some(desc) = self.description(id) {
            return desc;
        }
        remote
            .and_then(|r| r.catalog.iter().find(|item| item.entry.id == id))
            .map(|item| item.entry.description.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("")
    }

    /// 查询指定已安装插件的 SVG 图标源码（若缺失或为空返回 `None`）。
    pub fn icon_svg(&self, id: &str) -> Option<&str> {
        self.icons
            .get(id)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// 解析插件 SVG 图标：优先使用已安装插件自带图标，缺失时回退至插件市场本地缓存图标。
    pub fn resolve_icon_svg<'a>(
        &'a self,
        id: &str,
        remote: Option<&'a RemoteCatalogSnapshot>,
    ) -> Option<&'a str> {
        if let Some(svg) = self.icon_svg(id) {
            return Some(svg);
        }
        remote.and_then(|r| r.icon_svg(id))
    }
}

/// 解析已安装或市场插件的 SVG 图标（兼容 `local` 尚未就绪的场景）。
pub fn resolve_plugin_icon_svg<'a>(
    id: &str,
    local: Option<&'a LocalPluginsSnapshot>,
    remote: Option<&'a RemoteCatalogSnapshot>,
) -> Option<&'a str> {
    if let Some(snap) = local
        && let Some(svg) = snap.icon_svg(id)
    {
        return Some(svg);
    }
    remote.and_then(|r| r.icon_svg(id))
}

/// 解析已安装插件简介（兼容 `local` 尚未就绪的场景）。
pub fn resolve_installed_description<'a>(
    id: &str,
    local: Option<&'a LocalPluginsSnapshot>,
    remote: Option<&'a RemoteCatalogSnapshot>,
) -> &'a str {
    if let Some(snap) = local {
        return snap.resolve_description(id, remote);
    }
    remote
        .and_then(|r| r.catalog.iter().find(|item| item.entry.id == id))
        .map(|item| item.entry.description.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("")
}

/// 插件市场目录快照（基于本地共享索引缓存渲染，附同步时间与过期标记）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteCatalogSnapshot {
    /// 插件来源索引目录。
    pub catalog: Vec<CatalogPluginRow>,
    /// 新上架未读插件数（来自 `state/discovery-seen.json`）。
    pub new_count: usize,
    /// 最近一次成功同步时间（Unix 秒）。
    pub last_synced_at: Option<u64>,
    /// 缓存是否为空或已过 Fresh TTL。
    pub stale: bool,
    /// 各插件来源同步状态摘要。
    pub sources: Vec<SourceSyncInfo>,
    /// 按插件 id 索引的本地缓存 SVG 图标源码（纯本地只读加载，后台同步后增量刷新）。
    pub icons: BTreeMap<String, String>,
}

impl RemoteCatalogSnapshot {
    /// 查询插件市场目录缓存中的指定插件 SVG 图标源码。
    pub fn icon_svg(&self, id: &str) -> Option<&str> {
        self.icons
            .get(id)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

/// 插件管理全量快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginCenterSnapshot {
    /// 双宿主已安装插件合并列表。
    pub installed: Vec<InstalledPluginRow>,
    /// 插件来源索引目录。
    pub catalog: Vec<CatalogPluginRow>,
    /// 4 个核心组件槽位状态。
    pub exclusive_slots: Vec<ExclusiveSlotRow>,
    /// 可升级插件数。
    pub update_count: usize,
    /// 新上架未读插件数。
    pub new_count: usize,
}

/// 双宿主插件管理控制器。
#[derive(Debug, Clone)]
pub struct PluginCenter {
    pub(super) admin: AdminClient,
    pub(super) agent: Option<Arc<LocalHost>>,
    pub(super) data_dir: PathBuf,
    pub(super) cache_dir: PathBuf,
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

    /// 纯本地秒读双宿主已安装插件、核心组件与基于本地共享缓存的更新比对（严禁发起外网请求）。
    pub async fn local_snapshot(&self) -> Result<LocalPluginsSnapshot, PluginCenterError> {
        let gw_plugins = self
            .admin
            .plugins()
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;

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
        let mut descriptions = BTreeMap::new();
        let mut icons = BTreeMap::new();
        for p in gw_plugins {
            let slots: Vec<String> = p.slots.iter().map(|s| s.slot.clone()).collect();
            let active = matches!(p.state, PluginState::Active { .. });
            let state_label = match &p.state {
                PluginState::Active { .. } => "已激活".into(),
                PluginState::Inactive => "未启用".into(),
                PluginState::PendingConfirmation { .. } => "待确认".into(),
                PluginState::Rejected { .. } => "已拒绝".into(),
                PluginState::Quarantined => "异常停用".into(),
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
            let trimmed_desc = p.description.trim();
            if !trimmed_desc.is_empty() {
                descriptions.insert(p.id.clone(), trimmed_desc.to_string());
            }
            if let Some(svg) = p.icon_svg.filter(|s| icons::validate_plugin_icon_svg(s)) {
                icons.insert(p.id.clone(), svg);
            }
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
                let trimmed_desc = p.description.trim();
                if !trimmed_desc.is_empty() {
                    descriptions.insert(p.id.clone(), trimmed_desc.to_string());
                }
                if let Some(svg) = p.icon_svg.filter(|s| icons::validate_plugin_icon_svg(s)) {
                    icons.insert(p.id.clone(), svg);
                }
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
            descriptions,
            icons,
        })
    }

    /// 纯本地秒读插件市场目录缓存（严禁发起任何外网请求）。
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
        let icons = icons::load_cached_catalog_icons(&self.cache_dir, &catalog);
        Ok(RemoteCatalogSnapshot {
            catalog,
            new_count,
            last_synced_at: resp.last_synced_at,
            stale: resp.stale,
            sources: resp.sources,
            icons,
        })
    }

    /// 后台异步补齐插件市场缺失或已更新版本的 `icon.svg` 本地缓存。
    pub async fn sync_catalog_icons(
        &self,
        remote: &RemoteCatalogSnapshot,
    ) -> Option<BTreeMap<String, String>> {
        let sources = self.admin.sources().await.ok()?.sources;
        icons::sync_missing_catalog_icons(
            &self.cache_dir,
            &self.data_dir,
            &remote.catalog,
            &sources,
        )
        .await
    }

    /// 显式异步同步远端插件来源索引（Fresh TTL + Single-Flight + ETag）。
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

    /// 刷新双宿主已装插件、插件市场目录与更新状态。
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
}
