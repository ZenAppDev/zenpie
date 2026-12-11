//! Flattened CPUI workspaces for:
//! - `模型供应商` (`PageId::Providers`): 2-Pane Master-Detail (`260px` Left Rail + Right 3-Tab
//!   Workspace `密钥与接入 | 可用模型 (enabled/total) | 连接设置与诊断`, plus OAuth Login &
//!   Custom Endpoint dialogs);
//! - `路由与转发` (`PageId::Routing`): Top Segmented Tabs (`自动备用路线 | 上下文与思考深度 |
//!   接口格式兼容 (4×4) | 请求处理顺序`) with inline route composer, `200px`-aligned alias table,
//!   context/thinking policy, and inline `4×4` format compatibility matrix.

mod catalog;
mod custom_std;
mod keys_tab;
mod login_sheet;
mod models_tab;
mod plugin_fields;
mod plugin_tab;
mod policy_tab;
mod pool_card;
mod rail;
mod route_aliases;
mod route_catalog;
mod route_composer;
mod route_editor;
mod routing;
#[cfg(test)]
mod visual_tests;

use std::collections::{BTreeMap, BTreeSet};

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{PeerHealth, PeerInfo};

use self::catalog::{
    ProviderBrandGroup, ProviderGroupContext, build_provider_groups, custom_instances_plugin_id,
    effective_provider_capabilities, is_model_provider_plugin, live_installed_plugins,
    resolve_selected_group_key,
};
use self::custom_std::{CustomStdOutcome, ProviderStdOverlayState};
use self::keys_tab::{KeysTabAction, ProviderKeysTabState, build_keys_tab_snapshot};
use self::login_sheet::ProviderLoginOverlayState;
use self::models_tab::{ModelsTabAction, ProviderModelsTabState, build_models_tab_snapshot};
use self::plugin_tab::{PluginTabAction, ProviderPluginTabState, build_plugin_tab_snapshot};
use self::policy_tab::ModelPolicyPanelState;
use self::rail::{ProviderRailParams, RailAction, render_provider_left_rail};
use self::route_editor::RouteEditorState;
use super::ShellView;
use super::components::{
    c, dot, empty_state_card, hairline_h, label, mono_text, scroll_column, segmented_control,
    status_color, status_pill, subtle_pill, tonal_section, weight,
};
use super::key_sheet::KeySheetHost;
use crate::federation::zone_label;
use crate::pages::Status;
use crate::plugins::InstalledPluginRow;
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::type_scale;

