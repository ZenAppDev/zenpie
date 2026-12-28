pub(crate) mod custom_std;
mod header;
pub(crate) mod keys_tab;
pub(crate) mod login_sheet;
pub(crate) mod models_tab;
pub(crate) mod plugin_fields;
pub(crate) mod plugin_tab;
pub(crate) mod pool_card;
pub(crate) mod rail;
pub(crate) mod remote_peer_detail;
pub(crate) mod route_aliases;
pub(crate) mod route_candidates;
pub(crate) mod route_composer;
pub(crate) mod route_detail;
pub(crate) mod route_direct;
pub(crate) mod route_editor;
pub(crate) mod route_reasoning;
pub(crate) mod routing;
pub use crate::model::viewmodels::{
    models_capabilities as capabilities, models_catalog as catalog, route_catalog, route_schema,
};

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
    pub fn focus_provider_group(&mut self, target_key: String) {
        self.provider_search_query.clear();
        self.location_filter = 0;
        self.selected_group = Some(target_key);
        self.provider_modal_open = true;
        self.pending_open_key_input = None;
    }

    pub fn focus_provider_for_key_setup(&mut self, plugin_id: String) {
        self.focus_provider_group(plugin_id.clone());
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
        if !primary_empty || group.variants.len() != 1 {
            return false;
        }
        let oauth_methods = login_methods(&snap.active_auth);
        match (
            auth_supports_api_key(&snap.active_auth),
            oauth_methods.len(),
        ) {
            (true, 0) => {
                self.keys_tab
                    .open_add_form(snap.active_provider_id.clone(), Vec::new());
                true
            }
            (false, 1) => {
                self.login_overlay.open(LoginTargetSpec {
                    plugin_id: snap.plugin_id.clone(),
                    provider_id: snap.active_provider_id.clone(),
                    provider_name: snap.active_name.clone(),
                    methods: oauth_methods,
                    method_labels: snap.active_auth_labels.clone(),
                });
                true
            }
            _ => false,
        }
    }
}

pub use keys_tab::ProviderKeysTabState;
pub use models_tab::ProviderModelsTabState;
pub use plugin_tab::ProviderPluginTabState;
pub use remote_peer_detail::RemotePeerDetailState;
pub use routing::resolve_router_engine_availability;

use crate::ui::components::ContainerDynExt;

use self::header::{
    HeaderAction, InactiveDetailAction, ProviderHeaderParams, ProviderPluginToggle,
    render_inactive_provider_detail, render_provider_header,
};
use self::keys_tab::{KeysTabAction, build_keys_tab_snapshot};
use self::models_tab::{ModelsTabAction, build_models_tab_snapshot};
use self::plugin_tab::{PluginTabAction, build_plugin_tab_snapshot};
use self::remote_peer_detail::{RemotePeerDetailAction, render_remote_peer_detail};
use super::ShellView;
use super::components::{
    c, empty_state_card, hairline_h, modal_window_sized, padded_page, page_header_bar,
    scroll_column,
};
use crate::model::pages::Status;
use crate::model::plugins::InstalledPluginRow;
use crate::model::session::Command;
use crate::model::shell::{PageId, PluginCategory, PluginSection};
use crate::ui::models::catalog::{
    ProviderGroupContext, build_provider_groups, custom_instances_plugin_id,
    effective_provider_capabilities, is_model_provider_plugin, live_installed_plugins,
    resolve_active_workspace_key,
};
use crate::ui::models::custom_std::CustomStdOutcome;
use crate::ui::models::rail::{GridAction, ProviderGridParams, render_provider_card_grid};
use crate::ui::motion::modal_progress;
use cpui::Ui;
use cpui_icons::IconName;
use std::collections::BTreeSet;
use zenpie_api::PeerInfo;

