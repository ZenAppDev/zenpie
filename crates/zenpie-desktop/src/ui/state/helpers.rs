//! `ShellView` 与运行态公用对比、命令面板过滤、侧栏/网关状态辅助与字节/时间格式化函数。

use std::time::{Duration, Instant};

use cpui::Ui;
use zenpie_api::{
    MiddlewareBinding, ObserverBinding, PipelineConfig, PipelineStatus, PluginUiDescribe,
};
use zenpie_x::ota::UpdateState;

use super::LiveMatrix;
use crate::cli_install::CliInstallInfo;
use crate::matrix::MatrixRow;
use crate::pages::Status;
use crate::plugins::{ApprovalDialogModel, PluginHost};
use crate::session::{
    Command, InstanceConnectionState, OtaSnapshot, WorkspaceServerSummary, WorkspaceTarget,
};
use crate::shell::{NavGroupId, PageId, PluginCategory, PluginSection};
use crate::tokens::ThemePreset;
use crate::ui::ShellView;
use crate::win_install::InstallInfo;

/// 预览弹窗处于加载中或失败态时的本地已知上下文（点击即开骨架屏与失败重试共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct ApprovalLoadingContext {
    pub(in crate::ui) request_id: u64,
    pub(in crate::ui) plugin_id: String,
    pub(in crate::ui) display_name: String,
    pub(in crate::ui) description: Option<String>,
    pub(in crate::ui) target_version: Option<String>,
    pub(in crate::ui) source: Option<String>,
    pub(in crate::ui) host: PluginHost,
}

/// 插件安装/更新权限确认弹窗状态机：加载骨架屏 -> 权限核验就绪 / 失败可重试。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) enum ApprovalModalState {
    Loading(ApprovalLoadingContext),
    Ready(ApprovalDialogModel),
    Failed {
        context: ApprovalLoadingContext,
        error: String,
    },
}

/// 逐行 Diff 的行类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    /// Unchanged context line.
    Context,
    /// Removed line (`-`).
    Removed,
    /// Added line (`+`).
    Added,
}

/// 逐行 Diff 的一行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// Diff line classification.
    pub kind: DiffKind,
    /// Line text without leading `+`/`-` prefix.
    pub text: String,
}

/// 基于 LCS 计算 `before` 与 `after` 的真实逐行增删对比（超出行数保护上限时回退为整块替换）。
pub fn unified_diff_lines(before: Option<&str>, after: Option<&str>) -> Vec<DiffLine> {
    let old: Vec<&str> = before.map(|s| s.lines().collect()).unwrap_or_default();
    let new: Vec<&str> = after.map(|s| s.lines().collect()).unwrap_or_default();
    if old == new {
        return Vec::new();
    }
    const MAX_LCS_LINES: usize = 400;
    if old.len() > MAX_LCS_LINES || new.len() > MAX_LCS_LINES {
        let mut out = Vec::with_capacity(old.len() + new.len());
        for l in old {
            out.push(DiffLine {
                kind: DiffKind::Removed,
                text: l.to_string(),
            });
        }
        for l in new {
            out.push(DiffLine {
                kind: DiffKind::Added,
                text: l.to_string(),
            });
        }
        return out;
    }
    let m = old.len();
    let n = new.len();
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if old[i] == new[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if old[i] == new[j] {
            out.push(DiffLine {
                kind: DiffKind::Context,
                text: old[i].to_string(),
            });
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(DiffLine {
                kind: DiffKind::Removed,
                text: old[i].to_string(),
            });
            i += 1;
        } else {
            out.push(DiffLine {
                kind: DiffKind::Added,
                text: new[j].to_string(),
            });
            j += 1;
        }
    }
    while i < m {
        out.push(DiffLine {
            kind: DiffKind::Removed,
            text: old[i].to_string(),
        });
        i += 1;
    }
    while j < n {
        out.push(DiffLine {
            kind: DiffKind::Added,
            text: new[j].to_string(),
        });
        j += 1;
    }
    out
}

/// 命令面板动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) enum PaletteAction {
    Goto(PageId),
    OpenPlugins(PluginSection, PluginCategory),
    OpenRemotePairing(Option<String>),
    SelectWorkspace(WorkspaceTarget),
    ToggleTheme,
    SetThemePreset(ThemePreset),
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleHideAccounts,
    ToggleSidebar,
    RefreshPlugins,
    CheckUpdates,
}

