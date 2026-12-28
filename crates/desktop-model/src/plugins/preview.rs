use serde_json::Value;
use zenpie_api::{ApplyUpdateResult, CapabilityDiff, PluginUpdateDiff, PluginUpdateStatus, paths};

use super::{InstalledPluginRow, PluginCenter, PluginCenterError, PluginHost};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionDiffLine {
    pub category: &'static str,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalDialogModel {
    pub plugin_id: String,
    pub host: PluginHost,
    pub repository: String,
    pub from_version: Option<String>,
    pub to_version: String,
    pub old_combined_sha256: Option<String>,
    pub new_combined_sha256: String,
    pub package_sha256: String,
    pub kind: String,
    pub kind_escalated: bool,
    pub high_risk_amber: bool,
    pub no_new_permissions: bool,
    pub added: CapabilityDiff,
    pub permission_diffs: Vec<PermissionDiffLine>,
    pub primary_action: &'static str,
}

const CAP_BOOL_META: &[(&str, &str, &str, &str, &str)] = &[
    (
        "allow_private_network",
        "内网访问",
        "内网访问",
        "允许访问内网与本机地址（如 192.168.x.x / 10.x.x.x / localhost）",
        "允许访问内网与本机地址（如 192.168.x.x / 10.x.x.x / localhost）",
    ),
    (
        "allow_local_http",
        "本机网络访问",
        "本机网络访问",
        "允许访问用户配置的 HTTP / 本机 MCP 端点",
        "允许访问用户配置的 HTTP / 本机 MCP 端点",
    ),
    (
        "mcp_stdio",
        "运行本机命令",
        "运行本机命令",
        "允许启动用户在 MCP 配置中明确填写的 stdio 命令与参数",
        "允许用户配置的 stdio MCP 进程",
    ),
    (
        "storage",
        "持久化存储",
        "独立存储",
        "启用插件独立数据目录",
        "已开启（仅访问插件自有目录）",
    ),
    (
        "shell_wrapper",
        "终端自动启动",
        "终端自动启动",
        "允许写入 Shell 配置文件的受管启动函数（新开终端自动接入 ZenPie，随时可一键还原）",
        "允许写入 Shell 配置文件的受管启动函数（新开终端自动接入 ZenPie）",
    ),
];

const CAP_LIST_META: &[(&str, &str, &str)] = &[
    ("http_allow_hosts", "允许访问的域名", "允许访问的域名"),
    ("use_slots", "调用的系统能力", "调用的系统能力"),
    ("agent_paths", "本地只读路径", "读取本机配置路径"),
    ("local_import_paths", "本机凭据导入路径", "本机凭据导入路径"),
    ("probe_binaries", "检测本机命令", "检测本机命令"),
];

fn join_unique(items: &[String]) -> Option<String> {
    let mut seen = Vec::with_capacity(items.len());
    for t in items.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if !seen.contains(&t) {
            seen.push(t);
        }
    }
    (!seen.is_empty()).then(|| seen.join(", "))
}