impl ShellView {
    pub(super) fn live_models(&mut self, ui: &mut Ui<'_>) {
        let is_routing =
            self.page == PageId::Routing || self.live.as_ref().is_some_and(|l| l.models_tab == 1);
        if is_routing {
            self.live_routing_page(ui);
        } else {
            self.live_providers_page(ui);
        }
    }

    fn active_plan_id_for_group(&self, group: &ProviderBrandGroup) -> String {
        if let Some(saved) = self.models_ui.selected_plan_by_group.get(&group.key)
            && group.variants.iter().any(|v| v.cap.provider_id == *saved)
        {
            return saved.clone();
        }
        group
            .variants
            .first()
            .map(|v| v.cap.provider_id.clone())
            .unwrap_or_else(|| group.plugin_id.clone())
    }

    fn live_providers_page(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };

        let installed = live_installed_plugins(live);
        let caps = effective_provider_capabilities(live);
        let custom_plugin_id = custom_instances_plugin_id(
            &caps,
            &live.providers,
            installed,
            &live.plugin_ui_cache,
            live.custom_provider_presets_plugin.as_deref(),
        );
        let active_plugin_ids: BTreeSet<&str> = caps.iter().map(|c| c.plugin_id.as_str()).collect();
        if custom_plugin_id.is_none() {
            for pl in installed.iter().filter(|pl| {
                (pl.active || pl.enabled)
                    && pl.slots.iter().any(|s| s == "provider")
                    && !active_plugin_ids.contains(pl.id.as_str())
            }) {
                live.ensure_plugin_ui_probe_once(&pl.id);
            }
        }
        let search_query = self.models_ui.provider_search_query.clone();

        let groups = build_provider_groups(&ProviderGroupContext {
            caps: &caps,
            keypools: &live.keypools,
            provider_models: &live.provider_models.providers,
            plugin_ui_cache: &live.plugin_ui_cache,
            provider_quotas: live.provider_quotas.as_ref(),
            provider_std_settings: &live.provider_std_settings,
            custom_provider_presets: live.custom_provider_presets.as_ref(),
            search_query: &search_query,
        });

        let q_lower = search_query.trim().to_ascii_lowercase();
        let filtered_peers: Vec<PeerInfo> = live
            .peers
            .iter()
            .filter(|pr| {
                q_lower.is_empty()
                    || pr.id.to_ascii_lowercase().contains(&q_lower)
                    || pr.name.to_ascii_lowercase().contains(&q_lower)
                    || pr.inference_url.to_ascii_lowercase().contains(&q_lower)
                    || pr
                        .models
                        .iter()
                        .any(|m| m.id.to_ascii_lowercase().contains(&q_lower))
            })
            .cloned()
            .collect();

        let inactive_plugins: Vec<InstalledPluginRow> = installed
            .iter()
            .filter(|pl| {
                (!pl.active || !pl.enabled || !pl.pending_reasons.is_empty())
                    && !active_plugin_ids.contains(pl.id.as_str())
                    && is_model_provider_plugin(&live.providers, installed, &pl.id)
            })
            .cloned()
            .collect();

        let saved_sel = self.models_ui.selected_group.clone();
        let active_key = resolve_active_workspace_key(
            saved_sel.as_deref(),
            self.models_ui.location_filter,
            &groups,
            &filtered_peers,
            &inactive_plugins,
        );

        let tx = live.tx.clone();
        let peer_refs: Vec<&PeerInfo> = filtered_peers.iter().collect();
        let inactive_refs: Vec<&InstalledPluginRow> = inactive_plugins.iter().collect();

        let mut grid_action: Option<GridAction> = None;
        let mut open_market_empty = false;
        let mut open_custom_empty: Option<String> = None;
        let mut remote_peer_action: Option<RemotePeerDetailAction> = None;
        let mut inactive_action: Option<InactiveDetailAction> = None;
        let mut close_modal = false;

