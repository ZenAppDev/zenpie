//! 插件安装与更新的权限变更预览（Stage 0）、SHA-256 确认应用、常规插件批量更新门禁
//! 以及单仓库直装（后台服务 + 本机环境双宿主自动路由）。

use serde_json::Value;
use zenpie_api::{ApplyUpdateResult, PluginUpdateDiff, PluginUpdateStatus};

use super::{InstalledPluginRow, PluginCenter, PluginCenterError, PluginHost};

/// 权限确认框内的一条逐项权限变更记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionDiffLine {
    /// 权限类别（`允许访问的域名` / `内网访问` / `调用的系统能力` / `持久化存储` / `本地只读路径` / `检测本机命令`）。
    pub category: &'static str,
    /// 新增的权限值说明。
    pub value: String,
}

/// 原生权限确认对话框数据模型（系统级模态，插件不可伪造，ADR-0013 与 03-plugin-abi.md）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalDialogModel {
    /// 插件 id。
    pub plugin_id: String,
    /// 目标运行环境。
    pub host: PluginHost,
    /// 来源仓库 URL。
    pub repository: String,
    /// 旧版本（首次安装为空）。
    pub from_version: Option<String>,
    /// 新版本。
    pub to_version: String,
    /// 旧完整校验值。
    pub old_combined_sha256: Option<String>,
    /// 新完整校验值（点击确认时必须原样回传）。
    pub new_combined_sha256: String,
    /// 安装包 SHA-256。
    pub package_sha256: String,
    /// 执行形态（`declarative` / `wasm` / `rust-dylib`）。
    pub kind: String,
    /// 是否切换为本地原生插件（`rust-dylib`）。
    pub kind_escalated: bool,
    /// 高风险提示标记：存在新增权限或切换为本地原生插件，禁止纳入一键批量更新。
    pub high_risk_amber: bool,
    /// 本次操作未申请新增权限且未切换为本地原生插件。
    pub no_new_permissions: bool,
    /// 逐条新增权限清单。
    pub permission_diffs: Vec<PermissionDiffLine>,
    /// 底部主按钮文案（`确认并更新` / `安装并启用`）。
    pub primary_action: &'static str,
}

