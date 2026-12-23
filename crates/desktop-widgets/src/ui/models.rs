use super::key_sheet::KeySheetHost;
use super::protocol::ProtocolWorkspaceState;
use crate::ui::models::catalog::{ProviderBrandGroup, auth_supports_api_key, login_methods};
use crate::ui::models::custom_std::ProviderStdOverlayState;
use crate::ui::models::login_sheet::{LoginTargetSpec, ProviderLoginOverlayState};
use crate::ui::models::route_editor::RouteEditorState;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProviderDetailTab {
    #[default]
    Keys,
    Models,
    PluginConfig,
}

#[derive(Debug, Default)]
pub struct ModelsWindowState {
    pub selected_group: Option<String>,
    pub provider_modal_open: bool,
    pub provider_search_query: String,
    pub remote_peer_detail: RemotePeerDetailState,
    pub location_filter: usize,
    pub inactive_folded_open: bool,
    pub provider_tab: ProviderDetailTab,
    pub selected_plan_by_group: BTreeMap<String, String>,
    pub pending_delete_std_instance: Option<String>,

    pub pending_open_key_input: Option<String>,
    pub keys_tab: ProviderKeysTabState,
    pub models_tab: ProviderModelsTabState,
    pub plugin_tab: ProviderPluginTabState,
    pub login_overlay: ProviderLoginOverlayState,
    pub custom_std_overlay: ProviderStdOverlayState,
    pub route_editor: RouteEditorState,
    pub protocol_ui: ProtocolWorkspaceState,
    pub key_sheets: KeySheetHost,
}

impl ModelsWindowState {
    pub fn focus_provider_for_key_setup(&mut self, plugin_id: String) {
        self.provider_search_query.clear();
        self.location_filter = 0;
        self.selected_group = Some(plugin_id.clone());
        self.provider_modal_open = true;
        self.provider_tab = ProviderDetailTab::Keys;
        self.pending_open_key_input = Some(plugin_id);
    }

    pub fn maybe_consume_pending_key_input(
        &mut self,
        group: &ProviderBrandGroup,
        snap: &keys_tab::KeysTabSnapshot,
    ) -> bool {
        let matches = self
            .pending_open_key_input
            .as_deref()
            .is_some_and(|want| want == group.plugin_id || want == group.key);
        if !matches {
            return false;
        }
        self.pending_open_key_input = None;
        self.keys_tab.sync_target(snap);
        let primary_empty = snap
            .primary_pool
            .as_ref()
            .is_none_or(|kp| kp.keys.is_empty());
        if !primary_empty {
            return false;
        }
        if auth_supports_api_key(&snap.active_auth) {
            self.keys_tab
                .open_add_form(snap.active_provider_id.clone(), Vec::new());
            return true;
        }
        let oauth_methods = login_methods(&snap.active_auth);
        if !oauth_methods.is_empty() {
            self.login_overlay.open(LoginTargetSpec {
                plugin_id: snap.plugin_id.clone(),
                provider_id: snap.active_provider_id.clone(),
                provider_name: snap.active_name.clone(),
                methods: oauth_methods,
                method_labels: snap.active_auth_labels.clone(),
            });
            return true;
        }
        false
    }
}

pub mod capabilities;
pub mod catalog;
pub mod custom_std;
pub mod keys_tab;
pub mod login_sheet;
pub mod models_tab;
pub mod plugin_fields;
pub mod plugin_tab;
pub mod pool_card;
pub mod rail;
pub mod remote_peer_detail;
pub mod route_aliases;
pub mod route_candidates;
pub mod route_catalog;
pub mod route_composer;
pub mod route_detail;
pub mod route_direct;
pub mod route_editor;
pub mod route_rail;
pub mod route_reasoning;
pub mod route_schema;
pub mod routing;

pub use keys_tab::{KeysTabSnapshot, ProviderKeysTabState};
pub use models_tab::ProviderModelsTabState;
pub use plugin_tab::ProviderPluginTabState;
pub use remote_peer_detail::RemotePeerDetailState;
pub use routing::resolve_router_engine_availability;