        let modal_open = self.models_ui.provider_modal_open;
        let selected_peer = active_key
            .strip_prefix("peer::")
            .and_then(|pid| filtered_peers.iter().find(|pr| pr.id == pid))
            .cloned();
        let selected_inactive = if selected_peer.is_none() {
            active_key
                .strip_prefix("inactive::")
                .and_then(|pid| inactive_plugins.iter().find(|pl| pl.id == pid))
                .cloned()
        } else {
            None
        };
        let selected_group = if selected_peer.is_none() && selected_inactive.is_none() {
            groups.iter().find(|g| g.key == active_key).cloned()
        } else {
            None
        };

        let mut keys_action: Option<KeysTabAction> = None;
        let mut models_action: Option<ModelsTabAction> = None;
        let mut plugin_action: Option<PluginTabAction> = None;
        let mut header_action: Option<HeaderAction> = None;

        let selected_active_pid = selected_group
            .as_ref()
            .map(|group| self.active_plan_id_for_group(group));
        let tab_snapshots = if modal_open {
            selected_group.as_ref().map(|group| {
                let active_pid = selected_active_pid
                    .as_deref()
                    .unwrap_or(group.plugin_id.as_str());
                match self.models_ui.provider_tab {
                    ProviderDetailTab::Keys => (
                        Some(build_keys_tab_snapshot(self, live, group, active_pid)),
                        None,
                        None,
                    ),
                    ProviderDetailTab::Models => (
                        None,
                        Some(build_models_tab_snapshot(live, group, active_pid)),
                        None,
                    ),
                    ProviderDetailTab::PluginConfig => (
                        None,
                        None,
                        Some(build_plugin_tab_snapshot(self, live, group, active_pid)),
                    ),
                }
            })
        } else {
            None
        };

        if let (Some(group), Some((Some(snap), _, _))) = (&selected_group, &tab_snapshots) {
            self.models_ui.maybe_consume_pending_key_input(group, snap);
        }

        if modal_open {
            self.models_ui
                .remote_peer_detail
                .sync_and_poll(ui, selected_peer.as_ref().map(|p| p.id.as_str()));
        }

        let reduce_motion = self.reduce_motion();
        let has_sub_overlay = self.models_ui.login_overlay.is_open
            || self.models_ui.custom_std_overlay.is_open()
            || self.models_ui.key_sheets.has_open_sheet()
            || self.models_ui.keys_tab.is_key_dialog_open();
        let allow_provider_escape = !has_sub_overlay;
        let show_empty = (self.models_ui.location_filter != 2
            && groups.is_empty()
            && inactive_plugins.is_empty())
            || (self.models_ui.location_filter == 2 && filtered_peers.is_empty())
            || (self.models_ui.location_filter == 0
                && groups.is_empty()
                && filtered_peers.is_empty()
                && inactive_plugins.is_empty());