/// 去重并保持原顺序，将同类权限条目合并为逗号分隔字符串（空条目自动跳过）。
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
    /// 从权限变更比对结果 `PluginUpdateDiff` 构建原生确认框模型（同类型权限自动合并收敛展示）。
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
                value: "允许访问内网与本机地址（如 192.168.x.x / 10.x.x.x / localhost）".into(),
            });
        }
        if diff.added.allow_local_http {
            permission_diffs.push(PermissionDiffLine {
                category: "本机网络访问",
                value: "允许访问用户配置的 HTTP / 本机 MCP 端点".into(),
            });
        }
        if diff.added.mcp_stdio {
            permission_diffs.push(PermissionDiffLine {
                category: "运行本机命令",
                value: "允许启动用户在 MCP 配置中明确填写的 stdio 命令与参数".into(),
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
        if let Some(paths) = join_unique_items(&diff.added.local_import_paths) {
            permission_diffs.push(PermissionDiffLine {
                category: "本机凭据导入路径",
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
            "安装并启用"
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

    /// 平实中文权限变更摘要提示。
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

/// 将清单声明的 `capabilities` JSON 格式化为平实中文键值对，供详情抽屉与权限面板展示。
pub fn format_capability_summary(caps: &Value) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    let list = |key: &str| -> Vec<String> {
        caps.get(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let hosts = list("http_allow_hosts");
    if !hosts.is_empty() {
        rows.push(("允许访问的域名", hosts.join(", ")));
    }
    if caps.get("allow_private_network").and_then(Value::as_bool) == Some(true) {
        rows.push((
            "内网访问",
            "允许访问内网与本机地址（如 192.168.x.x / 10.x.x.x / localhost）".into(),
        ));
    }
    if caps.get("allow_local_http").and_then(Value::as_bool) == Some(true) {
        rows.push((
            "本机网络访问",
            "允许访问用户配置的 HTTP / 本机 MCP 端点".into(),
        ));
    }
    if caps.get("mcp_stdio").and_then(Value::as_bool) == Some(true) {
        rows.push(("运行本机命令", "允许用户配置的 stdio MCP 进程".into()));
    }
    let use_slots = list("use_slots");
    if !use_slots.is_empty() {
        rows.push(("调用的系统能力", use_slots.join(", ")));
    }
    if caps.get("storage").and_then(Value::as_bool) == Some(true) {
        rows.push(("独立存储", "已开启（仅访问插件自有目录）".into()));
    }
    let agent_paths = list("agent_paths");
    if !agent_paths.is_empty() {
        rows.push(("读取本机配置路径", agent_paths.join(", ")));
    }
    let local_import_paths = list("local_import_paths");
    if !local_import_paths.is_empty() {
        rows.push(("本机凭据导入路径", local_import_paths.join(", ")));
    }
    let probe_bins = list("probe_binaries");
    if !probe_bins.is_empty() {
        rows.push(("检测本机命令", probe_bins.join(", ")));
    }
    rows
}

/// 批量常规更新结果（涉及新增权限或切换本地原生插件的更新一律留待独立确认框）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchUpdateOutcome {
    /// 已自动更新的「无需新增权限」常规插件。
    pub applied: Vec<ApplyUpdateResult>,
    /// 涉及新增权限或切换 `rust-dylib`、必须逐个弹窗确认的更新。
    pub needs_individual_review: Vec<ApprovalDialogModel>,
    /// 单个插件预览或应用失败的记录 `(plugin_id, error)`（单插件异常绝不阻断其余常规更新）。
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

/// 判断后台服务的单仓库预览报错是否因为该仓库是本机插件（`agent` / `skills`）而被后台服务拒绝。
pub(crate) fn is_local_only_slot_rejection(err_msg: &str) -> bool {
    err_msg.contains("本地插件") || err_msg.contains("本机槽位") || err_msg.contains("zenpie-agent")
}

impl PluginCenter {
    /// 按归属环境暂存一个新插件安装并返回原生确认框模型（安装前权限确认，零代码执行）。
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

    /// 按归属环境暂存一个已装插件的更新并返回原生确认框模型（零代码执行）。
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

    /// 从无 `registry.json` 的社区单插件 GitHub 仓库暂存预览安装。
    ///
    /// 先请求后台服务解析与暂存；若该仓库声明的是本机槽位（`agent` / `skills`）而被后台服务拒绝，
    /// 自动无缝切换至本机 `LocalHost::preview_repo_json` 复用下载缓存完成暂存与权限比对。
    pub async fn preview_install_repo(
        &self,
        repository: &str,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        self.preview_install_repo_with_api(repository, None).await
    }

    /// 带可选 `release_api_url`（供离线测试注入本地 Release API）的单仓库预览安装。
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
            Ok(diff) => Ok(ApprovalDialogModel::from_diff(diff, PluginHost::Gateway)),
            Err(gw_err) => {
                let gw_msg = gw_err.to_string();
                if is_local_only_slot_rejection(&gw_msg) {
                    let agent = self
                        .agent
                        .as_ref()
                        .ok_or(PluginCenterError::LocalUnavailable)?;
                    let raw = agent
                        .preview_repo_json(&self.cache_dir, repository, release_api_url)
                        .await
                        .map_err(|e| PluginCenterError::Local(e.to_string()))?;
                    let diff: PluginUpdateDiff = serde_json::from_value(raw)
                        .map_err(|e| PluginCenterError::Decode(e.to_string()))?;
                    return Ok(ApprovalDialogModel::from_diff(diff, PluginHost::Local));
                }
                Err(PluginCenterError::Gateway(gw_msg))
            }
        }
    }

    /// 用户在原生确认框点击确认后，校验摘要一致性并在对应环境落盘并重新加载。
    pub async fn confirm_and_apply(
        &self,
        dialog: &ApprovalDialogModel,
        confirmed_sha256: &str,
    ) -> Result<ApplyUpdateResult, PluginCenterError> {
        self.confirm_and_apply_with_enable(dialog, confirmed_sha256, None)
            .await
    }

    /// 校验摘要一致性并落盘应用，可选显式控制首次安装后的启用状态 `enable`。
    pub async fn confirm_and_apply_with_enable(
        &self,
        dialog: &ApprovalDialogModel,
        confirmed_sha256: &str,
        enable: Option<bool>,
    ) -> Result<ApplyUpdateResult, PluginCenterError> {
        if confirmed_sha256 != dialog.new_combined_sha256 {
            return Err(PluginCenterError::ConfirmMismatch);
        }
        match dialog.host {
            PluginHost::Gateway => self
                .admin
                .update_apply_with_enable(&dialog.plugin_id, confirmed_sha256, enable)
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

    /// 批量更新双宿主中「未锁定、无需新增权限且未切换 `rust-dylib`」的常规插件；
    /// 任何新增权限或形态切换一律拦截并放进 `needs_individual_review`，交由独立弹窗逐个确认（ADR-0013）。
    pub async fn batch_update_unchanged(&self) -> Result<BatchUpdateOutcome, PluginCenterError> {
        let snap = self.snapshot(false).await?;
        Ok(self.apply_safe_updates_for_rows(snap.installed).await)
    }

    /// 基于当前本地缓存状态直接执行常规插件批量更新（无需重复刷新远端索引）。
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
}

#[cfg(test)]
mod tests {
    use serde_json::json;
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
    fn adr0013_safety_gate_and_plain_chinese_permission_copy() {
        let safe = ApprovalDialogModel::from_diff(
            sample_diff(Some("1.0.1"), CapabilityDiff::default(), false, false),
            PluginHost::Gateway,
        );
        assert!(!safe.high_risk_amber);
        assert_eq!(safe.primary_action, "确认并更新");
        assert!(dialog_allows_safe_auto_update(&safe));

        let expanded = ApprovalDialogModel::from_diff(
            sample_diff(
                None,
                CapabilityDiff {
                    http_allow_hosts: vec!["api.example.com".into()],
                    allow_private_network: true,
                    use_slots: vec!["mcp".into()],
                    ..CapabilityDiff::default()
                },
                false,
                false,
            ),
            PluginHost::Gateway,
        );
        assert!(expanded.high_risk_amber);
        assert_eq!(expanded.primary_action, "安装并启用");
        assert!(!dialog_allows_safe_auto_update(&expanded));
        assert!(
            expanded
                .permission_diffs
                .iter()
                .any(|d| d.category == "允许访问的域名" && d.value == "api.example.com")
        );
        assert!(
            expanded
                .permission_diffs
                .iter()
                .any(|d| d.category == "内网访问" && d.value.contains("192.168.x.x"))
        );
        assert!(
            expanded
                .permission_diffs
                .iter()
                .any(|d| d.category == "调用的系统能力" && d.value == "mcp")
        );

        let escalated_dylib = ApprovalDialogModel::from_diff(
            sample_diff(Some("1.0.1"), CapabilityDiff::default(), true, false),
            PluginHost::Gateway,
        );
        assert!(escalated_dylib.high_risk_amber);
        assert!(
            escalated_dylib
                .permission_summary()
                .contains("无沙箱隔离的本地原生插件")
        );
        assert!(!dialog_allows_safe_auto_update(&escalated_dylib));

        let caps = json!({
            "http_allow_hosts": ["api.openai.com"],
            "allow_private_network": true,
            "use_slots": ["router"]
        });
        let summary = format_capability_summary(&caps);
        assert!(summary.iter().any(|(k, _)| *k == "允许访问的域名"));
        assert!(summary.iter().any(|(k, _)| *k == "调用的系统能力"));
    }

    #[test]
    fn permission_diffs_converge_same_category_items_into_single_comma_separated_line() {
        let dialog = ApprovalDialogModel::from_diff(
            sample_diff(
                None,
                CapabilityDiff {
                    http_allow_hosts: vec![
                        "example1.com".into(),
                        "example2.com".into(),
                        "example1.com".into(),
                    ],
                    use_slots: vec!["mcp".into(), "router".into()],
                    agent_paths: vec!["~/.claude".into(), "~/.codex".into()],
                    probe_binaries: vec!["node".into(), "npx".into()],
                    ..CapabilityDiff::default()
                },
                false,
                true,
            ),
            PluginHost::Gateway,
        );
        assert_eq!(dialog.permission_diffs.len(), 4);
        assert_eq!(
            dialog.permission_diffs[0],
            PermissionDiffLine {
                category: "允许访问的域名",
                value: "example1.com, example2.com".into(),
            }
        );
        assert_eq!(
            dialog.permission_diffs[1],
            PermissionDiffLine {
                category: "调用的系统能力",
                value: "mcp, router".into(),
            }
        );
        assert_eq!(
            dialog.permission_diffs[2],
            PermissionDiffLine {
                category: "本地只读路径",
                value: "~/.claude, ~/.codex".into(),
            }
        );
        assert_eq!(
            dialog.permission_diffs[3],
            PermissionDiffLine {
                category: "检测本机命令",
                value: "node, npx".into(),
            }
        );
    }

    #[test]
    fn local_only_slot_rejection_matches_current_and_legacy_gateway_messages() {
        assert!(is_local_only_slot_rejection(
            "400 Bad Request: agent-demo 属于桌面端本地插件，请在 ZenPie 桌面应用中安装与管理"
        ));
        assert!(is_local_only_slot_rejection(
            "skills-demo 是本机槽位插件，由桌面端 zenpie-agent 安装与管理"
        ));
        assert!(!is_local_only_slot_rejection("404 Not Found: release 缺失"));
    }
}