/// 命令面板候选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct PaletteItem {
    pub(in crate::ui) title: String,
    pub(in crate::ui) subtitle: String,
    pub(in crate::ui) keywords: String,
    pub(in crate::ui) action: PaletteAction,
}

/// 按关键词（不区分大小写、多词 AND 匹配）过滤命令面板条目。
pub(in crate::ui) fn filter_palette_items(query: &str, items: &[PaletteItem]) -> Vec<PaletteItem> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();
    if terms.is_empty() {
        return items.to_vec();
    }
    items
        .iter()
        .filter(|item| {
            let hay = format!(
                "{} {} {}",
                item.title.to_lowercase(),
                item.subtitle.to_lowercase(),
                item.keywords.to_lowercase()
            );
            terms.iter().all(|t| hay.contains(t))
        })
        .cloned()
        .collect()
}

pub(in crate::ui) type RowKey = (String, String);

pub(in crate::ui) fn row_key(row: &MatrixRow) -> RowKey {
    (row.plugin_id.clone(), row.assignment.id.clone())
}

/// Convert runtime [`PipelineStatus`] back into a savable [`PipelineConfig`].
pub fn pipeline_status_to_config(status: &PipelineStatus) -> PipelineConfig {
    PipelineConfig {
        middlewares: status
            .middlewares
            .iter()
            .map(|m| MiddlewareBinding {
                plugin_id: m.plugin_id.clone(),
                enabled: m.enabled,
                surfaces: m.surfaces.clone(),
                on_error: m.on_error,
                timeout_ms: m.timeout_ms,
            })
            .collect(),
        observers: status
            .observers
            .iter()
            .map(|o| ObserverBinding {
                plugin_id: o.plugin_id.clone(),
                enabled: o.enabled,
                events: o.events.clone(),
                queue_capacity: o.queue_capacity,
                flush_interval_secs: o.flush_interval_secs,
                timeout_ms: o.timeout_ms,
            })
            .collect(),
    }
}

/// Format byte sizes cleanly (`B` / `KiB` / `MiB` / `GiB`).
pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;
    if bytes >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// Format a unix timestamp as a plain-Chinese relative "synced ago" phrase.
pub fn format_synced_ago(ts: Option<u64>) -> String {
    let Some(ts) = ts else {
        return "尚未同步".into();
    };
    let elapsed = zenpie_x::now_unix_secs().saturating_sub(ts);
    if elapsed < 60 {
        "刚刚同步".into()
    } else if elapsed < 3600 {
        format!("上次同步：{} 分钟前", elapsed / 60)
    } else if elapsed < 86_400 {
        format!("上次同步：{} 小时前", elapsed / 3600)
    } else {
        format!("上次同步：{} 天前", elapsed / 86_400)
    }
}

/// Strip scheme and trailing slash from an endpoint URL for compact badge display.
pub use crate::federation::compact_host_port;

pub(super) fn initial_cli_install_info() -> CliInstallInfo {
    if let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None) {
        return crate::cli_install::inspect(&dirs);
    }
    CliInstallInfo::default()
}

pub(super) fn initial_install_info() -> InstallInfo {
    if let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None) {
        return crate::win_install::windows_install_info(&dirs);
    }
    InstallInfo {
        bin_dir: std::path::PathBuf::new(),
        installed_exe: std::path::PathBuf::new(),
        current_exe: std::env::current_exe().ok(),
        running_from_install_dir: false,
        installed_exe_exists: false,
        desktop_shortcut: None,
        desktop_shortcut_exists: false,
        start_menu_shortcut: None,
        start_menu_shortcut_exists: false,
        portable_override: crate::win_install::is_no_install_env_active(),
    }
}

impl ShellView {
    pub(in crate::ui) fn toggle_sidebar_collapsed(&mut self) {
        self.sidebar_collapsed = !self.sidebar_collapsed;
        self.persist_prefs();
    }

    pub(in crate::ui) fn toggle_nav_group(&mut self, id: NavGroupId) {
        if self.expanded_groups.contains(&id) {
            self.expanded_groups.remove(&id);
        } else {
            self.expanded_groups.insert(id);
        }
    }

    pub(in crate::ui) fn gateway_endpoint_and_status(&self) -> (String, Status) {
        let status = self
            .live
            .as_ref()
            .map_or(Status::Ok, |live| live.active_connection().status());
        if let Some(srv) = self.live.as_ref().and_then(|l| l.active_remote_server()) {
            return (srv.inference_url.clone(), status);
        }
        let raw_addr = self
            .live
            .as_ref()
            .and_then(|l| l.overview.as_ref())
            .map(|ov| ov.status.inference_addr.clone())
            .unwrap_or_else(|| "127.0.0.1:3625".to_string());
        let url = crate::federation::normalize_http_url(&raw_addr);
        (url, status)
    }

