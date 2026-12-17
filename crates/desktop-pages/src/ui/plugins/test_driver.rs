

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use cpui::Rect;
use serde_json::Value;
use zenpie_api::{
    ModelPolicyDto, NetworkConfigDto, PipelineStatus, ProtocolStatus, ProviderModelsResponse,
    RouterConfigDto, WebSearchPolicyDto,
};
use zenpie_decl::{PluginUiDescribe, StatusView};
use zenpie_x::dirs::Dirs;

use super::inspector::DETAIL_ACTION_TIMEOUT;
use super::search::{
    TestTapBridge, mark_test_tap_active, pump_test_tap, read_plugins_ui, with_plugins_ui_mut,
};
use crate::agent_sync::GlobalRulesSnapshot;
use crate::pages::Status;
use crate::plugins::{
    ApprovalDialogModel, LocalPluginsSnapshot, PluginDispatchedEvent, PluginInspectorDebugSnapshot,
    PluginSessionTap, RemoteCatalogSnapshot,
};
use crate::prefs::DesktopPrefs;
use crate::session::{Command, InstanceConnectionState, Update, WorkspaceTarget};
use crate::shell::{CapabilityPlugin, PluginCategory, PluginSection};
use crate::ui::ShellView;
use crate::ui::state::{ApprovalModalState, LiveMatrix};
use crate::win_install::windows_install_info;

impl ShellView {
    
