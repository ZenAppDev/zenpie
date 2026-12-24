pub const TOAST_AUTO_DISMISS: Duration = Duration::from_secs(3);
pub const OTA_DOWNLOADING_MESSAGE: &str = "正在下载并校验更新包…";
pub const OTA_CHECKING_MESSAGE: &str = "正在检查客户端更新…";

use super::LiveMatrix;
use crate::cli_install::CliInstallInfo;
pub use crate::federation::compact_host_port;
use crate::matrix::MatrixRow;
use crate::pages::Status;
use crate::plugins::{ApprovalDialogModel, PluginHost};
use crate::session::{
    Command, InstanceConnectionState, OtaSnapshot, WorkspaceServerSummary, WorkspaceTarget,
};
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::ThemePreset;
use crate::ui::ShellView;
use crate::win_install::InstallInfo;
use cpui::Ui;
pub use desktop_model::format::format_bytes;
use std::time::{Duration, Instant};
use zenpie_api::{
    MiddlewareBinding, ObserverBinding, PipelineConfig, PipelineStatus, PluginUiDescribe,
};
use zenpie_x::ota::UpdateState;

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
            let hay = format!("{} {} {}", item.title, item.subtitle, item.keywords).to_lowercase();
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

pub fn format_synced_ago(ts: Option<u64>) -> String {
    let Some(ts) = ts else {
        return "尚未同步".into();
    };
    let e = zenpie_x::now_unix_secs().saturating_sub(ts);
    if e < 60 {
        "刚刚同步".into()
    } else if e < 3600 {
        format!("上次同步：{} 分钟前", e / 60)
    } else if e < 86_400 {
        format!("上次同步：{} 小时前", e / 3600)
    } else {
        format!("上次同步：{} 天前", e / 86_400)
    }
}

pub fn initial_cli_install_info() -> CliInstallInfo {
    zenpie_x::dirs::Dirs::resolve(None)
        .ok()
        .map(|d| crate::cli_install::inspect(&d))
        .unwrap_or_default()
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

    fn plugin_ui_missing(&self, pid: &str) -> bool {
        !pid.is_empty()
            && !self.plugin_ui_cache.contains_key(pid)
            && !self.plugin_ui_loading.contains(pid)
            && !self.plugin_ui_errors.contains_key(pid)
    }

    pub fn ensure_plugin_ui_loaded(&self, plugin_id: &str) {
        if self.plugin_ui_missing(plugin_id) {
            let _ = self.tx.send(Command::LoadPluginUi(plugin_id.to_string()));
        }
    }

    pub fn ensure_plugin_ui_probe_once(&self, plugin_id: &str) {
        let pid = plugin_id.trim();
        if self.plugin_ui_missing(pid) {
            self.send_meta_request(
                format!("ui-probe:{pid}"),
                Command::LoadPluginUi(pid.to_string()),
            );
        }
    }

    fn send_meta_request(&self, key: String, cmd: Command) {
        if self
            .meta_requests_sent
            .lock()
            .is_ok_and(|mut g| g.insert(key))
        {
            let _ = self.tx.send(cmd);
        }
    }

    fn ensure_plugin_meta(
        &self,
        plugin_id: &str,
        cached: &Option<String>,
        prefix: &str,
        cmd: fn(String) -> Command,
    ) {
        let pid = plugin_id.trim();
        if !pid.is_empty() && cached.as_deref() != Some(pid) {
            self.send_meta_request(format!("{prefix}:{pid}"), cmd(pid.to_string()));
        }
    }

    pub fn ensure_mcp_curated_meta_loaded(&self, plugin_id: &str) {
        self.ensure_plugin_meta(
            plugin_id,
            &self.mcp_curated_meta_plugin,
            "mcp",
            Command::LoadMcpCuratedMeta,
        );
    }

    pub fn ensure_skills_curated_meta_loaded(&self, plugin_id: &str) {
        self.ensure_plugin_meta(
            plugin_id,
            &self.skills_curated_meta_plugin,
            "skills",
            Command::LoadSkillsCuratedMeta,
        );
    }

    pub fn ensure_custom_provider_presets_loaded(&self, plugin_id: &str) {
        self.ensure_plugin_meta(
            plugin_id,
            &self.custom_provider_presets_plugin,
            "presets",
            Command::LoadCustomProviderPresets,
        );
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
        if let Some(pid) = active_pid.filter(|s| s != "builtin")
            && self.protocol_meta_plugin.as_deref() != Some(pid.as_str())
        {
            self.send_meta_request(
                format!("protocol:{pid}"),
                Command::LoadProtocolMeta {
                    plugin_id: pid,
                    base_url: base_url.to_string(),
                },
            );
        }
    }
}

impl ShellView {
    pub(in crate::ui) fn toggle_sidebar_collapsed(&mut self) {
        self.sidebar_collapsed = !self.sidebar_collapsed;
        self.persist_prefs();
    }

    pub(in crate::ui) fn gateway_endpoint_and_status(&self) -> (String, Status) {
        let status = self
            .live
            .as_ref()
            .map_or(Status::Ok, |l| l.active_connection().status());
        if let Some(srv) = self.live.as_ref().and_then(|l| l.active_remote_server()) {
            return (srv.inference_url.clone(), status);
        }
        let raw = self
            .live
            .as_ref()
            .and_then(|l| l.overview.as_ref())
            .map(|ov| ov.status.inference_addr.as_str())
            .unwrap_or("127.0.0.1:3625");
        (crate::federation::normalize_http_url(raw), status)
    }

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
        Some(
            live.active_remote_server()
                .map_or_else(|| id.to_string(), |s| s.name.clone()),
        )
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
    *ota_hint = ota.topbar_hint.clone();
    let clear = match live_message.as_deref() {
        Some(OTA_CHECKING_MESSAGE) => !matches!(ota.state, UpdateState::Checking),
        Some(OTA_DOWNLOADING_MESSAGE) => !matches!(ota.state, UpdateState::Downloading { .. }),
        _ => false,
    };
    if clear {
        *live_message = None;
    }
    *live_ota = Some(ota);
}
