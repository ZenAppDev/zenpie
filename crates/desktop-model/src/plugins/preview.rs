use std::path::Path;

use serde_json::Value;
use zenpie_agent::LocalHost;
use zenpie_api::{ApplyUpdateResult, PluginUpdateDiff, PluginUpdateStatus, paths};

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

pub fn is_safe_auto_update_candidate(data_dir: &Path, row: &InstalledPluginRow, now: u64) -> bool {
    !row.pinned
        && matches!(row.update.as_ref(), Some(PluginUpdateStatus::UpdateAvailable { latest, .. })
            if LocalHost::is_official_installed(data_dir, &row.id, &row.source)
                && !LocalHost::is_auto_update_suppressed(data_dir, &row.id, latest, now))
}

pub fn dialog_allows_safe_auto_update(d: &ApprovalDialogModel) -> bool {
    d.from_version.is_some() && !d.high_risk_amber && d.no_new_permissions && !d.kind_escalated
}

pub fn is_local_only_slot_rejection(msg: &str) -> bool {
    msg.contains("本地插件") || msg.contains("本机槽位") || msg.contains("zenpie-agent")
}

impl PluginCenter {
    fn decode_local_dialog(raw: Value) -> Result<ApprovalDialogModel, PluginCenterError> {
        let diff: PluginUpdateDiff = zenpie_x::json::from_value(raw)
            .map_err(|e| PluginCenterError::Decode(e.to_string()))?;
        Ok(ApprovalDialogModel::from_diff(diff, PluginHost::Local))
    }

    async fn apply_local_staged(
        &self,
        id: &str,
        sha: &str,
        batch: bool,
    ) -> Result<ApplyUpdateResult, PluginCenterError> {
        let agent = self.local_agent()?;
        let out = if batch {
            agent.apply_staged_in_batch(id, sha).await
        } else {
            agent.apply_staged(id, sha).await
        }
        .map_err(|e| PluginCenterError::Local(e.to_string()))?;
        Ok(ApplyUpdateResult {
            applied: out.applied,
            id: Some(out.id),
            version: Some(out.version),
            rolled_back: out.rolled_back,
            reason: out.reason,
        })
    }

