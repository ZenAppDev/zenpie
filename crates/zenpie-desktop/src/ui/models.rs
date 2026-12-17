//! Flattened CPUI workspaces for:
//! - `模型供应商` (`PageId::Providers`): 2-Pane Master-Detail (`260px` Left Rail + Right 3-Tab
//!   Workspace `密钥与接入 | 可用模型 (enabled/total) | 连接设置与诊断`, plus OAuth Login &
//!   Custom Endpoint dialogs);
//! - `路由与转发` (`PageId::Routing`): Optional route-group & alias workspace with compact
//!   unified header and Master-Detail 2-pane editor (260px rail + detail/composer canvas +
//!   route-scoped aliases).

mod capabilities;
mod catalog;
mod custom_std;
mod header;
mod keys_tab;
pub(in crate::ui) mod login_sheet;
mod models_tab;
mod plugin_fields;
mod plugin_tab;
mod pool_card;
mod rail;
mod remote_peer_detail;
mod route_aliases;
mod route_candidates;
pub(super) mod route_catalog;
mod route_composer;
mod route_detail;
mod route_direct;
mod route_editor;
mod route_rail;
#[cfg(test)]
mod route_rail_tests;
mod route_reasoning;
#[cfg(test)]
mod route_reasoning_tests;
mod route_schema;
#[cfg(test)]
mod route_tests;
mod routing;
#[cfg(test)]
mod visual_tests;

pub(in crate::ui) use self::routing::resolve_router_engine_availability;

use std::collections::{BTreeMap, BTreeSet};

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::PeerInfo;

use self::catalog::{
    ProviderBrandGroup, ProviderGroupContext, auth_supports_api_key, build_provider_groups,
    custom_instances_plugin_id, effective_provider_capabilities, is_model_provider_plugin,
    live_installed_plugins, login_methods, resolve_active_workspace_key,
};
use self::custom_std::{CustomStdOutcome, ProviderStdOverlayState};
use self::header::{
    HeaderAction, InactiveDetailAction, ProviderHeaderParams, ProviderPluginToggle,
    render_inactive_provider_detail, render_provider_header,
};
use self::keys_tab::{KeysTabAction, ProviderKeysTabState, build_keys_tab_snapshot};
use self::login_sheet::{LoginTargetSpec, ProviderLoginOverlayState};
use self::models_tab::{ModelsTabAction, ProviderModelsTabState, build_models_tab_snapshot};
use self::plugin_tab::{PluginTabAction, ProviderPluginTabState, build_plugin_tab_snapshot};
use self::rail::{ProviderRailParams, RailAction, render_provider_left_rail};
use self::remote_peer_detail::{
    RemotePeerDetailAction, RemotePeerDetailState, render_remote_peer_detail,
};
use self::route_editor::RouteEditorState;
use super::ShellView;
use super::components::{c, empty_state_card, hairline_h, scroll_column};
use super::key_sheet::KeySheetHost;
use super::protocol::ProtocolWorkspaceState;
use crate::pages::Status;
use crate::plugins::InstalledPluginRow;
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection};

/// Flat 3-tab detail workspace tabs inside `PageId::Providers` (`模型供应商`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ProviderDetailTab {
    #[default]
    Keys,
    Models,
    PluginConfig,
}

/// Persistent window-scoped UI state for `模型供应商`, `路由与转发`, and shared key/MCP sheets.
/// Reset cleanly on `ShellView::drop_window_subviews()` (`prepare_hide_to_tray`).
#[derive(Debug, Default)]
pub(super) struct ModelsWindowState {
    pub(super) selected_group: Option<String>,
    pub(super) provider_search_query: String,
    remote_peer_detail: RemotePeerDetailState,
    pub(super) location_filter: usize,
    pub(super) inactive_folded_open: bool,
    pub(super) provider_tab: ProviderDetailTab,
    pub(super) selected_plan_by_group: BTreeMap<String, String>,
    pub(super) pending_delete_std_instance: Option<String>,
    /// One-shot target (`plugin_id` or `group.key`) whose inline API key add form (or OAuth login)
    /// should open automatically as soon as the newly installed/enabled provider appears in `groups`.
    pub(super) pending_open_key_input: Option<String>,
    keys_tab: ProviderKeysTabState,
    models_tab: ProviderModelsTabState,
    plugin_tab: ProviderPluginTabState,
    login_overlay: ProviderLoginOverlayState,
    custom_std_overlay: ProviderStdOverlayState,
    route_editor: RouteEditorState,
    pub(in crate::ui) protocol_ui: ProtocolWorkspaceState,
    pub(in crate::ui) key_sheets: KeySheetHost,
}