    pub const fn plugin_detail_action_timeout() -> Duration {
        DETAIL_ACTION_TIMEOUT
    }

    
    pub fn connect_plugin_test_tap(&mut self) -> PluginSessionTap {
        mark_test_tap_active();
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
        let (tap_tx, tap_rx) = tokio::sync::mpsc::unbounded_channel::<PluginDispatchedEvent>();
        let fallback_dirs = Dirs::under(Path::new("."));
        let install_info = windows_install_info(&fallback_dirs);

        self.live = Some(LiveMatrix {
            tx: cmd_tx,
            active_workspace: WorkspaceTarget::Local,
            local_inference_url: "http://127.0.0.1:3625".into(),
            local_connection: InstanceConnectionState::Running,
            local_version: Some(env!("CARGO_PKG_VERSION").into()),
            remote_connection: InstanceConnectionState::Running,
            workspace_servers: Vec::new(),
            remote_probe_testing: false,
            remote_probe_result: None,
            probing_servers: BTreeSet::new(),
            remote_connect_busy: false,
            remote_connect_result: None,
            rows: Vec::new(),
            agents: Vec::new(),
            selected: BTreeMap::new(),
            drafts: BTreeMap::new(),
            overview: None,
            keypools: Vec::new(),
            providers: Vec::new(),
            provider_capabilities: Vec::new(),
            provider_models: ProviderModelsResponse::default(),
            model_policy: ModelPolicyDto::default(),
            web_search_policy: WebSearchPolicyDto::default(),
            detailed_models: Vec::new(),
            provider_models_refreshing: false,
            models_tab: 0,
            mcp_servers: Vec::new(),
            reflected_tools: Vec::new(),
            mcp_settings: Value::Null,
            mcp_test_results: BTreeMap::new(),
            pending_delete_mcp: None,
            router_settings: Value::Null,
            router_config: RouterConfigDto::default(),
            router_status: None,
            provider_std_settings: Value::Null,
            peers: Vec::new(),
            api_keys: Vec::new(),
            admin_keys: Vec::new(),
            zone_profiles: Vec::new(),
            issued_key: None,
            logs: Vec::new(),
            log_files: Vec::new(),
            selected_log_file: None,
            log_tail_content: String::new(),
            log_tail_loading: false,
            traces: Vec::new(),
            selected_trace_id: None,
            usage: crate::ui::state::usage_state::LiveUsageState::default(),
            network_config: NetworkConfigDto::default(),
            network_config_seq: 0,
            network_test_result: None,
            network_testing: false,
            provider_quotas: None,
            provider_quotas_fetched_at: None,
            provider_quotas_loading: false,
            sse_connected: true,
            usage_last_refreshed: None,
            pipeline: PipelineStatus::default(),
            protocol: ProtocolStatus::default(),
            log_filter: 0,
            autostart: false,
            ota: None,
            local_plugins: Some(LocalPluginsSnapshot::default()),
            remote_catalog: None,
            catalog_syncing: false,
            batch_updating_plugins: false,
            updating_plugins: BTreeSet::new(),
            storage: None,
            sync: None,
            generated_sync_key: None,
            prefs: DesktopPrefs::default(),
            plugin_section: PluginSection::Installed,
            installed_plugin_category: PluginCategory::All,
            marketplace_plugin_category: PluginCategory::All,
            snapshot_loaded: true,
            pending_focus_agent: None,
            mcp_enabled: true,
            skills_enabled: true,
            plugin_ui_cache: BTreeMap::new(),
            plugin_status_views: BTreeMap::new(),
            plugin_ui_loading: BTreeSet::new(),
            plugin_ui_errors: BTreeMap::new(),
            plugin_action_results: BTreeMap::new(),
            plugin_action_latest: BTreeMap::new(),
            plugin_action_running: BTreeMap::new(),
            mcp_curated_meta: crate::matrix::catalog::McpCuratedCatalogMeta::default(),
            mcp_curated_meta_plugin: None,
            skills_curated_meta: crate::matrix::skills_catalog::SkillsCuratedCatalogMeta::default(),
            skills_curated_meta_plugin: None,
            protocol_catalog: None,
            protocol_snippets: None,
            protocol_meta_plugin: None,
            custom_provider_presets: None,
            custom_provider_presets_plugin: None,
            meta_requests_sent: std::sync::Mutex::new(BTreeSet::new()),
            install_info,
            cli_install_info: crate::cli_install::CliInstallInfo::default(),
            cli_install_busy: false,
            approval: None,
            approval_request_seq: 0,
            pending_remove: None,
            agent_rows: Vec::new(),
            global_rules: GlobalRulesSnapshot::default(),
            agent_preview: None,
            agent_pending_changes: BTreeMap::new(),
            status: Status::Ok,
            message: None,
        });
        self.rebuild_nav();
        with_plugins_ui_mut(self, |st| {
            st.test_tap_bridge = Some(TestTapBridge { cmd_rx, tap_tx });
            st.virtual_clock_offset = Duration::ZERO;
        });
        PluginSessionTap::new(tap_rx)
    }

    
    pub fn pump_plugin_test_tap(&self) {
        pump_test_tap(self);
    }

    
    pub fn set_reduce_motion_for_test(&mut self, reduced: bool) {
        self.reduce_motion = reduced;
    }

    
    pub fn advance_plugin_inspector_clock(&self, delta: Duration) {
        with_plugins_ui_mut(self, |st| {
            st.virtual_clock_offset = st.virtual_clock_offset.saturating_add(delta);
        });
    }

    
    pub fn plugin_debug_bounds(&self, selector: &str) -> Option<Rect> {
        read_plugins_ui(self, None, |st| st.debug_bounds.get(selector).copied())
    }

    
    pub fn seed_plugin_test_state(
        &mut self,
        local: LocalPluginsSnapshot,
        remote: Option<RemoteCatalogSnapshot>,
    ) {
        if let Some(live) = &mut self.live {
            live.local_plugins = Some(local);
            live.remote_catalog = remote;
        }
    }

    
    pub fn set_plugin_test_capabilities(
        &mut self,
        capabilities: Vec<CapabilityPlugin>,
        mcp_enabled: bool,
        skills_enabled: bool,
    ) {
        self.capabilities = capabilities;
        if let Some(live) = &mut self.live {
            live.mcp_enabled = mcp_enabled;
            live.skills_enabled = skills_enabled;
        }
        self.rebuild_nav();
    }

    
    pub fn set_plugin_test_ui(
        &mut self,
        plugin_id: impl Into<String>,
        describe: Option<PluginUiDescribe>,
        status_view: Option<StatusView>,
        error: Option<String>,
    ) {
        let id = plugin_id.into();
        if let Some(live) = &mut self.live {
            match describe {
                Some(d) => {
                    live.plugin_ui_cache.insert(id.clone(), d);
                }
                None => {
                    live.plugin_ui_cache.remove(&id);
                }
            }
            match status_view {
                Some(sv) => {
                    live.plugin_status_views.insert(id.clone(), sv);
                }
                None => {
                    live.plugin_status_views.remove(&id);
                }
            }
            match error {
                Some(e) => {
                    live.plugin_ui_errors.insert(id, e);
                }
                None => {
                    live.plugin_ui_errors.remove(&id);
                }
            }
        }
    }

    
    pub fn set_plugin_action_result(
        &mut self,
        plugin_id: impl Into<String>,
        action_id: impl Into<String>,
        result: Value,
    ) {
        let plugin_id = plugin_id.into();
        let action_id = action_id.into();
        if let Some(live) = &mut self.live {
            live.plugin_action_running.remove(&plugin_id);
            live.plugin_action_results
                .insert((plugin_id.clone(), action_id.clone()), result.clone());
            live.plugin_action_latest
                .insert(plugin_id, (action_id, result));
        }
    }

    
    pub fn set_plugin_inspector_text_field(
        &self,
        key: impl Into<String>,
        value: impl Into<String>,
    ) {
        let key = key.into();
        let value = value.into();
        with_plugins_ui_mut(self, |st| {
            if let Some(v) = st.inspector.as_mut() {
                v.text_fields.insert(key, value);
            }
        });
    }

    
    pub fn set_plugin_inspector_bool_field(&self, key: impl Into<String>, value: bool) {
        let key = key.into();
        with_plugins_ui_mut(self, |st| {
            if let Some(v) = st.inspector.as_mut() {
                v.bool_fields.insert(key, value);
            }
        });
    }

    
    pub fn set_plugin_inspector_hosts_text(&self, value: impl Into<String>) {
        let value = value.into();
        with_plugins_ui_mut(self, |st| {
            if let Some(v) = st.inspector.as_mut() {
                v.hosts_input = value;
            }
        });
    }

    
    pub fn plugin_inspector_text_field(&self, key: &str) -> Option<String> {
        read_plugins_ui(self, None, |st| {
            st.inspector.as_ref()?.text_fields.get(key).cloned()
        })
    }

    
    pub fn plugin_inspector_bool_field(&self, key: &str) -> Option<bool> {
        read_plugins_ui(self, None, |st| {
            st.inspector.as_ref()?.bool_fields.get(key).copied()
        })
    }

    
    pub fn plugin_inspector_has_unsaved_changes(&self) -> bool {
        read_plugins_ui(self, false, |st| {
            st.inspector
                .as_ref()
                .is_some_and(|v| v.has_unsaved_schema_changes())
        })
    }

    
    pub fn inspected_plugin_id(&self) -> Option<String> {
        self.inspected_plugin_id.clone()
    }

    
    pub fn plugin_inspector_instance_id(&self) -> Option<u64> {
        read_plugins_ui(self, None, |st| st.inspector_instance_id)
    }

    
    pub fn live_status_message(&self) -> Option<String> {
        self.live.as_ref().and_then(|l| l.message.clone())
    }

    
    pub fn approval_modal_request_id(&self) -> Option<u64> {
        match self.live.as_ref()?.approval.as_ref()? {
            ApprovalModalState::Loading(ctx) | ApprovalModalState::Failed { context: ctx, .. } => {
                Some(ctx.request_id)
            }
            ApprovalModalState::Ready(_) => None,
        }
    }

    
    pub fn deliver_install_preview_ready(&mut self, request_id: u64, dialog: ApprovalDialogModel) {
        self.apply_session_update(Update::InstallPreviewReady { request_id, dialog });
    }

    
    pub fn deliver_safe_plugin_updates_running(&mut self, running: bool) {
        self.apply_session_update(Update::SafePluginUpdatesRunning(running));
    }

    
    pub fn deliver_plugin_updating(&mut self, plugin_id: impl Into<String>, updating: bool) {
        self.apply_session_update(Update::PluginUpdating {
            plugin_id: plugin_id.into(),
            updating,
        });
    }

    
    pub fn deliver_approval_dialog(&mut self, dialog: ApprovalDialogModel) {
        self.apply_session_update(Update::Approval(dialog));
    }

    
    pub fn deliver_install_preview_failed(&mut self, request_id: u64, error: impl Into<String>) {
        self.apply_session_update(Update::InstallPreviewFailed {
            request_id,
            error: error.into(),
        });
    }

    
    pub fn plugin_inspector_snapshot(&self) -> Option<PluginInspectorDebugSnapshot> {
        read_plugins_ui(self, None, |st| {
            let view = st.inspector.as_ref()?;
            Some(PluginInspectorDebugSnapshot {
                loaded_plugin_id: view.loaded_plugin_id.clone(),
                busy: view.busy,
                detail_loaded: view.detail_loaded,
                error: view.error.clone(),
                notice: view.notice.clone(),
                raw_json_text: view.settings_input.clone(),
                show_raw_json: view.show_raw_json,
            })
        })
    }

    
    pub fn set_plugin_inspector_raw_json_value(&self, value: impl Into<String>) {
        let text_val = value.into();
        with_plugins_ui_mut(self, |st| {
            if let Some(v) = st.inspector.as_mut() {
                v.settings_input = text_val;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::inspector::{
        INSPECTOR_SECTION_ORDER, InspectorSection, native_settings_page,
    };
    use crate::shell::PageId;

    #[core::prelude::v1::test]
    fn inspector_section_order_holds() {
        let pos = |section| {
            INSPECTOR_SECTION_ORDER
                .iter()
                .position(|&s| s == section)
                .expect("section present")
        };
        assert_eq!(pos(InspectorSection::Status), 0);
        assert_eq!(pos(InspectorSection::Guide), 1);
        assert_eq!(
            pos(InspectorSection::RawJson),
            INSPECTOR_SECTION_ORDER.len() - 1
        );
        assert!(pos(InspectorSection::DeclNodes) < pos(InspectorSection::RawJson));
    }

    #[core::prelude::v1::test]
    fn native_settings_page_maps_all_slots_with_dedicated_pages() {
        let page = |slot: &str| native_settings_page(&[slot.to_string()]).map(|n| n.page);
        let gw_tab =
            |slot: &str| native_settings_page(&[slot.to_string()]).and_then(|n| n.gateway_tab);
        assert_eq!(page("router"), Some(PageId::Routing));
        assert_eq!(gw_tab("router"), None);
        assert_eq!(page("protocol"), Some(PageId::Gateway));
        assert_eq!(
            gw_tab("protocol"),
            Some(crate::ui::settings::GatewayTab::QuickStart)
        );
        assert_eq!(page("provider"), Some(PageId::Providers));
        assert_eq!(page("agent"), Some(PageId::Agents));
        assert_eq!(page("mcp"), Some(PageId::Mcp));
        assert_eq!(page("skills"), Some(PageId::Skills));
        assert_eq!(page("middleware"), Some(PageId::Gateway));
        assert_eq!(
            gw_tab("middleware"),
            Some(crate::ui::settings::GatewayTab::Pipeline)
        );
        assert_eq!(page("observer"), Some(PageId::Usage));
        assert_eq!(page("tools"), None);
        assert_eq!(page("custom"), None);
    }
}