impl ApprovalDialogModel {
    pub fn from_diff(diff: PluginUpdateDiff, host: PluginHost) -> Self {
        let a = &diff.added;
        let bools = [
            a.allow_private_network,
            a.allow_local_http,
            a.mcp_stdio,
            a.storage,
            a.shell_wrapper,
        ];
        let lists = [
            &a.http_allow_hosts,
            &a.use_slots,
            &a.agent_paths,
            &a.local_import_paths,
            &a.probe_binaries,
        ];
        let mut permission_diffs = Vec::new();
        for (i, &(_, cat, _, val, _)) in CAP_BOOL_META.iter().enumerate() {
            if bools[i] {
                permission_diffs.push(PermissionDiffLine {
                    category: cat,
                    value: val.into(),
                });
            }
        }
        for (i, &(_, cat, _)) in CAP_LIST_META.iter().enumerate() {
            if let Some(value) = join_unique(lists[i]) {
                permission_diffs.push(PermissionDiffLine {
                    category: cat,
                    value,
                });
            }
        }
        let no_new_permissions = permission_diffs.is_empty() && !diff.kind_escalated;
        let high_risk_amber = diff.requires_individual_confirmation
            || !permission_diffs.is_empty()
            || diff.kind_escalated;
        Self {
            primary_action: if diff.from_version.is_some() {
                "确认并更新"
            } else {
                "安装并启用"
            },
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
            added: diff.added,
            permission_diffs,
        }
    }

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

pub fn format_capability_summary(caps: &Value) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    for &(k, _, cat, _, val) in CAP_BOOL_META {
        if caps.get(k).and_then(Value::as_bool) == Some(true) {
            rows.push((cat, val.into()));
        }
    }
    for &(k, _, cat) in CAP_LIST_META {
        let items: Vec<&str> = caps
            .get(k)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !items.is_empty() {
            rows.push((cat, items.join(", ")));
        }
    }
    rows
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchUpdateOutcome {
    pub applied: Vec<ApplyUpdateResult>,
    pub needs_individual_review: Vec<ApprovalDialogModel>,
    pub failed: Vec<(String, String)>,
}

pub fn is_safe_batch_update_candidate(row: &InstalledPluginRow) -> bool {
    !row.pinned && matches!(row.update, Some(PluginUpdateStatus::UpdateAvailable { .. }))
}

pub fn dialog_allows_safe_auto_update(d: &ApprovalDialogModel) -> bool {
    d.from_version.is_some() && !d.high_risk_amber && d.no_new_permissions && !d.kind_escalated
}

fn is_transient_preview_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    [
        "timed out",
        "timeout",
        "connection reset",
        "broken pipe",
        "unexpected eof",
        "temporary failure",
        "502",
        "503",
        "504",
        "超时",
        "连接被重置",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

impl PluginCenter {
    pub async fn preview_install(
        &self,
        id: &str,
        source: Option<&str>,
        host: PluginHost,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        let first = self.admin.install_preview(id, source).await;
        let res = match first {
            Err(e) if is_transient_preview_error(&e.to_string()) => {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                self.admin.install_preview(id, source).await
            }
            other => other,
        };
        res.map(|d| ApprovalDialogModel::from_diff(d, host))
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
    }

    pub async fn preview_update(
        &self,
        id: &str,
        host: PluginHost,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        let first = self.admin.update_preview(id).await;
        let res = match first {
            Err(e) if is_transient_preview_error(&e.to_string()) => {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                self.admin.update_preview(id).await
            }
            other => other,
        };
        res.map(|d| ApprovalDialogModel::from_diff(d, host))
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
    }

    pub async fn preview_install_repo(
        &self,
        repository: &str,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        self.preview_install_repo_with_api(repository, None).await
    }

    pub async fn preview_install_repo_with_api(
        &self,
        repository: &str,
        release_api_url: Option<&str>,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        self.admin
            .install_repo_preview(repository, release_api_url)
            .await
            .map(|d| ApprovalDialogModel::from_diff(d, PluginHost::Gateway))
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
    }

    pub async fn confirm_and_apply(
        &self,
        dialog: &ApprovalDialogModel,
        confirmed_sha256: &str,
    ) -> Result<ApplyUpdateResult, PluginCenterError> {
        self.confirm_and_apply_with_enable(dialog, confirmed_sha256, None)
            .await
    }

    pub async fn discard_staged(&self, id: &str, _host: PluginHost) {
        let _ = self
            .admin
            .delete::<Value>(&paths::plugin_update_staged(id))
            .await;
    }

    pub async fn confirm_and_apply_with_enable(
        &self,
        dialog: &ApprovalDialogModel,
        confirmed_sha256: &str,
        enable: Option<bool>,
    ) -> Result<ApplyUpdateResult, PluginCenterError> {
        if confirmed_sha256 != dialog.new_combined_sha256 {
            return Err(PluginCenterError::ConfirmMismatch);
        }
        self.admin
            .update_apply_with_enable(&dialog.plugin_id, confirmed_sha256, enable)
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
    }

    pub async fn batch_update_unchanged_local(
        &self,
    ) -> Result<BatchUpdateOutcome, PluginCenterError> {
        self.batch_update_unchanged_local_with_mode(false).await
    }

    pub async fn batch_update_unchanged_local_with_mode(
        &self,
        _manual: bool,
    ) -> Result<BatchUpdateOutcome, PluginCenterError> {
        let res = self
            .admin
            .update_safe_plugins()
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
        let needs_individual_review = res
            .needs_individual_review
            .into_iter()
            .map(|item| ApprovalDialogModel {
                plugin_id: item.id,
                host: PluginHost::Gateway,
                repository: String::new(),
                from_version: None,
                to_version: item.version,
                old_combined_sha256: None,
                new_combined_sha256: String::new(),
                package_sha256: String::new(),
                kind: String::new(),
                kind_escalated: false,
                high_risk_amber: true,
                no_new_permissions: false,
                added: CapabilityDiff::default(),
                permission_diffs: vec![PermissionDiffLine {
                    category: "变更说明",
                    value: item.reason,
                }],
                primary_action: "审阅更新",
            })
            .collect();
        let failed = res.failed.into_iter().map(|f| (f.id, f.error)).collect();
        Ok(BatchUpdateOutcome {
            applied: res.applied,
            needs_individual_review,
            failed,
        })
    }
}
