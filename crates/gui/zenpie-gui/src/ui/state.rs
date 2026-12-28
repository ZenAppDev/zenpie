mod appearance;
mod navigation;
mod preview_fixture;
pub use crate::model::state::usage_state;

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::model::pages::Status;
use crate::model::session::{self, Command, InstanceConnectionState, Update};
pub use crate::model::state::{
    ApprovalLoadingContext, ApprovalModalState, LiveMatrix, OTA_CHECKING_MESSAGE,
    OTA_DOWNLOADING_MESSAGE, PaletteAction, PaletteItem, TOAST_AUTO_DISMISS, UiSideEffect,
    apply_ota_update, compact_host_port, filter_palette_items, format_bytes, format_synced_ago,
    pipeline_status_to_config, row_key,
};
use crate::model::tokens::size;
use cpui::Ui;

use super::ShellView;

impl ShellView {
    pub fn attach_waker(&mut self, waker: cpui::Waker) {
        if let Ok(mut guard) = self.wake_slot.write() {
            let cb = waker.clone();
            *guard = Some(Arc::new(move || cb.wake()));
        }
        waker.wake();
    }

    pub fn take_quit_request(&mut self) -> bool {
        std::mem::take(&mut self.pending_quit)
    }

    pub(in crate::ui) fn push_toast(&mut self, message: impl Into<String>, is_error: bool) {
        self.push_toast_str(&message.into(), is_error);
    }

    #[inline(never)]
    fn push_toast_str(&mut self, msg: &str, is_error: bool) {
        let trimmed = msg.trim();
        if trimmed.is_empty() {
            return;
        }
        let now = Instant::now();
        if let Some((last, at)) = &self.toast_last
            && last == trimmed
            && now.saturating_duration_since(*at) < Duration::from_millis(1500)
        {
            return;
        }
        self.toast_last = Some((trimmed.to_string(), now));
        self.pending_toasts.push((trimmed.to_string(), is_error));
    }

    pub fn connect_with_options(&mut self, options: session::SessionStartOptions) {
        let initial_message = if options.no_local_gateway {
            "请连接远程服务或安装本地服务"
        } else {
            "正在连接本地服务…"
        };
        let (tx, updates) = session::connect_client_with_options(
            options,
            Arc::clone(&self.wake_slot),
            Arc::clone(&self.ui_busy),
        );
        self.updates_rx = Some(updates);
        self.capabilities.clear();
        self.live = Some(LiveMatrix {
            local_connection: InstanceConnectionState::Connecting,
            local_version: None,
            remote_connection: InstanceConnectionState::Connecting,
            models_tab: usize::from(self.page == crate::model::shell::PageId::Routing),
            mcp_enabled: false,
            router_enabled: false,
            status: Status::Idle,
            message: Some(initial_message.into()),
            ..LiveMatrix::base(tx)
        });
        self.rebuild_nav();
        self.on_page_entered();
    }

    pub fn poll_updates(&mut self) -> bool {
        let mut changed = false;

        let mut drained = Vec::new();
        if let Some(rx) = &mut self.updates_rx {
            while let Ok(update) = rx.try_recv() {
                drained.push(update);
            }
        }
        for update in drained {
            self.apply_session_update(update);
            changed = true;
        }

        let now = Instant::now();
        if let Some(deadline) = self.gateway_copied_until
            && now >= deadline
        {
            self.gateway_copied_until = None;
            self.gateway_copied = false;
            changed = true;
        }
        if let Some(deadline) = self.bounds_save_deadline
            && now >= deadline
        {
            self.bounds_save_deadline = None;
            self.persist_prefs();
        }

        changed
    }

    pub(in crate::ui) fn record_window_bounds(&mut self, ui: &Ui<'_>) {
        let (raw_w, raw_h) = ui.window_size();
        let w = raw_w.max(size::MIN_WINDOW.0);
        let h = raw_h.max(size::MIN_WINDOW.1);
        let pos = ui.window_position();
        let maximized = ui.window_maximized();
        self.last_window_geometry = (w, h, pos, maximized);

        let Some(live) = &mut self.live else { return };
        let prev = &live.prefs.window;
        let pos_same = match (prev.x, prev.y, pos) {
            (Some(px), Some(py), Some((x, y))) => (px - x).abs() < 2.0 && (py - y).abs() < 2.0,
            (_, _, None) => true,
            _ => false,
        };
        let unchanged = prev.maximized == maximized
            && (prev.width - w).abs() < 2.0
            && (prev.height - h).abs() < 2.0
            && pos_same;
        if unchanged {
            return;
        }
        live.prefs.window.maximized = maximized;
        if !maximized {
            live.prefs.window.width = w;
            live.prefs.window.height = h;
            if let Some((x, y)) = pos {
                live.prefs.window.x = Some(x);
                live.prefs.window.y = Some(y);
            }
        }
        self.bounds_save_deadline = Some(Instant::now() + Duration::from_millis(400));
    }

    fn consume_pending_remote_provider(&mut self, switched_to_remote: bool) -> Option<String> {
        let (target_node, provider_id) = self.pending_remote_provider.take()?;
        if !switched_to_remote {
            return None;
        }
        let active_remote = self
            .live
            .as_ref()
            .and_then(|l| l.active_workspace.remote_id());
        (active_remote == Some(target_node.as_str())).then_some(provider_id)
    }