    /// Copy the active gateway inference URL to the system clipboard and flash confirmation.
    pub fn copy_gateway_endpoint(&mut self, ui: &mut Ui<'_>) {
        let (url, _) = self.gateway_endpoint_and_status();
        ui.copy_text(&url);
        self.gateway_copied = true;
        self.gateway_copied_until = Some(Instant::now() + Duration::from_millis(1800));
        self.push_toast("已复制服务接口地址", false);
    }

    pub(in crate::ui) fn is_remote_workspace(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|l| !l.active_workspace.is_local())
    }

    pub(in crate::ui) fn active_remote_label(&self) -> Option<String> {
        let live = self.live.as_ref()?;
        let id = live.active_workspace.remote_id()?;
        if let Some(srv) = live.active_remote_server() {
            Some(srv.name.clone())
        } else {
            Some(id.to_string())
        }
    }
}

impl LiveMatrix {
    pub(in crate::ui) fn active_connection(&self) -> InstanceConnectionState {
        if self.active_workspace.is_local() {
            self.local_connection
        } else {
            self.remote_connection
        }
    }

    pub(in crate::ui) fn plugin_update_count(&self) -> usize {
        self.local_plugins.as_ref().map_or(0, |s| s.update_count)
    }

    /// 查找指定插件的安全 SVG 图标源码（优先已安装插件，回退市场缓存图标）。
    pub(in crate::ui) fn plugin_icon_svg(&self, plugin_id: &str) -> Option<&str> {
        crate::plugins::resolve_plugin_icon_svg(
            plugin_id,
            self.local_plugins.as_ref(),
            self.remote_catalog.as_ref(),
        )
    }

    pub(in crate::ui) fn active_remote_server(&self) -> Option<&WorkspaceServerSummary> {
        let id = self.active_workspace.remote_id()?;
        self.workspace_servers.iter().find(|s| s.id == id)
    }

    /// 判断指定插件当前是否正处于单个更新或常规批量更新中（用于将更新按钮置为 loading 并防重入）。
    pub(in crate::ui) fn is_plugin_updating(&self, plugin_id: &str) -> bool {
        self.batch_updating_plugins || self.updating_plugins.contains(plugin_id)
    }

    /// Look up cached `PluginUiDescribe` for any active gateway/local plugin (e.g. `mcp-hub`,
    /// `skills-hub`, `router-core`).
    pub(in crate::ui) fn plugin_describe(&self, plugin_id: &str) -> Option<&PluginUiDescribe> {
        self.plugin_ui_cache.get(plugin_id)
    }

    /// Trigger `Command::LoadPluginUi` once if `plugin_id` is not yet cached, loading, or errored.
    pub(in crate::ui) fn ensure_plugin_ui_loaded(&self, plugin_id: &str) {
        if !plugin_id.is_empty()
            && !self.plugin_ui_cache.contains_key(plugin_id)
            && !self.plugin_ui_loading.contains(plugin_id)
            && !self.plugin_ui_errors.contains_key(plugin_id)
        {
            let _ = self.tx.send(Command::LoadPluginUi(plugin_id.to_string()));
        }
    }

    /// Trigger `Command::LoadPluginUi` at most once per workspace session to probe plugin UI
    /// capabilities (e.g. an active provider plugin whose `list-providers` is currently empty).
    pub(in crate::ui) fn ensure_plugin_ui_probe_once(&self, plugin_id: &str) {
        let pid = plugin_id.trim();
        if pid.is_empty()
            || self.plugin_ui_cache.contains_key(pid)
            || self.plugin_ui_loading.contains(pid)
            || self.plugin_ui_errors.contains_key(pid)
        {
            return;
        }
        let key = format!("ui-probe:{pid}");
        if self
            .meta_requests_sent
            .lock()
            .is_ok_and(|mut g| g.insert(key))
        {
            let _ = self.tx.send(Command::LoadPluginUi(pid.to_string()));
        }
    }

    pub(in crate::ui) fn ensure_mcp_curated_meta_loaded(&self, plugin_id: &str) {
        let pid = plugin_id.trim();
        if pid.is_empty() || self.mcp_curated_meta_plugin.as_deref() == Some(pid) {
            return;
        }
        let key = format!("mcp:{pid}");
        if self
            .meta_requests_sent
            .lock()
            .is_ok_and(|mut g| g.insert(key))
        {
            let _ = self.tx.send(Command::LoadMcpCuratedMeta(pid.to_string()));
        }
    }

