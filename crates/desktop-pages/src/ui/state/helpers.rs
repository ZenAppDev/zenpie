pub use desktop_widgets::ui::state::helpers::*;



use std::time::{Duration, Instant};

use cpui::Ui;
use zenpie_x::ota::UpdateState;

use crate::pages::Status;
use crate::session::OtaSnapshot;
use crate::shell::NavGroupId;
use crate::ui::ShellView;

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

const APPLIED_UPDATE_HINT_PREFIX: &str = "已更新到 v";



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
