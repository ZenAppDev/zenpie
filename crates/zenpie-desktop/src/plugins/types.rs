use serde_json::Value;
use thiserror::Error;
use zenpie_api::{
    ApplyUpdateResult, PluginUpdateDiff, PluginUpdateStatus, RegistryEntryInfo, SourceInfo,
    SourceSyncInfo,
};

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
    #[error("安装包校验值不匹配，已中止安装")]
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

/// 本机已安装插件与独占槽位快照（纯本地确定性状态，严禁依赖外网，11-persistence-and-caching.md §4.3）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalPluginsSnapshot {
    /// 双宿主已安装插件合并列表。
    pub installed: Vec<InstalledPluginRow>,
    /// 4 个独占能力槽位状态。
    pub exclusive_slots: Vec<ExclusiveSlotRow>,
    /// 可升级插件数（基于本地共享缓存比对；为 0 时完全安静）。
    pub update_count: usize,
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
    /// 权限类别（`HTTP(S) 域名` / `内网访问` / `接入能力` / `持久化存储` / `本地只读路径` / `探测二进制`）。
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
    /// 底部主按钮文案（`确认并更新` / `确认并安装`）。
    pub primary_action: &'static str,
}

fn join_unique_items(items: &[String]) -> Option<String> {
    let mut seen = Vec::with_capacity(items.len());
    for raw in items {
        let trimmed = raw.trim();
        if trimmed.is_empty() || seen.contains(&trimmed) {
            continue;
        }
        seen.push(trimmed);
    }
    if seen.is_empty() {
        None
    } else {
        Some(seen.join(", "))
    }
}

impl ApprovalDialogModel {
    /// 从 Stage 0 `PluginUpdateDiff` 构建原生确认框模型（同类型权限自动合并收敛展示）。
    pub fn from_diff(diff: PluginUpdateDiff, host: PluginHost) -> Self {
        let mut permission_diffs = Vec::new();
        if let Some(hosts) = join_unique_items(&diff.added.http_allow_hosts) {
            permission_diffs.push(PermissionDiffLine {
                category: "允许访问的域名",
                value: hosts,
            });
        }
        if diff.added.allow_private_network {
            permission_diffs.push(PermissionDiffLine {
                category: "内网访问",
                value: "允许访问局域网地址（如 192.168.x.x / 10.x.x.x）；仍禁止访问本机 127.0.0.1"
                    .into(),
            });
        }
        if let Some(slots) = join_unique_items(&diff.added.use_slots) {
            permission_diffs.push(PermissionDiffLine {
                category: "调用的系统能力",
                value: slots,
            });
        }
        if diff.added.storage {
            permission_diffs.push(PermissionDiffLine {
                category: "持久化存储",
                value: "启用插件独立数据目录".into(),
            });
        }
        if let Some(paths) = join_unique_items(&diff.added.agent_paths) {
            permission_diffs.push(PermissionDiffLine {
                category: "本地只读路径",
                value: paths,
            });
        }
        if let Some(bins) = join_unique_items(&diff.added.probe_binaries) {
            permission_diffs.push(PermissionDiffLine {
                category: "检测本机命令",
                value: bins,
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

    /// 平实中文权限变更摘要提示（区分首次安装与更新场景，05 规范 §6.3）。
    pub fn permission_summary(&self) -> &'static str {
        if self.kind_escalated {
            "高风险提示：此更新将切换为无沙箱隔离的本地原生插件（rust-dylib），请仔细核对来源与权限"
        } else if self.high_risk_amber {
            if self.from_version.is_some() {
                "本次更新包含新增权限，请逐项核对后确认"
            } else {
                "安装前请核对该插件申请的权限"
            }
        } else if self.from_version.is_some() {
            "本次更新无需新增权限"
        } else {
            "该插件未申请额外的网络或本地文件权限"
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use zenpie_api::CapabilityDiff;

    fn sample_diff(from_version: Option<&str>, added: CapabilityDiff) -> PluginUpdateDiff {
        PluginUpdateDiff {
            id: "tools-media".into(),
            repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
            from_version: from_version.map(ToString::to_string),
            to_version: "1.2.0".into(),
            old_combined_sha256: None,
            new_combined_sha256: "abc123".into(),
            package_sha256: "pkg123".into(),
            capabilities: Value::Null,
            kind: "wasm".into(),
            kind_escalated: false,
            requires_individual_confirmation: !added.http_allow_hosts.is_empty(),
            added,
        }
    }

    #[test]
    fn approval_model_merges_duplicate_permissions_and_distinguishes_install_vs_update() {
        let install_diff = sample_diff(
            None,
            CapabilityDiff {
                http_allow_hosts: vec![
                    "api.example.com".into(),
                    "api.example.com".into(),
                    "cdn.example.com".into(),
                ],
                use_slots: vec!["tools".into(), "tools".into()],
                storage: true,
                ..CapabilityDiff::default()
            },
        );
        let install_model = ApprovalDialogModel::from_diff(install_diff, PluginHost::Gateway);
        assert_eq!(install_model.primary_action, "确认并安装");
        assert!(install_model.high_risk_amber);
        assert!(!install_model.no_new_permissions);
        assert_eq!(
            install_model.permission_summary(),
            "安装前请核对该插件申请的权限"
        );
        let host_line = install_model
            .permission_diffs
            .iter()
            .find(|l| l.category == "允许访问的域名")
            .expect("host permission line");
        assert_eq!(host_line.value, "api.example.com, cdn.example.com");

        let clean_install = ApprovalDialogModel::from_diff(
            sample_diff(None, CapabilityDiff::default()),
            PluginHost::Gateway,
        );
        assert!(clean_install.no_new_permissions);
        assert_eq!(
            clean_install.permission_summary(),
            "该插件未申请额外的网络或本地文件权限"
        );

        let clean_update = ApprovalDialogModel::from_diff(
            sample_diff(Some("1.1.0"), CapabilityDiff::default()),
            PluginHost::Gateway,
        );
        assert_eq!(clean_update.primary_action, "确认并更新");
        assert_eq!(clean_update.permission_summary(), "本次更新无需新增权限");

        let mut escalated = sample_diff(Some("1.1.0"), CapabilityDiff::default());
        escalated.kind_escalated = true;
        let escalated_model = ApprovalDialogModel::from_diff(escalated, PluginHost::Local);
        assert!(escalated_model.high_risk_amber);
        assert!(escalated_model.permission_summary().contains("rust-dylib"));
    }
}