impl ModelsWindowState {
    /// Focus a newly installed or newly enabled provider plugin on `PageId::Providers` -> `密钥与接入`
    /// and arm one-shot automatic opening of its API key input form (or OAuth login dialog).
    pub(in crate::ui) fn focus_provider_for_key_setup(&mut self, plugin_id: String) {
        self.provider_search_query.clear();
        self.location_filter = 0;
        self.selected_group = Some(plugin_id.clone());
        self.provider_tab = ProviderDetailTab::Keys;
        self.pending_open_key_input = Some(plugin_id);
    }

    /// Consume `pending_open_key_input` once the target provider group is mounted and open its
    /// inline API key add form (when API key auth is supported and no key is configured yet) or
    /// OAuth login dialog (for OAuth-only providers).
    fn maybe_consume_pending_key_input(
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

impl ShellView {
    /// Render the Models (`模型供应商`) or Routing (`路由与转发`) workspace.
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

        let mut rail_action: Option<RailAction> = None;
        let mut open_market_empty = false;
        let mut open_custom_empty: Option<String> = None;
        let mut remote_peer_action: Option<RemotePeerDetailAction> = None;
        let mut inactive_action: Option<InactiveDetailAction> = None;

        // Pre-build snapshot for selected brand group so right workspace borrows `self.models_ui` cleanly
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
        let tab_snapshots = selected_group.as_ref().map(|group| {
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
        });

        if let (Some(group), Some((Some(snap), _, _))) = (&selected_group, &tab_snapshots) {
            self.models_ui.maybe_consume_pending_key_input(group, snap);
        }

        self.models_ui
            .remote_peer_detail
            .sync_and_poll(ui, selected_peer.as_ref().map(|p| p.id.as_str()));

        // Right detail workspace
        let detailed_models = live.detailed_models.clone();
        ui.row().fill().bg(c(p.canvas)).overflow_hidden().children(|ui| {
            // Left 260px master rail
            rail_action = render_provider_left_rail(
                ui,
                &p,
                &mut self.models_ui.provider_search_query,
                &mut self.models_ui.location_filter,
                &mut self.models_ui.inactive_folded_open,
                ProviderRailParams {
                    live,
                    groups: &groups,
                    peers: &peer_refs,
                    inactive_plugins: &inactive_refs,
                    active_key: &active_key,
                    custom_plugin_id: custom_plugin_id.clone(),
                },
            );

            // Right detail workspace
            ui.column().fill().children(|ui| {
                if let Some(peer) = &selected_peer {
                    let is_probing = live.probing_servers.contains(&peer.id);
                    remote_peer_action = render_remote_peer_detail(
                        ui,
                        &p,
                        peer,
                        &detailed_models,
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

                    // Active tab content
                    ui.column().fill().children(|ui| {
                        if let Some((keys_snap, models_snap, plugin_snap)) = &tab_snapshots {
                            if let Some(snap) = keys_snap {
                                keys_action = self.models_ui.keys_tab.render(ui, &p, &tx, snap);
                            } else if let Some(snap) = models_snap {
                                models_action =
                                    self.models_ui.models_tab.render(ui, &p, &tx, snap);
                            } else if let Some(snap) = plugin_snap {
                                plugin_action =
                                    self.models_ui.plugin_tab.render(ui, &p, &tx, snap);
                            }
                        }
                    });
                } else {
                    scroll_column(ui).p(28.0).children(|ui| {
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
                                "请尝试更换关键词，或点击左侧栏底部「+ 自定义供应商」接入任意兼容模型服务。"
                            } else {
                                "可从插件市场安装常用模型供应商，或点击「+ 自定义供应商」直接接入任意兼容 OpenAI Chat / OpenAI Responses / Anthropic Messages / Google Gemini 协议的服务。"
                            },
                            |ui| {
                                ui.row().gap(8.0).children(|ui| {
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
                    });
                }
            });
        });

        // Dialog overlays (`login_sheet` & `custom_std`)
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

        // Dispatch collected UI actions
        if let Some(act) = rail_action {
            match act {
                RailAction::SelectKey(k) => {
                    self.models_ui.pending_open_key_input = None;
                    self.models_ui.selected_group = Some(k);
                }
                RailAction::ConfirmPlugin {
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
                RailAction::OpenCustomStd(Some(pid)) => {
                    self.models_ui.custom_std_overlay.open(pid, None);
                }
                RailAction::OpenCustomStd(None) | RailAction::OpenMarketplace => {
                    self.open_plugins(PluginSection::Marketplace, PluginCategory::Provider);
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
                            self::catalog::resolve_custom_instance_protocols(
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

#[cfg(test)]
mod tests {
    use serde_json::json;
    use zenpie_api::{ProviderCapabilityInfo, ProviderModelItem};

    use super::capabilities::{model_has_reasoning, model_has_vision};
    use super::catalog::{ProviderGroupContext, build_provider_groups};
    use super::custom_std::derive_std_instance_id;
    use super::route_catalog::{
        effective_router_config, parse_context_tokens_input, router_config_to_legacy_settings,
    };

    #[core::prelude::v1::test]
    fn brand_grouping_capability_filters_and_policy_parsers_work() {
        let caps = vec![
            ProviderCapabilityInfo {
                plugin_id: "provider-glm".into(),
                plugin_name: "智谱 / Z.ai GLM".into(),
                provider_id: "glm-cn".into(),
                name: "BigModel GLM Coding (中国大陆)".into(),
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-glm".into(),
                plugin_name: "智谱 / Z.ai GLM".into(),
                provider_id: "glm-intl".into(),
                name: "Z.ai GLM Coding (海外)".into(),
                ..ProviderCapabilityInfo::default()
            },
        ];
        let groups = build_provider_groups(&ProviderGroupContext {
            caps: &caps,
            keypools: &[],
            provider_models: &[],
            plugin_ui_cache: &Default::default(),
            provider_quotas: None,
            provider_std_settings: &json!({}),
            custom_provider_presets: None,
            search_query: "",
        });
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].variants.len(), 2);

        assert_eq!(
            derive_std_instance_id("", "", "https://api.deepseek.com/v1"),
            "deepseek"
        );
        assert_eq!(parse_context_tokens_input("128K"), Ok(Some(128_000)));
        assert_eq!(parse_context_tokens_input("200K"), Ok(Some(200_000)));
        assert_eq!(parse_context_tokens_input("256K"), Ok(Some(256_000)));
        assert_eq!(parse_context_tokens_input("512K"), Ok(Some(512_000)));
        assert_eq!(parse_context_tokens_input("1M"), Ok(Some(1_000_000)));
        assert_eq!(parse_context_tokens_input("不限制"), Ok(None));
        assert!(super::route_catalog::matches_context_preset(
            Some(524_288),
            Some(512_000)
        ));
        assert!(super::route_catalog::matches_context_preset(
            Some(512_000),
            Some(512_000)
        ));

        let m_reason = ProviderModelItem {
            id: "reasoning-model".into(),
            reasoning_efforts: vec!["high".into()],
            enabled: true,
            ..ProviderModelItem::default()
        };
        let m_vis = ProviderModelItem {
            id: "vision-model".into(),
            capabilities: Some(json!({ "vision": true })),
            enabled: true,
            ..ProviderModelItem::default()
        };
        assert!(model_has_reasoning(&m_reason));
        assert!(model_has_vision(&m_vis));

        let legacy = json!({
            "default_route": "coding",
            "aliases": { "fast": "coding" },
            "routes": [{
                "name": "coding",
                "strategy": "failover",
                "candidates": [{
                    "plugin": "provider-glm",
                    "provider": "glm-cn",
                    "model": "glm-4.5"
                }]
            }]
        });
        let eff = effective_router_config(&Default::default(), &legacy);
        assert_eq!(eff.default_route.as_deref(), Some("coding"));
        assert_eq!(eff.routes.len(), 1);
        let roundtrip = router_config_to_legacy_settings(&legacy, &eff);
        assert_eq!(roundtrip["default_route"], "coding");
    }

    #[core::prelude::v1::test]
    fn provider_install_focus_opens_inline_add_key_form_and_survives_sync_target() {
        use zenpie_api::{PoolKeyStatus, PoolStatus};

        use super::keys_tab::{InlineKeyForm, KeysTabSnapshot};
        use super::{ModelsWindowState, ProviderDetailTab};

        let caps = vec![ProviderCapabilityInfo {
            plugin_id: "provider-mimo".into(),
            plugin_name: "Xiaomi MiMo".into(),
            provider_id: "mimo".into(),
            name: "Xiaomi MiMo".into(),
            auth: vec!["api_key".into()],
            ..ProviderCapabilityInfo::default()
        }];
        let groups = build_provider_groups(&ProviderGroupContext {
            caps: &caps,
            keypools: &[],
            provider_models: &[],
            plugin_ui_cache: &Default::default(),
            provider_quotas: None,
            provider_std_settings: &json!({}),
            custom_provider_presets: None,
            search_query: "",
        });
        let group = &groups[0];

        let mut state = ModelsWindowState {
            provider_search_query: "stale-filter".into(),
            location_filter: 2,
            provider_tab: ProviderDetailTab::Models,
            ..Default::default()
        };

        state.focus_provider_for_key_setup("provider-mimo".into());
        assert_eq!(state.selected_group.as_deref(), Some("provider-mimo"));
        assert_eq!(state.provider_tab, ProviderDetailTab::Keys);
        assert!(state.provider_search_query.is_empty());
        assert_eq!(state.location_filter, 0);

        let empty_snap = KeysTabSnapshot {
            group_key: group.key.clone(),
            plugin_id: group.plugin_id.clone(),
            active_provider_id: "mimo".into(),
            variants: Vec::new(),
            active_name: "Xiaomi MiMo".into(),
            active_protocols: vec!["openai".into()],
            active_auth: vec!["api_key".into()],
            active_auth_labels: Default::default(),
            default_base_url: None,
            primary_pool: None,
            extra_specs: Vec::new(),
            extra_pools: Vec::new(),
            refreshing: false,
            model_status: None,
            model_count: 0,
            model_error: None,
            hide_accounts: false,
        };
        assert!(state.maybe_consume_pending_key_input(group, &empty_snap));
        assert!(state.pending_open_key_input.is_none());
        assert!(matches!(
            state.keys_tab.active_form,
            Some(InlineKeyForm::Add { ref pool, .. }) if pool == "mimo"
        ));

        // Subsequent `sync_target` inside `keys_tab.render` on the same frame MUST NOT clear the opened form.
        state.keys_tab.sync_target(&empty_snap);
        assert!(matches!(
            state.keys_tab.active_form,
            Some(InlineKeyForm::Add { ref pool, .. }) if pool == "mimo"
        ));

        // Already-keyed provider does NOT auto-open the add form.
        let mut keyed_state = ModelsWindowState::default();
        keyed_state.focus_provider_for_key_setup("provider-mimo".into());
        let mut keyed_snap = empty_snap;
        keyed_snap.primary_pool = Some(PoolStatus {
            plugin: "provider-mimo".into(),
            pool: "mimo".into(),
            strategy: "round_robin".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                label: "default".into(),
                masked: "sk-***".into(),
                health: "healthy".into(),
                cooldown_secs: None,
                weight: 1,
                priority: 0,
            }],
        });
        assert!(!keyed_state.maybe_consume_pending_key_input(group, &keyed_snap));
        assert!(keyed_state.keys_tab.active_form.is_none());
    }
}