    pub(in crate::ui) fn apply_session_update(&mut self, update: Update) {
        let Some(live) = &mut self.live else { return };
        let effects = live.apply_update(update, &self.page, &mut self.capabilities);
        for effect in effects {
            match effect {
                UiSideEffect::WorkspaceChanged { switched_to_remote } => {
                    crate::ui::agents::reset_agents_ui_for_workspace_switch();
                    self.clear_plugin_inspector();
                    self.update_dialog_open = false;
                    let matched_provider = self.consume_pending_remote_provider(switched_to_remote);
                    if switched_to_remote {
                        self.expanded_groups
                            .remove(&crate::model::shell::NavGroupId::Settings);
                        if let Some(provider_id) = matched_provider {
                            self.models_ui.focus_provider_group(provider_id);
                            self.goto(crate::model::shell::PageId::Providers);
                        } else {
                            self.goto(crate::model::shell::PageId::Overview);
                        }
                    }
                }
                UiSideEffect::RebuildNav => self.rebuild_nav(),
                UiSideEffect::CloseRemoteSheet => {
                    self.remote_sheet_open = false;
                    self.pending_pairing_prefill = None;
                }
                UiSideEffect::GuiOtaUpdated { ota } => {
                    let ota = *ota;
                    if !matches!(
                        ota.state,
                        crate::model::util::UpdateState::Ready(_)
                            | crate::model::util::UpdateState::Applying { .. }
                    ) && !crate::model::updater::is_ota_apply_in_progress()
                    {
                        self.ota_restarting = false;
                    }
                    if let Some(live) = &mut self.live {
                        let gw = live.gateway_ota.clone();
                        apply_ota_update(
                            &mut self.ota_hint,
                            &mut live.message,
                            &mut live.gui_ota,
                            gw.as_ref(),
                            ota,
                        );
                    }
                }
                UiSideEffect::GatewayOtaUpdated { ota } => {
                    let ota = *ota;
                    if let Some(live) = &mut self.live {
                        let gui = live.gui_ota.clone();
                        apply_ota_update(
                            &mut self.ota_hint,
                            &mut live.message,
                            &mut live.gateway_ota,
                            gui.as_ref(),
                            ota,
                        );
                    }
                }
                UiSideEffect::RequestQuit => self.pending_quit = true,
                UiSideEffect::HydratePrefs(prefs) => self.hydrate_prefs(&prefs),
                UiSideEffect::CopyToClipboard { text, toast } => {
                    self.pending_clipboard = Some((text, toast));
                }
                UiSideEffect::ExternalSkills(skills) => self.external_skills = skills,
                UiSideEffect::ExternalSkillsLoading(loading) => {
                    self.external_skills_loading = loading;
                }
                UiSideEffect::FocusInstalledProvider(plugin_id) => {
                    self.models_ui.focus_provider_for_key_setup(plugin_id);
                    self.navigate_to(crate::model::shell::PageId::Providers);
                }
                UiSideEffect::Toast { message, is_error } => self.push_toast(message, is_error),
                UiSideEffect::ClearOtaRestarting => self.ota_restarting = false,
            }
        }
    }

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
        (crate::model::federation::normalize_http_url(raw), status)
    }

    pub fn copy_gateway_endpoint(&mut self, ui: &mut Ui<'_>) {
        let (url, _) = self.gateway_endpoint_and_status();
        ui.copy_text(&url);
        self.gateway_copied = true;
        self.gateway_copied_until = Some(Instant::now() + Duration::from_millis(1800));
        self.push_toast("已复制服务接口地址", false);
    }

    pub(in crate::ui) fn workspace_context(&self) -> crate::model::shell::WorkspaceContext {
        self.live.as_ref().map_or(
            crate::model::shell::WorkspaceContext {
                is_local_workspace: true,
                gateway_connected: true,
                gateway_has_host_local_fs: true,
                has_local_gateway_binary: true,
            },
            LiveMatrix::workspace_context,
        )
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

    pub fn save_session_on_close(&mut self, _config_dir: &std::path::Path) {
        self.bounds_save_deadline = None;
        let (w, h, pos, maximized) = self.last_window_geometry;
        let apply_window = |window: &mut crate::model::prefs::WindowPrefs| {
            window.maximized = maximized;
            if !maximized && w >= size::MIN_WINDOW.0 && h >= size::MIN_WINDOW.1 {
                window.width = w;
                window.height = h;
                if let Some((x, y)) = pos {
                    window.x = Some(x);
                    window.y = Some(y);
                }
            }
        };
        if let Some(live) = &mut self.live {
            apply_window(&mut live.prefs.window);
            live.prefs.set_last_page(&self.page);
            live.prefs.last_scope = live.active_workspace.to_scope_key();
            let prefs = live.prefs.clone();
            let _ = live.tx.send(Command::SaveDesktopPrefs(prefs));
            let _ = live.tx.send(Command::CloseForTray);
        }
    }

    pub(in crate::ui) fn persist_prefs(&mut self) {
        let theme_preset = self.theme_preset;
        let appearance_mode = self.appearance_mode;
        let text_scale = self.text_scale;
        let reduce_motion = self.reduce_motion;
        let hide_accounts = self.hide_accounts;
        let sidebar_collapsed = self.sidebar_collapsed;
        let page = self.page.clone();
        if let Some(live) = &mut self.live {
            live.prefs.theme_preset = theme_preset;
            live.prefs.appearance_mode = appearance_mode;
            live.prefs.text_scale = text_scale;
            live.prefs.reduce_motion = reduce_motion;
            live.prefs.hide_accounts = hide_accounts;
            live.prefs.sidebar_collapsed = sidebar_collapsed;
            live.prefs.set_last_page(&page);
            live.prefs.plugin_section = live.plugin_section;
            live.prefs.installed_plugin_category = live.installed_plugin_category;
            live.prefs.marketplace_plugin_category = live.marketplace_plugin_category;
            live.prefs.last_scope = live.active_workspace.to_scope_key();
            live.prefs.selections = live.selected.clone();
            let _ = live.tx.send(Command::SaveDesktopPrefs(live.prefs.clone()));
        }
    }
}