    pub async fn preview_install(
        &self,
        id: &str,
        source: Option<&str>,
        host: PluginHost,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .install_preview(id, source)
                .await
                .map(|d| ApprovalDialogModel::from_diff(d, host))
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => Self::decode_local_dialog(
                self.local_agent()?
                    .preview_update_json(&self.cache_dir, id, source)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))?,
            ),
        }
    }

    pub async fn preview_update(
        &self,
        id: &str,
        host: PluginHost,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .update_preview(id)
                .await
                .map(|d| ApprovalDialogModel::from_diff(d, host))
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => Self::decode_local_dialog(
                self.local_agent()?
                    .preview_update_json(&self.cache_dir, id, None)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))?,
            ),
        }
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
        match self
            .admin
            .install_repo_preview(repository, release_api_url)
            .await
        {
            Ok(d) => Ok(ApprovalDialogModel::from_diff(d, PluginHost::Gateway)),
            Err(e) => {
                let msg = e.to_string();
                if is_local_only_slot_rejection(&msg) {
                    return Self::decode_local_dialog(
                        self.local_agent()?
                            .preview_repo_json(&self.cache_dir, repository, release_api_url)
                            .await
                            .map_err(|e| PluginCenterError::Local(e.to_string()))?,
                    );
                }
                Err(PluginCenterError::Gateway(msg))
            }
        }
    }

    pub async fn confirm_and_apply(
        &self,
        dialog: &ApprovalDialogModel,
        confirmed_sha256: &str,
    ) -> Result<ApplyUpdateResult, PluginCenterError> {
        self.confirm_and_apply_with_enable(dialog, confirmed_sha256, None)
            .await
    }

    pub async fn discard_staged(&self, id: &str, host: PluginHost) {
        match host {
            PluginHost::Gateway => {
                let _ = self
                    .admin
                    .delete::<Value>(&paths::plugin_update_staged(id))
                    .await;
            }
            PluginHost::Local => {
                if let Some(a) = &self.agent {
                    a.discard_staged(id);
                }
            }
        }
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
        let res = match dialog.host {
            PluginHost::Gateway => self
                .admin
                .update_apply_with_enable(&dialog.plugin_id, confirmed_sha256, enable)
                .await
                .map_err(|e| PluginCenterError::Gateway(e.to_string()))?,
            PluginHost::Local => {
                self.apply_local_staged(&dialog.plugin_id, confirmed_sha256, false)
                    .await?
            }
        };
        if res.applied {
            LocalHost::clear_auto_update_suppression(&self.data_dir, &dialog.plugin_id);
        }
        Ok(res)
    }

    pub async fn batch_update_unchanged_local(
        &self,
    ) -> Result<BatchUpdateOutcome, PluginCenterError> {
        self.batch_update_unchanged_local_with_mode(false).await
    }

    pub async fn batch_update_unchanged_local_with_mode(
        &self,
        manual: bool,
    ) -> Result<BatchUpdateOutcome, PluginCenterError> {
        Ok(self
            .apply_safe_updates_for_rows(self.local_snapshot().await?.installed, manual)
            .await)
    }

    async fn apply_safe_updates_for_rows(
        &self,
        installed: Vec<InstalledPluginRow>,
        manual: bool,
    ) -> BatchUpdateOutcome {
        if let Some(a) = &self.agent {
            let _ = a.cleanup_stale_staging_dirs();
        }
        let now = zenpie_x::now_unix_secs();
        let (mut applied, mut needs_individual_review, mut failed, mut applied_local) =
            (Vec::new(), Vec::new(), Vec::new(), false);
        for row in installed {
            let Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) = row.update.as_ref()
            else {
                continue;
            };
            let eligible = if manual {
                is_safe_batch_update_candidate(&row)
            } else {
                is_safe_auto_update_candidate(&self.data_dir, &row, now)
            };
            if !eligible {
                continue;
            }
            let latest = latest.clone();
            let dialog = match self.preview_update(&row.id, row.host).await {
                Ok(d) => d,
                Err(e) => {
                    tracing::warn!(plugin = %row.id, "safe plugin update preview failed, skipping plugin: {e}");
                    LocalHost::record_auto_update_failure(&self.data_dir, &row.id, &latest, now);
                    failed.push((row.id, e.to_string()));
                    continue;
                }
            };
            if !dialog_allows_safe_auto_update(&dialog) {
                self.discard_staged(&row.id, row.host).await;
                LocalHost::record_auto_update_manual_review(
                    &self.data_dir,
                    &row.id,
                    &dialog.to_version,
                );
                needs_individual_review.push(dialog);
                continue;
            }
            let sha = dialog.new_combined_sha256.clone();
            let res = match dialog.host {
                PluginHost::Gateway => self.confirm_and_apply(&dialog, &sha).await,
                PluginHost::Local => self.apply_local_staged(&dialog.plugin_id, &sha, true).await,
            };
            match res {
                Ok(r) => {
                    if r.applied {
                        LocalHost::clear_auto_update_suppression(&self.data_dir, &row.id);
                        applied_local |= dialog.host == PluginHost::Local;
                    } else {
                        LocalHost::record_auto_update_failure(
                            &self.data_dir,
                            &row.id,
                            &dialog.to_version,
                            now,
                        );
                    }
                    applied.push(r);
                }
                Err(e) => {
                    tracing::warn!(plugin = %row.id, "safe plugin update apply failed, skipping plugin: {e}");
                    LocalHost::record_auto_update_failure(
                        &self.data_dir,
                        &row.id,
                        &dialog.to_version,
                        now,
                    );
                    failed.push((row.id, e.to_string()));
                }
            }
        }
        if applied_local && let Some(a) = &self.agent {
            a.bump_local_plugins_rev();
        }
        BatchUpdateOutcome {
            applied,
            needs_individual_review,
            failed,
        }
    }
}