/// Top segmented tabs inside `PageId::Routing` (`路由与转发`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::ui) enum RoutingSection {
    #[default]
    Routes,
    ModelPolicy,
    Protocol,
    Pipeline,
}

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
    pub(in crate::ui) routing_section: RoutingSection,
    pub(super) provider_search_query: String,
    pub(super) location_filter: usize,
    pub(super) inactive_folded_open: bool,
    pub(super) provider_tab: ProviderDetailTab,
    pub(super) selected_plan_by_group: BTreeMap<String, String>,
    pub(super) pending_delete_std_instance: Option<String>,
    keys_tab: ProviderKeysTabState,
    models_tab: ProviderModelsTabState,
    plugin_tab: ProviderPluginTabState,
    login_overlay: ProviderLoginOverlayState,
    custom_std_overlay: ProviderStdOverlayState,
    policy_panel: ModelPolicyPanelState,
    route_editor: RouteEditorState,
    pub(in crate::ui) key_sheets: KeySheetHost,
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
        let custom_plugin_id = custom_instances_plugin_id(&caps, &live.providers, installed);
        let search_query = self.models_ui.provider_search_query.clone();

        let groups = build_provider_groups(&ProviderGroupContext {
            caps: &caps,
            keypools: &live.keypools,
            provider_models: &live.provider_models.providers,
            plugin_ui_cache: &live.plugin_ui_cache,
            provider_quotas: live.provider_quotas.as_ref(),
            provider_std_settings: &live.provider_std_settings,
            search_query: &search_query,
        });

        let q_lower = search_query.trim().to_ascii_lowercase();
        let filtered_peers: Vec<PeerInfo> = live
            .peers
            .iter()
            .filter(|pr| {
                q_lower.is_empty()
                    || pr.name.to_ascii_lowercase().contains(&q_lower)
                    || pr.inference_url.to_ascii_lowercase().contains(&q_lower)
            })
            .cloned()
            .collect();

        let active_plugin_ids: BTreeSet<String> =
            caps.iter().map(|c| c.plugin_id.clone()).collect();
        let inactive_plugins: Vec<InstalledPluginRow> = installed
            .iter()
            .filter(|pl| {
                (!pl.active || !pl.enabled || !pl.pending_reasons.is_empty())
                    && !active_plugin_ids.contains(&pl.id)
                    && is_model_provider_plugin(&live.providers, installed, &pl.id)
            })
            .cloned()
            .collect();

        let saved_sel = self.models_ui.selected_group.clone();
        let loc_filter = self.models_ui.location_filter;
        let active_key = if let Some(sel) = saved_sel.as_deref()
            && sel.starts_with("peer::")
            && filtered_peers
                .iter()
                .any(|pr| format!("peer::{}", pr.id) == sel)
        {
            sel.to_string()
        } else if loc_filter == 2 && !filtered_peers.is_empty() {
            format!("peer::{}", filtered_peers[0].id)
        } else {
            resolve_selected_group_key(saved_sel.as_deref(), &groups)
                .map(str::to_string)
                .or_else(|| filtered_peers.first().map(|pr| format!("peer::{}", pr.id)))
                .unwrap_or_default()
        };

        let tx = live.tx.clone();
        let peer_refs: Vec<&PeerInfo> = filtered_peers.iter().collect();
        let inactive_refs: Vec<&InstalledPluginRow> = inactive_plugins.iter().collect();

        let mut rail_action: Option<RailAction> = None;
        let mut open_market_empty = false;
        let mut open_custom_empty: Option<String> = None;
        let mut probe_peer_id: Option<String> = None;

        // Pre-build snapshot for selected brand group so right workspace borrows `self.models_ui` cleanly
        let selected_peer = active_key
            .strip_prefix("peer::")
            .and_then(|pid| filtered_peers.iter().find(|pr| pr.id == pid))
            .cloned();
        let selected_group = if selected_peer.is_none() {
            groups.iter().find(|g| g.key == active_key).cloned()
        } else {
            None
        };

        let mut keys_action: Option<KeysTabAction> = None;
        let mut models_action: Option<ModelsTabAction> = None;
        let mut plugin_action: Option<PluginTabAction> = None;
        let mut header_edit_std: Option<(String, crate::hub::ProviderStdInstance)> = None;
        let mut header_confirm_del_std: Option<(String, String)> = None;

        let tab_snapshots = selected_group.as_ref().map(|group| {
            let active_pid = self.active_plan_id_for_group(group);
            match self.models_ui.provider_tab {
                ProviderDetailTab::Keys => (
                    Some(build_keys_tab_snapshot(self, live, group, &active_pid)),
                    None,
                    None,
                ),
                ProviderDetailTab::Models => (
                    None,
                    Some(build_models_tab_snapshot(live, group, &active_pid)),
                    None,
                ),
                ProviderDetailTab::PluginConfig => (
                    None,
                    None,
                    Some(build_plugin_tab_snapshot(self, live, group)),
                ),
            }
        });

        ui.row().fill().bg(c(p.canvas)).overflow_hidden().children(|ui| {
            // Left 260px master rail
            rail_action = render_provider_left_rail(
                ui,
                &p,
                &mut self.models_ui.provider_search_query,
                &mut self.models_ui.location_filter,
                &mut self.models_ui.inactive_folded_open,
                ProviderRailParams {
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
                    if render_remote_peer_detail(ui, &p, peer) {
                        probe_peer_id = Some(peer.id.clone());
                    }
                } else if let Some(group) = &selected_group {
                    let status_label = match group.status {
                        Status::Ok => format!(
                            "运行正常 · {}/{} 把密钥可用",
                            group.healthy_keys, group.total_keys
                        ),
                        Status::Warn => "限流恢复中".into(),
                        Status::Error => "密钥异常".into(),
                        Status::Idle => "尚未添加密钥".into(),
                    };

                    // Brand header + 3-tab segmented switcher
                    ui.column()
                        .w_fill()
                        .px(24.0)
                        .pt(18.0)
                        .pb(14.0)
                        .gap(12.0)
                        .children(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .flex_wrap()
                                .gap(12.0)
                                .children(|ui| {
                                    ui.row().items_center().flex_wrap().gap(10.0).children(|ui| {
                                        label(ui, type_scale::H1, p.text_primary, &group.title);
                                        status_pill(ui, &p, group.status, &status_label);
                                        if group.is_custom_endpoint {
                                            subtle_pill(ui, &p, "自定义接口");
                                        }
                                    });

                                    if let Some(inst) = &group.custom_instance {
                                        let confirming = self
                                            .models_ui
                                            .pending_delete_std_instance
                                            .as_deref()
                                            == Some(inst.id.as_str());
                                        ui.row().items_center().gap(6.0).children(|ui| {
                                            if ui.button("编辑接口").outline().small().clicked() {
                                                header_edit_std =
                                                    Some((group.plugin_id.clone(), inst.clone()));
                                            }
                                            if confirming {
                                                if ui
                                                    .button("确认删除")
                                                    .danger()
                                                    .small()
                                                    .clicked()
                                                {
                                                    header_confirm_del_std = Some((
                                                        group.plugin_id.clone(),
                                                        inst.id.clone(),
                                                    ));
                                                }
                                                if ui.button("取消").ghost().small().clicked() {
                                                    self.models_ui.pending_delete_std_instance =
                                                        None;
                                                }
                                            } else if ui
                                                .button("删除接口")
                                                .danger()
                                                .ghost()
                                                .small()
                                                .clicked()
                                            {
                                                self.models_ui.pending_delete_std_instance =
                                                    Some(inst.id.clone());
                                            }
                                        });
                                    }
                                });

                            let models_tab_label = if group.total_models > 0 {
                                format!(
                                    "可用模型 ({}/{})",
                                    group.enabled_models, group.total_models
                                )
                            } else {
                                "可用模型".to_string()
                            };
                            let tab_idx = match self.models_ui.provider_tab {
                                ProviderDetailTab::Keys => 0,
                                ProviderDetailTab::Models => 1,
                                ProviderDetailTab::PluginConfig => 2,
                            };
                            let tab_labels = [
                                "密钥与接入".to_string(),
                                models_tab_label,
                                "连接设置与诊断".to_string(),
                            ];
                            if let Some(next_idx) =
                                segmented_control(ui, &p, &tab_labels, tab_idx)
                            {
                                self.models_ui.provider_tab = match next_idx {
                                    1 => ProviderDetailTab::Models,
                                    2 => ProviderDetailTab::PluginConfig,
                                    _ => ProviderDetailTab::Keys,
                                };
                            }
                        });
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
                                "请尝试更换关键词，或点击左侧栏底部「+ 自定义接口」接入任意兼容模型服务。"
                            } else {
                                "可从插件市场安装常用模型供应商，或点击「+ 自定义接口」直接接入任意兼容 OpenAI / Claude / Gemini 的接口。"
                            },
                            |ui| {
                                ui.row().gap(8.0).children(|ui| {
                                    if let Some(pid) = &custom_plugin_id
                                        && ui.button("+ 自定义接口").outline().small().clicked()
                                    {
                                        open_custom_empty = Some(pid.clone());
                                    }
                                    if ui
                                        .button("去插件市场安装供应商")
                                        .primary()
                                        .small()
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
        if let Some(std_outcome) = self.models_ui.custom_std_overlay.render(ui, &p, &tx) {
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
                RailAction::SelectKey(k) => self.models_ui.selected_group = Some(k),
                RailAction::ConfirmPlugin {
                    id,
                    host,
                    expected_sha256,
                } => {
                    let _ = tx.send(Command::ConfirmPlugin {
                        id,
                        host,
                        expected_sha256,
                    });
                }
                RailAction::EnablePlugin { id, host } => {
                    let _ = tx.send(Command::SetPluginEnabled {
                        id,
                        host,
                        enabled: true,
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
        if let Some(peer_id) = probe_peer_id {
            let _ = tx.send(Command::ProbePeer { id: peer_id });
        }
        if let Some((pid, inst)) = header_edit_std {
            self.models_ui.custom_std_overlay.open(pid, Some(inst));
        }
        if let Some((pid, inst_id)) = header_confirm_del_std {
            self.models_ui.pending_delete_std_instance = None;
            self.models_ui
                .custom_std_overlay
                .start_delete(&tx, pid, inst_id);
        }
        if let Some(act) = keys_action {
            match act {
                KeysTabAction::SelectPlan {
                    group_key,
                    provider_id,
                } => {
                    self.models_ui
                        .selected_plan_by_group
                        .insert(group_key, provider_id);
                }
                KeysTabAction::OpenLogin(spec) => {
                    self.models_ui.login_overlay.open(spec);
                }
            }
        }
        if let Some(act) = models_action {
            match act {
                ModelsTabAction::SelectPlan {
                    group_key,
                    provider_id,
                } => {
                    self.models_ui
                        .selected_plan_by_group
                        .insert(group_key, provider_id);
                }
                ModelsTabAction::GotoKeysTab => {
                    self.models_ui.provider_tab = ProviderDetailTab::Keys;
                }
            }
        }
        if let Some(act) = plugin_action {
            match act {
                PluginTabAction::GotoKeysTab => {
                    self.models_ui.provider_tab = ProviderDetailTab::Keys;
                }
                PluginTabAction::OpenCustomStd {
                    plugin_id,
                    existing,
                } => {
                    self.models_ui.custom_std_overlay.open(plugin_id, existing);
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

fn render_remote_peer_detail(ui: &mut Ui<'_>, p: &crate::tokens::Palette, peer: &PeerInfo) -> bool {
    let st = match peer.health {
        PeerHealth::Online => Status::Ok,
        PeerHealth::Degraded => Status::Warn,
        PeerHealth::Unreachable | _ => Status::Error,
    };
    let health_label = match peer.health {
        PeerHealth::Online => "在线可用",
        PeerHealth::Degraded => "响应缓慢",
        PeerHealth::Unreachable | _ => "无法连接",
    };
    let status_fg = status_color(p, st);
    let mut probe_clicked = false;

    scroll_column(ui).p(24.0).gap(16.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(12.0)
            .children(|ui| {
                ui.row().items_center().gap(10.0).children(|ui| {
                    dot(ui, p, st);
                    label(ui, type_scale::H1, p.text_primary, &peer.name);
                    status_pill(ui, p, st, health_label);
                    label(ui, type_scale::SUB, status_fg, &peer.id);
                });
                if ui
                    .button("测试连接")
                    .icon(IconName::Refresh)
                    .outline()
                    .small()
                    .clicked()
                {
                    probe_clicked = true;
                }
            });

        tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
            ui.row().w_fill().justify_between().children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "远程服务器地址");
                mono_text(ui, p.text_primary, &peer.inference_url);
            });
            ui.row().w_fill().justify_between().children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "网络位置");
                label(ui, type_scale::BODY, p.text_primary, zone_label(peer.zone))
                    .font_weight(weight(500));
            });
            ui.row().w_fill().justify_between().children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "远程可用模型数");
                label(
                    ui,
                    type_scale::BODY,
                    p.text_primary,
                    format!("{} 个模型", peer.model_count),
                )
                .font_weight(weight(500));
            });
        });
    });

    probe_clicked
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use zenpie_api::{ProviderCapabilityInfo, ProviderModelItem};

    use super::catalog::{
        ProviderGroupContext, build_provider_groups, model_has_reasoning, model_has_vision,
        recommended_model_ids,
    };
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
            search_query: "",
        });
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].variants.len(), 2);

        assert_eq!(
            derive_std_instance_id("", "", "https://api.deepseek.com/v1"),
            "deepseek"
        );
        assert_eq!(parse_context_tokens_input("200K"), Ok(Some(200_000)));
        assert_eq!(parse_context_tokens_input("1M"), Ok(Some(1_000_000)));
        assert_eq!(parse_context_tokens_input("不限制"), Ok(None));

        let m_reason = ProviderModelItem {
            id: "deepseek-r1".into(),
            enabled: true,
            ..ProviderModelItem::default()
        };
        let m_vis = ProviderModelItem {
            id: "claude-sonnet-4".into(),
            enabled: true,
            ..ProviderModelItem::default()
        };
        assert!(model_has_reasoning(&m_reason));
        assert!(model_has_vision(&m_vis));
        let rec = recommended_model_ids(&[m_reason, m_vis]);
        assert!(!rec.is_empty());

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
}
