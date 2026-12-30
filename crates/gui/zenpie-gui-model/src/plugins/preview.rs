use zenpie_api::{ApplyUpdateResult, PluginUpdateDiff};
use zenpie_x::json::Value;

use super::{PluginCenter, PluginCenterError, PluginHost};
use crate::i18n::{HostKey, Locale, current_locale, host_t, host_text};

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
    pub added: zenpie_api::CapabilityDiff,
    pub permission_diffs: Vec<PermissionDiffLine>,
    pub primary_action: &'static str,
}

const CAP_BOOL_META: &[(&str, HostKey, HostKey, HostKey, HostKey)] = &[
    (
        "allow_private_network",
        HostKey::PluginsCapPrivateNet,
        HostKey::PluginsCapPrivateNet,
        HostKey::PluginsCapPrivateNetDesc,
        HostKey::PluginsCapPrivateNetDesc,
    ),
    (
        "allow_local_http",
        HostKey::PluginsCapLocalHttp,
        HostKey::PluginsCapLocalHttp,
        HostKey::PluginsCapLocalHttpDesc,
        HostKey::PluginsCapLocalHttpDesc,
    ),
    (
        "mcp_stdio",
        HostKey::PluginsCapMcpStdio,
        HostKey::PluginsCapMcpStdio,
        HostKey::PluginsCapMcpStdioDiffDesc,
        HostKey::PluginsCapMcpStdioSummaryDesc,
    ),
    (
        "storage",
        HostKey::PluginsCapStorageDiff,
        HostKey::PluginsCapStorageSummary,
        HostKey::PluginsCapStorageDiffDesc,
        HostKey::PluginsCapStorageSummaryDesc,
    ),
    (
        "shell_wrapper",
        HostKey::PluginsCapShellWrapper,
        HostKey::PluginsCapShellWrapper,
        HostKey::PluginsCapShellWrapperDiffDesc,
        HostKey::PluginsCapShellWrapperSummaryDesc,
    ),
];

const CAP_LIST_META: &[(&str, HostKey, HostKey)] = &[
    (
        "http_allow_hosts",
        HostKey::PluginsCapHttpHosts,
        HostKey::PluginsCapHttpHosts,
    ),
    (
        "use_slots",
        HostKey::PluginsCapUseSlots,
        HostKey::PluginsCapUseSlots,
    ),
    (
        "agent_paths",
        HostKey::PluginsCapAgentPathsDiff,
        HostKey::PluginsCapAgentPathsSummary,
    ),
    (
        "local_import_paths",
        HostKey::PluginsCapLocalImportPaths,
        HostKey::PluginsCapLocalImportPaths,
    ),
    (
        "probe_binaries",
        HostKey::PluginsCapProbeBinaries,
        HostKey::PluginsCapProbeBinaries,
    ),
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
        Self::from_diff_for(diff, host, current_locale())
    }

    pub fn from_diff_for(diff: PluginUpdateDiff, host: PluginHost, locale: Locale) -> Self {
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
                    category: host_text(locale, cat),
                    value: host_text(locale, val).into(),
                });
            }
        }
        for (i, &(_, cat, _)) in CAP_LIST_META.iter().enumerate() {
            if let Some(value) = join_unique(lists[i]) {
                permission_diffs.push(PermissionDiffLine {
                    category: host_text(locale, cat),
                    value,
                });
            }
        }
        let no_new_permissions = permission_diffs.is_empty() && !diff.kind_escalated;
        let high_risk_amber = diff.requires_individual_confirmation
            || !permission_diffs.is_empty()
            || diff.kind_escalated;
        Self {
            primary_action: host_text(
                locale,
                if diff.from_version.is_some() {
                    HostKey::PluginsActionConfirmUpdate
                } else {
                    HostKey::PluginsActionInstallEnable
                },
            ),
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

    pub fn permission_summary_for(&self, locale: Locale) -> &'static str {
        let key = if self.kind_escalated {
            HostKey::PluginsSummaryEscalated
        } else if self.high_risk_amber {
            if self.from_version.is_some() {
                HostKey::PluginsSummaryUpdateNewPerms
            } else {
                HostKey::PluginsSummaryInstallPerms
            }
        } else if self.from_version.is_some() {
            HostKey::PluginsSummaryUpdateNoNewPerms
        } else {
            HostKey::PluginsSummaryInstallNoPerms
        };
        host_text(locale, key)
    }

    pub fn permission_summary(&self) -> &'static str {
        self.permission_summary_for(current_locale())
    }
}

pub fn format_capability_summary_for(caps: &Value, locale: Locale) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    for &(k, _, cat, _, val) in CAP_BOOL_META {
        if caps.get(k).and_then(Value::as_bool) == Some(true) {
            rows.push((host_text(locale, cat), host_text(locale, val).into()));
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
            rows.push((host_text(locale, cat), items.join(", ")));
        }
    }
    rows
}

pub fn format_capability_summary(caps: &Value) -> Vec<(&'static str, String)> {
    format_capability_summary_for(caps, current_locale())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchUpdateOutcome {
    pub applied: Vec<ApplyUpdateResult>,
    pub needs_individual_review: Vec<ApprovalDialogModel>,
    pub failed: Vec<(String, String)>,
}

pub fn dialog_allows_safe_auto_update(d: &ApprovalDialogModel) -> bool {
    d.from_version.is_some() && !d.high_risk_amber && d.no_new_permissions && !d.kind_escalated
}

impl PluginCenter {
    pub async fn preview_install(
        &self,
        id: &str,
        source: Option<&str>,
        host: PluginHost,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        self.admin
            .install_preview(id, source)
            .await
            .map(|d| ApprovalDialogModel::from_diff(d, host))
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
    }

    pub async fn preview_update(
        &self,
        id: &str,
        host: PluginHost,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        self.admin
            .update_preview(id)
            .await
            .map(|d| ApprovalDialogModel::from_diff(d, host))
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
                added: zenpie_api::CapabilityDiff::default(),
                permission_diffs: vec![PermissionDiffLine {
                    category: host_t(HostKey::PluginsChangeNote),
                    value: item.reason,
                }],
                primary_action: host_t(HostKey::PluginsActionReviewUpdate),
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