        ui.column()
            .fill()
            .bg(c(p.canvas))
            .overflow_hidden()
            .show(|ui| {
                padded_page(ui).gap(14.0).show(|ui| {
                    page_header_bar(
                        ui,
                        &p,
                        "模型供应商",
                        Some("点击任意供应商卡片，在对话框中管理密钥、可用模型与连接设置"),
                        |ui| {
                            if let Some(pid) = &custom_plugin_id
                                && ui.button("+ 自定义供应商").outline().clicked()
                            {
                                open_custom_empty = Some(pid.clone());
                            }
                            if ui.button("插件市场").primary().clicked() {
                                open_market_empty = true;
                            }
                        },
                    );

                    scroll_column(ui).gap(14.0).pb(24.0).show(|ui| {
                        grid_action = render_provider_card_grid(
                            ui,
                            &p,
                            &mut self.models_ui.provider_search_query,
                            &mut self.models_ui.location_filter,
                            &mut self.models_ui.inactive_folded_open,
                            ProviderGridParams {
                                live,
                                groups: &groups,
                                peers: &peer_refs,
                                inactive_plugins: &inactive_refs,
                            },
                        );

                        if show_empty {
                            let searching = !search_query.trim().is_empty();
                            empty_state_card(
                                ui,
                                &p,
                                IconName::Cpu,
                                if searching {
                                    "没有找到匹配的供应商或模型"
                                } else {
                                    "尚未启用模型供应商"
                                },
                                if searching {
                                    "请尝试更换关键词，或点击右上角「+ 自定义供应商」接入任意兼容模型服务。"
                                } else {
                                    "可从插件市场安装常用模型供应商，或点击「+ 自定义供应商」直接接入任意兼容 OpenAI Chat / OpenAI Responses / Anthropic Messages / Google Gemini 协议的服务。"
                                },
                                |ui| {
                                    ui.row().gap(8.0).show(|ui| {
                                        if let Some(pid) = &custom_plugin_id
                                            && ui.button("+ 自定义供应商").outline().clicked()
                                        {
                                            open_custom_empty = Some(pid.clone());
                                        }
                                        if ui
                                            .button("去插件市场安装供应商")
                                            .primary()
                                            .clicked()
                                        {
                                            open_market_empty = true;
                                        }
                                    });
                                },
                            );
                        }
                    });
                });

                let detail_open = modal_open
                    && (selected_peer.is_some()
                        || selected_inactive.is_some()
                        || selected_group.is_some());
                let detail_progress =
                    modal_progress(ui, "provider-detail-modal", detail_open, reduce_motion);
                if detail_open {
                    let modal = modal_window_sized(
                        ui,
                        &p,
                        840.0,
                        700.0,
                        detail_progress,
                        allow_provider_escape,
                        |ui| {
                            if let Some(peer) = &selected_peer {
                                let is_probing = live.probing_servers.contains(&peer.id);
                                remote_peer_action = render_remote_peer_detail(
                                    ui,
                                    &p,
                                    peer,
                                    &live.detailed_models,
                                    is_probing,
                                    &mut self.models_ui.remote_peer_detail,
                                );
                            } else if let Some(inactive) = &selected_inactive {
                                inactive_action = render_inactive_provider_detail(
                                    ui,
                                    &p,
                                    inactive,
                                    live.plugin_icon_svg(&inactive.id),
                                );
                            } else if let Some(group) = &selected_group {
                                let active_pid = selected_active_pid
                                    .as_deref()
                                    .unwrap_or(group.plugin_id.as_str());
                                let plugin_toggle = (!group.is_custom_endpoint)
                                    .then(|| {
                                        installed
                                            .iter()
                                            .find(|pl| pl.id == group.plugin_id)
                                            .map(|pl| ProviderPluginToggle {
                                                plugin_id: pl.id.clone(),
                                                host: pl.host,
                                                enabled: pl.enabled,
                                                disabled: !pl.pending_reasons.is_empty(),
                                            })
                                    })
                                    .flatten();
                                ui.column().fill().show(|ui| {
                                    header_action = render_provider_header(
                                        ui,
                                        &p,
                                        ProviderHeaderParams {
                                            group,
                                            icon_svg: live.plugin_icon_svg(&group.plugin_id),
                                            active_provider_id: active_pid,
                                            active_tab: self.models_ui.provider_tab,
                                            pending_delete_std: self
                                                .models_ui
                                                .pending_delete_std_instance
                                                .as_deref(),
                                            plugin_toggle,
                                        },
                                    );
                                    hairline_h(ui, &p);

                                    ui.column().fill().show(|ui| {
                                        if let Some((keys_snap, models_snap, plugin_snap)) =
                                            &tab_snapshots
                                        {
                                            if let Some(snap) = keys_snap {
                                                keys_action = self
                                                    .models_ui
                                                    .keys_tab
                                                    .render(ui, &p, &tx, snap);
                                            } else if let Some(snap) = models_snap {
                                                models_action = self
                                                    .models_ui
                                                    .models_tab
                                                    .render(ui, &p, &tx, snap);
                                            } else if let Some(snap) = plugin_snap {
                                                plugin_action = self
                                                    .models_ui
                                                    .plugin_tab
                                                    .render(ui, &p, &tx, snap);
                                            }
                                        }
                                    });
                                });
                            }
                        },
                    );
                    if modal.should_close() && !has_sub_overlay {
                        close_modal = true;
                    }
                }
            });