    pub(in crate::ui) fn ensure_skills_curated_meta_loaded(&self, plugin_id: &str) {
        let pid = plugin_id.trim();
        if pid.is_empty() || self.skills_curated_meta_plugin.as_deref() == Some(pid) {
            return;
        }
        let key = format!("skills:{pid}");
        if self
            .meta_requests_sent
            .lock()
            .is_ok_and(|mut g| g.insert(key))
        {
            let _ = self
                .tx
                .send(Command::LoadSkillsCuratedMeta(pid.to_string()));
        }
    }

    pub(in crate::ui) fn ensure_protocol_meta_loaded(&self, base_url: &str) {
        let active_pid = self
            .protocol
            .active_plugin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.local_plugins.as_ref().and_then(|lp| {
                    lp.installed
                        .iter()
                        .find(|r| r.active && r.slots.iter().any(|s| s == "protocol"))
                        .map(|r| r.id.clone())
                })
            });
        let Some(pid) = active_pid.filter(|s| s != "builtin") else {
            return;
        };
        if self.protocol_meta_plugin.as_deref() == Some(pid.as_str()) {
            return;
        };
        let key = format!("protocol:{pid}");
        if self
            .meta_requests_sent
            .lock()
            .is_ok_and(|mut g| g.insert(key))
        {
            let _ = self.tx.send(Command::LoadProtocolMeta {
                plugin_id: pid,
                base_url: base_url.to_string(),
            });
        }
    }

    pub(in crate::ui) fn ensure_custom_provider_presets_loaded(&self, plugin_id: &str) {
        let pid = plugin_id.trim();
        if pid.is_empty() || self.custom_provider_presets_plugin.as_deref() == Some(pid) {
            return;
        }
        let key = format!("presets:{pid}");
        if self
            .meta_requests_sent
            .lock()
            .is_ok_and(|mut g| g.insert(key))
        {
            let _ = self
                .tx
                .send(Command::LoadCustomProviderPresets(pid.to_string()));
        }
    }
}

pub(in crate::ui) const OTA_CHECKING_MESSAGE: &str = "正在检查客户端更新…";
pub(super) const OTA_DOWNLOADING_MESSAGE: &str = "正在下载并校验更新包…";
const APPLIED_UPDATE_HINT_PREFIX: &str = "已更新到 v";

/// Duration after which a one-time post-update TopBar notice (`已更新到 vX.Y.Z`) auto-dismisses.
pub const APPLIED_NOTICE_AUTO_DISMISS: Duration = Duration::from_secs(8);
/// Duration after which floating Shell toast notifications auto-dismiss.
pub const TOAST_AUTO_DISMISS: Duration = Duration::from_secs(3);

pub(in crate::ui) fn is_applied_update_hint(hint: &str) -> bool {
    hint.starts_with(APPLIED_UPDATE_HINT_PREFIX)
}

pub(in crate::ui) fn dismiss_applied_ota_hint(ota_hint: &mut Option<String>) -> bool {
    if ota_hint.as_deref().is_some_and(is_applied_update_hint) {
        *ota_hint = None;
        true
    } else {
        false
    }
}

pub(in crate::ui) fn recover_startup_connection_status(
    status: &mut Status,
    message: &mut Option<String>,
    has_overview: bool,
) {
    if *status == Status::Idle || (*status == Status::Error && !has_overview) {
        *message = None;
    }
    *status = Status::Ok;
}

pub(in crate::ui) fn apply_ota_update(
    ota_hint: &mut Option<String>,
    live_message: &mut Option<String>,
    live_ota: &mut Option<OtaSnapshot>,
    ota: OtaSnapshot,
) {
    if let Some(hint) = &ota.topbar_hint {
        *ota_hint = Some(hint.clone());
    } else {
        let preserve_applied_notice = ota_hint.as_deref().is_some_and(is_applied_update_hint);
        if !preserve_applied_notice {
            *ota_hint = None;
        }
    }

    let clear_transient_message = match live_message.as_deref() {
        Some(OTA_CHECKING_MESSAGE) => !matches!(ota.state, UpdateState::Checking),
        Some(OTA_DOWNLOADING_MESSAGE) => !matches!(ota.state, UpdateState::Downloading { .. }),
        _ => false,
    };
    if clear_transient_message {
        *live_message = None;
    }

    *live_ota = Some(ota);
}
