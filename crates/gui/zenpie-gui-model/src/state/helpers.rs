use std::time::Duration;

use zenpie_api::{
    CliInstallInfoDto, MiddlewareBinding, ObserverBinding, PipelineConfig, PipelineStatus,
    PluginUiDescribe,
};
use zenpie_x::ota::UpdateState;

use super::LiveMatrix;
pub use crate::federation::compact_host_port;
pub use crate::format::format_bytes;
use crate::i18n::{HostKey, Locale, host_f, host_t, host_text};
use crate::matrix::MatrixRow;
use crate::pages::Status;
use crate::plugins::{ApprovalDialogModel, PluginHost};
use crate::session::{
    Command, InstanceConnectionState, LogSource, OtaSnapshot, WorkspaceServerSummary,
    WorkspaceTarget,
};
use crate::shell::{PageId, PluginCategory, PluginSection, WorkspaceContext};
use crate::tokens::ThemePreset;

pub const TOAST_AUTO_DISMISS: Duration = Duration::from_secs(3);
pub const OTA_DOWNLOADING_MESSAGE: &str = host_text(Locale::ZhCn, HostKey::StateOtaDownloading);
pub const OTA_CHECKING_MESSAGE: &str = host_text(Locale::ZhCn, HostKey::StateOtaChecking);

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
    Ready(Box<ApprovalDialogModel>),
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
        return host_t(HostKey::StateSyncedNever).into();
    };
    let e = zenpie_x::now_unix_secs().saturating_sub(ts);
    if e < 60 {
        host_t(HostKey::StateSyncedJustNow).into()
    } else if e < 3600 {
        let count = (e / 60).to_string();
        host_f(HostKey::StateSyncedMinsAgo, &[("count", &count)])
    } else if e < 86_400 {
        let count = (e / 3600).to_string();
        host_f(HostKey::StateSyncedHoursAgo, &[("count", &count)])
    } else {
        let count = (e / 86_400).to_string();
        host_f(HostKey::StateSyncedDaysAgo, &[("count", &count)])
    }
}

pub fn initial_cli_install_info() -> CliInstallInfoDto {
    CliInstallInfoDto::default()
}

impl LiveMatrix {
    pub fn active_connection(&self) -> InstanceConnectionState {
        if self.active_workspace.is_local() {
            self.local_connection
        } else {
            self.remote_connection
        }
    }

    pub fn workspace_context(&self) -> WorkspaceContext {
        let is_local = self.active_workspace.is_local();
        let gateway_connected = self.active_connection().is_online();
        let has_host_local_fs = self.overview.as_ref().map_or(is_local, |o| {
            o.status.capabilities.host_local_fs
                || (is_local && o.status.capabilities.protocol_version == 0)
        });
        WorkspaceContext {
            is_local_workspace: is_local,
            gateway_connected,
            gateway_has_host_local_fs: has_host_local_fs,
            has_local_gateway_binary: self.local_gateway.is_available(),
        }
    }

    pub fn active_log_files(&self) -> &[zenpie_api::LogFileInfo] {
        match self.log_source {
            LogSource::Gateway => &self.gateway_log_files,
            LogSource::Gui => &self.gui_log_files,
        }
    }

    pub fn can_apply_both_updates(&self) -> bool {
        self.active_workspace.is_local()
            && self.local_connection.is_online()
            && self
                .gui_ota
                .as_ref()
                .is_some_and(OtaSnapshot::has_pending_or_available)
            && self
                .gateway_ota
                .as_ref()
                .is_some_and(OtaSnapshot::has_pending_or_available)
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
        let pid = plugin_id.trim();
        if self.plugin_ui_missing(pid) {
            self.send_meta_request(
                format!("ui-load:{pid}"),
                Command::LoadPluginUi(pid.to_string()),
            );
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

pub fn recover_startup_connection_status(
    status: &mut Status,
    message: &mut Option<String>,
    has_overview: bool,
) {
    if *status == Status::Idle || (*status == Status::Error && !has_overview) {
        *message = None;
    }
    *status = Status::Ok;
}

pub fn combined_ota_hint(
    gui_ota: Option<&OtaSnapshot>,
    gateway_ota: Option<&OtaSnapshot>,
) -> Option<String> {
    let gui_has = gui_ota.is_some_and(OtaSnapshot::has_pending_or_available);
    let gw_has = gateway_ota.is_some_and(OtaSnapshot::has_pending_or_available);
    if gui_has && gw_has {
        return Some(host_t(HostKey::UpdaterBothAvailable).into());
    }
    gui_ota
        .and_then(|o| o.topbar_hint.clone())
        .or_else(|| gateway_ota.and_then(|o| o.topbar_hint.clone()))
}

pub fn apply_ota_update(
    ota_hint: &mut Option<String>,
    live_message: &mut Option<String>,
    slot: &mut Option<OtaSnapshot>,
    other: Option<&OtaSnapshot>,
    ota: OtaSnapshot,
) {
    let clear = match live_message.as_deref() {
        Some(msg)
            if msg == host_text(Locale::ZhCn, HostKey::StateOtaChecking)
                || msg == host_text(Locale::EnUs, HostKey::StateOtaChecking) =>
        {
            !matches!(ota.state, UpdateState::Checking)
        }
        Some(msg)
            if msg == host_text(Locale::ZhCn, HostKey::StateOtaDownloading)
                || msg == host_text(Locale::EnUs, HostKey::StateOtaDownloading) =>
        {
            !matches!(ota.state, UpdateState::Downloading { .. })
        }
        _ => false,
    };
    if clear {
        *live_message = None;
    }
    *slot = Some(ota);
    *ota_hint = combined_ota_hint(slot.as_ref(), other);
}