        if let Some(login_done) = self.models_ui.login_overlay.render(ui, &p, &tx) {
            self.push_toast(login_done, false);
        }
        let custom_presets = if self.models_ui.custom_std_overlay.is_open() {
            let pid = self
                .models_ui
                .custom_std_overlay
                .target_plugin_id()
                .to_string();
            let eff = (!pid.is_empty())
                .then_some(pid)
                .or_else(|| custom_plugin_id.clone());
            if let (Some(live), Some(p_id)) = (self.live.as_ref(), eff.as_deref()) {
                live.ensure_custom_provider_presets_loaded(p_id);
            }
            self.live
                .as_ref()
                .and_then(|l| l.custom_provider_presets.clone())
        } else {
            None
        };
        if let Some(std_outcome) =
            self.models_ui
                .custom_std_overlay
                .render(ui, &p, &tx, custom_presets.as_ref())
        {
            match std_outcome {
                CustomStdOutcome::SelectGroup(group_key) => {
                    self.models_ui.selected_group = Some(group_key);
                }
                CustomStdOutcome::DeleteFailed(err) => {
                    if let Some(live) = &mut self.live {
                        live.status = Status::Error;
                        live.message = Some(err.clone());
                    }
                    self.push_toast(err, true);
                }
            }
        }

        if close_modal {
            self.models_ui.provider_modal_open = false;
        }
        if let Some(act) = grid_action {
            match act {
                GridAction::SelectKey(k) => {
                    self.models_ui.pending_open_key_input = None;
                    self.models_ui.selected_group = Some(k);
                    self.models_ui.provider_modal_open = true;
                }
                GridAction::ConfirmPlugin {
                    id,
                    host,
                    expected_sha256,
                } => {
                    self.models_ui.focus_provider_for_key_setup(id.clone());
                    let _ = tx.send(Command::ConfirmPlugin {
                        id,
                        host,
                        expected_sha256,
                    });
                }
            }
        }
        if let Some(pid) = open_custom_empty {
            self.models_ui.custom_std_overlay.open(pid, None);
        }
        if open_market_empty {
            self.open_plugins(PluginSection::Marketplace, PluginCategory::Provider);
        }
        if let Some(act) = remote_peer_action {
            match act {
                RemotePeerDetailAction::Probe(peer_id) => {
                    if let Some(live) = &mut self.live {
                        live.probing_servers.insert(peer_id.clone());
                    }
                    let _ = tx.send(Command::ProbePeer { id: peer_id });
                }
                RemotePeerDetailAction::CopyModelId(model_id) => {
                    ui.copy_text(&model_id);
                    self.models_ui
                        .remote_peer_detail
                        .mark_copied(ui, model_id.clone());
                    let msg = format!("已复制模型 ID：{model_id}");
                    if let Some(live) = &mut self.live {
                        live.message = Some(msg.clone());
                    }
                    self.push_toast(msg, false);
                }
                RemotePeerDetailAction::Close => {
                    self.models_ui.provider_modal_open = false;
                }
            }
        }
        if let Some(act) = inactive_action {
            match act {
                InactiveDetailAction::EnablePlugin { id, host } => {
                    self.models_ui.selected_group = Some(id.clone());
                    let _ = tx.send(Command::SetPluginEnabled {
                        id,
                        host,
                        enabled: true,
                    });
                }
                InactiveDetailAction::ConfirmPlugin {
                    id,
                    host,
                    expected_sha256,
                } => {
                    self.models_ui.focus_provider_for_key_setup(id.clone());
                    let _ = tx.send(Command::ConfirmPlugin {
                        id,
                        host,
                        expected_sha256,
                    });
                }
                InactiveDetailAction::Close => {
                    self.models_ui.provider_modal_open = false;
                }
            }
        }
        if let Some(act) = header_action {
            match act {
                HeaderAction::SelectTab(tab) => {
                    self.models_ui.provider_tab = tab;
                    if tab == ProviderDetailTab::Models {
                        let _ = tx.send(Command::EnsureProviderModelsFresh);
                    }
                    if tab != ProviderDetailTab::Keys {
                        self.models_ui.pending_open_key_input = None;
                    }
                }
                HeaderAction::SelectPlan {
                    group_key,
                    provider_id,
                } => {
                    self.models_ui
                        .selected_plan_by_group
                        .insert(group_key, provider_id);
                }
                HeaderAction::SetPluginEnabled { id, host, enabled } => {
                    if enabled {
                        self.models_ui.selected_group = Some(id.clone());
                    } else {
                        self.models_ui.selected_group = Some(format!("inactive::{id}"));
                        self.models_ui.inactive_folded_open = true;
                    }
                    let _ = tx.send(Command::SetPluginEnabled { id, host, enabled });
                }
                HeaderAction::EditCustom {
                    plugin_id,
                    instance,
                    protocols,
                } => {
                    self.models_ui.custom_std_overlay.open_with_protocols(
                        plugin_id,
                        Some(instance),
                        protocols,
                    );
                }
                HeaderAction::RequestDeleteCustom(inst_id) => {
                    self.models_ui.pending_delete_std_instance = Some(inst_id);
                }
                HeaderAction::ConfirmDeleteCustom {
                    plugin_id,
                    instance_id,
                } => {
                    self.models_ui.pending_delete_std_instance = None;
                    self.models_ui
                        .custom_std_overlay
                        .start_delete(&tx, plugin_id, instance_id);
                }
                HeaderAction::CancelDeleteCustom => {
                    self.models_ui.pending_delete_std_instance = None;
                }
                HeaderAction::Close => {
                    self.models_ui.provider_modal_open = false;
                }
            }
        }
        if let Some(act) = keys_action {
            match act {
                KeysTabAction::OpenLogin(spec) => {
                    self.models_ui.login_overlay.open(spec);
                }
            }
        }
        if let Some(act) = models_action {
            match act {
                ModelsTabAction::GotoKeysTab => {
                    self.models_ui.provider_tab = ProviderDetailTab::Keys;
                }
            }
        }
        if let Some(act) = plugin_action {
            match act {
                PluginTabAction::SetPreferredProtocol {
                    plugin_id,
                    provider_id,
                    protocol,
                } => {
                    let _ = tx.send(Command::SetProviderProtocol(
                        zenpie_api::UpdateProviderProtocolRequest {
                            plugin_id,
                            provider_id,
                            protocol,
                        },
                    ));
                }
                PluginTabAction::OpenCustomStd {
                    plugin_id,
                    existing,
                } => {
                    let existing_protos = match (&existing, self.live.as_ref()) {
                        (Some(inst), Some(live)) => {
                            crate::ui::models::catalog::resolve_custom_instance_protocols(
                                inst,
                                &live.provider_std_settings,
                                live.custom_provider_presets.as_ref(),
                                &[],
                            )
                        }
                        _ => Vec::new(),
                    };
                    self.models_ui.custom_std_overlay.open_with_protocols(
                        plugin_id,
                        existing,
                        existing_protos,
                    );
                }
                PluginTabAction::SetPendingDeleteStd(id) => {
                    self.models_ui.pending_delete_std_instance = id;
                }
                PluginTabAction::ConfirmDeleteStd {
                    plugin_id,
                    instance_id,
                } => {
                    self.models_ui.pending_delete_std_instance = None;
                    self.models_ui
                        .custom_std_overlay
                        .start_delete(&tx, plugin_id, instance_id);
                }
                PluginTabAction::OpenPlugins(section, category) => {
                    self.open_plugins(section, category);
                }
            }
        }
    }
}
