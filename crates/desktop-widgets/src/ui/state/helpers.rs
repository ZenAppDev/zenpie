pub const TOAST_AUTO_DISMISS: Duration = Duration::from_secs(3);
pub const APPLIED_NOTICE_AUTO_DISMISS: Duration = Duration::from_secs(8);
pub const OTA_DOWNLOADING_MESSAGE: &str = "正在下载并校验更新包…";
pub const OTA_CHECKING_MESSAGE: &str = "正在检查客户端更新…";
use std::time::Duration;
use zenpie_api::{
    MiddlewareBinding, ObserverBinding, PipelineConfig, PipelineStatus, PluginUiDescribe,
};
use super::LiveMatrix;
use crate::cli_install::CliInstallInfo;
use crate::matrix::MatrixRow;
use crate::plugins::{ApprovalDialogModel, PluginHost};
use crate::session::{
    Command, InstanceConnectionState, WorkspaceServerSummary, WorkspaceTarget,
};
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::ThemePreset;
use crate::win_install::InstallInfo;
pub use crate::federation::compact_host_port;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalLoadingContext {
    pub request_id: u64,
    pub plugin_id: String,
    pub display_name: String,
    pub description: Option<String>,
    pub target_version: Option<String>,
    pub source: Option<String>,
    pub host: PluginHost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalModalState {
    Loading(ApprovalLoadingContext),
    Ready(ApprovalDialogModel),
    Failed {
        context: ApprovalLoadingContext,
        error: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    
    Context,
    
    Removed,
    
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    
    pub kind: DiffKind,
    
    pub text: String,
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub title: String,
    pub subtitle: String,
    pub keywords: String,
    pub action: PaletteAction,
}

pub fn filter_palette_items(query: &str, items: &[PaletteItem]) -> Vec<PaletteItem> {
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

pub type RowKey = (String, String);

pub fn row_key(row: &MatrixRow) -> RowKey {
    (row.plugin_id.clone(), row.assignment.id.clone())
}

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


pub fn initial_cli_install_info() -> CliInstallInfo {
    if let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None) {
        return crate::cli_install::inspect(&dirs);
    }
    CliInstallInfo::default()
}

pub fn initial_install_info() -> InstallInfo {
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

impl LiveMatrix {
    pub fn active_connection(&self) -> InstanceConnectionState {
        if self.active_workspace.is_local() {
            self.local_connection
        } else {
            self.remote_connection
        }
    }

    pub fn plugin_update_count(&self) -> usize {
        self.local_plugins.as_ref().map_or(0, |s| s.update_count)
    }

    
    pub fn plugin_icon_svg(&self, plugin_id: &str) -> Option<&str> {
        crate::plugins::resolve_plugin_icon_svg(
            plugin_id,
            self.local_plugins.as_ref(),
            self.remote_catalog.as_ref(),
        )
    }

    pub fn active_remote_server(&self) -> Option<&WorkspaceServerSummary> {
        let id = self.active_workspace.remote_id()?;
        self.workspace_servers.iter().find(|s| s.id == id)
    }

    
    pub fn is_plugin_updating(&self, plugin_id: &str) -> bool {
        self.batch_updating_plugins || self.updating_plugins.contains(plugin_id)
    }

    
    
    pub fn plugin_describe(&self, plugin_id: &str) -> Option<&PluginUiDescribe> {
        self.plugin_ui_cache.get(plugin_id)
    }

    
    pub fn ensure_plugin_ui_loaded(&self, plugin_id: &str) {
        if !plugin_id.is_empty()
            && !self.plugin_ui_cache.contains_key(plugin_id)
            && !self.plugin_ui_loading.contains(plugin_id)
            && !self.plugin_ui_errors.contains_key(plugin_id)
        {
            let _ = self.tx.send(Command::LoadPluginUi(plugin_id.to_string()));
        }
    }

    
    
    pub fn ensure_plugin_ui_probe_once(&self, plugin_id: &str) {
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

    pub fn ensure_mcp_curated_meta_loaded(&self, plugin_id: &str) {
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

    pub fn ensure_skills_curated_meta_loaded(&self, plugin_id: &str) {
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

    pub fn ensure_protocol_meta_loaded(&self, base_url: &str) {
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

    pub fn ensure_custom_provider_presets_loaded(&self, plugin_id: &str) {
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
