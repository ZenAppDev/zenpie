//! Flattened Desktop UI workspaces for:
//! - `模型供应商` (`PageId::Providers`): 2-Pane In-Page Master-Detail (`260px` Left Rail + Right
//!   3-Tab Spring Workspace `密钥与接入 | 可用模型 (enabled/total) | 连接设置与诊断`, eliminating
//!   modal-on-modal nesting while hosting `Presence`-animated OAuth & Custom Endpoint overlays);
//! - `路由与转发` (`PageId::Routing`): Top Spring Segmented Tabs (`自动备用路线 | 上下文与思考深度 |
//!   接口格式兼容 (4×4) | 请求处理顺序`) with inline route composer, inline alias table, and inline
//!   `4×4` compatibility matrix.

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

use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::{PeerHealth, PeerInfo};

use self::catalog::{
    ProviderBrandGroup, ProviderGroupContext, build_provider_groups, custom_instances_plugin_id,
    effective_provider_capabilities, is_model_provider_plugin, live_installed_plugins,
    resolve_selected_group_key,
};
use self::custom_std::{ProviderStdOverlayView, delete_custom_std_instance};
use self::keys_tab::{ProviderKeysTabView, build_keys_tab_snapshot};
use self::login_sheet::{LoginTargetSpec, ProviderLoginOverlayView};
use self::models_tab::{ProviderModelsTabView, build_models_tab_snapshot};
use self::plugin_tab::{ProviderPluginTabView, build_plugin_tab_snapshot};
use self::policy_tab::ModelPolicyPanelView;
use self::rail::{ProviderRailParams, ProviderSearchBarView};
use self::route_editor::RouteEditorView;
use super::components::{
    c, dot, empty_state_card, mono, scroll_column, status_pill, subtle_pill, text, tonal_section,
    weight,
};
use super::motion::themed_segmented_tab_bar;
use super::protocol::ProtocolSnippetsView;
use super::state::LiveMatrix;
use super::{ShellView, status_color};
use crate::federation::zone_label;
use crate::hub::ProviderStdInstance;
use crate::pages::Status;
use crate::plugins::InstalledPluginRow;
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::type_scale;

/// Top segmented tabs inside `PageId::Routing` (`路由与转发`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum RoutingSection {
    #[default]
    Routes,
    ModelPolicy,
    Protocol,
    Pipeline,
}

impl RoutingSection {
    pub(super) const fn as_key(self) -> &'static str {
        match self {
            Self::Routes => "routes",
            Self::ModelPolicy => "policy",
            Self::Protocol => "protocol",
            Self::Pipeline => "pipeline",
        }
    }
}

/// Flat 3-tab detail workspace tabs inside `PageId::Providers` (`模型供应商`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ProviderDetailTab {
    #[default]
    Keys,
    Models,
    PluginConfig,
}

/// Pre-selects the `路由与转发` tab shown on the next render (deep links from Agents/Plugins/Gateway).
pub(super) fn select_routing_section(section: RoutingSection, cx: &mut App) {
    if !cx.has_global::<ModelsUiGlobal>() {
        cx.set_global(ModelsUiGlobal::default());
    }
    cx.global_mut::<ModelsUiGlobal>().selected_routing_section = section;
}

/// Pre-selects a provider brand group (by group key, `plugin_id`, or `provider_id`) on `模型供应商`.
pub(super) fn select_provider_group(key_or_id: impl Into<String>, cx: &mut App) {
    if !cx.has_global::<ModelsUiGlobal>() {
        cx.set_global(ModelsUiGlobal::default());
    }
    cx.global_mut::<ModelsUiGlobal>().selected_provider_group = Some(key_or_id.into());
}

#[derive(Default)]
pub(super) struct ModelsUiGlobal {
    pub(super) selected_provider_group: Option<String>,
    pub(super) selected_routing_section: RoutingSection,
}

impl Global for ModelsUiGlobal {}

/// Window-scoped UI state & strong subview `Entity` handles for `模型供应商` and `路由与转发`.
/// Reset cleanly on `ShellView::drop_window_subviews()` (`prepare_hide_to_tray`) per `#60`.
#[derive(Default)]
pub(super) struct ModelsWindowState {
    pub(in crate::ui) provider_search_query: String,
    pub(super) inactive_folded_open: bool,
    provider_tab: ProviderDetailTab,
    pub(super) selected_plan_by_group: BTreeMap<String, String>,
    pub(super) pending_delete_std_instance: Option<String>,
    pub(super) provider_search_view: Option<Entity<ProviderSearchBarView>>,
    keys_tab_view: Option<Entity<ProviderKeysTabView>>,
    models_tab_view: Option<Entity<ProviderModelsTabView>>,
    plugin_tab_view: Option<Entity<ProviderPluginTabView>>,
    login_overlay_view: Option<Entity<ProviderLoginOverlayView>>,
    custom_std_overlay_view: Option<Entity<ProviderStdOverlayView>>,
    policy_panel_view: Option<Entity<ModelPolicyPanelView>>,
    route_editor_view: Option<Entity<RouteEditorView>>,
    pub(in crate::ui) protocol_snippets_view: Option<Entity<ProtocolSnippetsView>>,
}

impl ShellView {
    pub(super) fn live_models(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        if self.page == PageId::Routing || live.models_tab == 1 {
            self.live_routing_page(live, cx)
        } else {
            self.live_providers_page(live, cx)
        }
    }

    fn open_provider_login_modal(&self, spec: LoginTargetSpec, cx: &mut Context<Self>) {
        if let Some(live) = &self.live {
            let overlay = self.ensure_login_overlay(live, cx);
            overlay.update(cx, |v, cx| v.open(spec, cx));
        }
    }

    fn open_custom_std_modal(
        &self,
        target_plugin_id: String,
        existing: Option<ProviderStdInstance>,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = &self.live {
            let overlay = self.ensure_custom_std_overlay(live, cx);
            overlay.update(cx, |v, cx| v.open(target_plugin_id, existing, cx));
        }
    }

    fn ensure_login_overlay(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> Entity<ProviderLoginOverlayView> {
        let palette = *self.palette();
        if let Some(existing) = self.models_ui.borrow().login_overlay_view.clone() {
            existing.update(cx, |v, cx| {
                if v.sync(live.tx.clone(), palette) {
                    cx.notify();
                }
            });
            return existing;
        }
        let tx = live.tx.clone();
        let created = cx.new(|_| ProviderLoginOverlayView::new(tx, palette));
        self.models_ui.borrow_mut().login_overlay_view = Some(created.clone());
        created
    }

    fn ensure_custom_std_overlay(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> Entity<ProviderStdOverlayView> {
        let palette = *self.palette();
        if let Some(existing) = self.models_ui.borrow().custom_std_overlay_view.clone() {
            existing.update(cx, |v, cx| {
                if v.sync(live.tx.clone(), palette) {
                    cx.notify();
                }
            });
            return existing;
        }
        let shell = cx.entity().downgrade();
        let tx = live.tx.clone();
        let created = cx.new(|_| ProviderStdOverlayView::new(shell, tx, palette));
        self.models_ui.borrow_mut().custom_std_overlay_view = Some(created.clone());
        created
    }

    fn active_plan_id_for_group(&self, group: &ProviderBrandGroup) -> String {
        if let Some(saved) = self
            .models_ui
            .borrow()
            .selected_plan_by_group
            .get(&group.key)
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

    fn ensure_keys_tab_view(
        &self,
        live: &LiveMatrix,
        group: &ProviderBrandGroup,
        active_pid: &str,
        cx: &mut Context<Self>,
    ) -> Entity<ProviderKeysTabView> {
        let palette = *self.palette();
        let snap = build_keys_tab_snapshot(self, live, group, active_pid);
        if let Some(existing) = self.models_ui.borrow().keys_tab_view.clone() {
            existing.update(cx, |v, cx| {
                if v.sync(live.tx.clone(), palette, snap) {
                    cx.notify();
                }
            });
            return existing;
        }
        let shell = cx.entity().downgrade();
        let tx = live.tx.clone();
        let created = cx.new(|_| ProviderKeysTabView::new(shell, tx, palette, snap));
        self.models_ui.borrow_mut().keys_tab_view = Some(created.clone());
        created
    }

    fn ensure_models_tab_view(
        &self,
        live: &LiveMatrix,
        group: &ProviderBrandGroup,
        active_pid: &str,
        cx: &mut Context<Self>,
    ) -> Entity<ProviderModelsTabView> {
        let palette = *self.palette();
        let snap = build_models_tab_snapshot(live, group, active_pid);
        if let Some(existing) = self.models_ui.borrow().models_tab_view.clone() {
            existing.update(cx, |v, cx| {
                if v.sync(live.tx.clone(), palette, snap) {
                    cx.notify();
                }
            });
            return existing;
        }
        let shell = cx.entity().downgrade();
        let tx = live.tx.clone();
        let created = cx.new(|_| ProviderModelsTabView::new(shell, tx, palette, snap));
        self.models_ui.borrow_mut().models_tab_view = Some(created.clone());
        created
    }

    fn ensure_plugin_tab_view(
        &self,
        live: &LiveMatrix,
        group: &ProviderBrandGroup,
        cx: &mut Context<Self>,
    ) -> Entity<ProviderPluginTabView> {
        let palette = *self.palette();
        let snap = build_plugin_tab_snapshot(self, live, group);
        if let Some(existing) = self.models_ui.borrow().plugin_tab_view.clone() {
            existing.update(cx, |v, cx| {
                if v.sync(live.tx.clone(), palette, snap) {
                    cx.notify();
                }
            });
            return existing;
        }
        let shell = cx.entity().downgrade();
        let tx = live.tx.clone();
        let created = cx.new(|_| ProviderPluginTabView::new(shell, tx, palette, snap));
        self.models_ui.borrow_mut().plugin_tab_view = Some(created.clone());
        created
    }

    fn live_providers_page(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let installed = live_installed_plugins(live);
        let caps = effective_provider_capabilities(live);
        let custom_plugin_id = custom_instances_plugin_id(&caps, &live.providers, installed);

        let location_filter = self.zone_filter;
        let (search_query, inactive_open, current_tab, pending_del) = {
            let m = self.models_ui.borrow();
            (
                m.provider_search_query.clone(),
                m.inactive_folded_open,
                m.provider_tab,
                m.pending_delete_std_instance.clone(),
            )
        };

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
        let filtered_peers: Vec<&PeerInfo> = live
            .peers
            .iter()
            .filter(|pr| {
                q_lower.is_empty()
                    || pr.name.to_ascii_lowercase().contains(&q_lower)
                    || pr.inference_url.to_ascii_lowercase().contains(&q_lower)
            })
            .collect();

        let active_plugin_ids: BTreeSet<&str> = caps.iter().map(|c| c.plugin_id.as_str()).collect();
        let inactive_plugins: Vec<&InstalledPluginRow> = installed
            .iter()
            .filter(|pl| {
                (!pl.active || !pl.enabled || !pl.pending_reasons.is_empty())
                    && !active_plugin_ids.contains(pl.id.as_str())
                    && is_model_provider_plugin(&live.providers, installed, &pl.id)
            })
            .collect();

        let saved_sel = cx
            .try_global::<ModelsUiGlobal>()
            .and_then(|g| g.selected_provider_group.clone());
        let active_key = if let Some(sel) = saved_sel.as_deref()
            && sel.starts_with("peer::")
            && filtered_peers
                .iter()
                .any(|pr| format!("peer::{}", pr.id) == sel)
        {
            sel.to_string()
        } else if location_filter == 2 && !filtered_peers.is_empty() {
            format!("peer::{}", filtered_peers[0].id)
        } else {
            resolve_selected_group_key(saved_sel.as_deref(), &groups)
                .map(str::to_string)
                .or_else(|| filtered_peers.first().map(|pr| format!("peer::{}", pr.id)))
                .unwrap_or_default()
        };

        let left_rail = self.provider_left_rail(
            ProviderRailParams {
                groups: &groups,
                peers: &filtered_peers,
                inactive_plugins: &inactive_plugins,
                active_key: &active_key,
                search_query: &search_query,
                location_filter,
                inactive_open,
                custom_plugin_id: custom_plugin_id.clone(),
            },
            cx,
        );

        let right_workspace: AnyElement = if let Some(peer_id) = active_key.strip_prefix("peer::")
            && let Some(peer) = filtered_peers.iter().copied().find(|pr| pr.id == peer_id)
        {
            self.render_remote_peer_detail(peer, cx).into_any_element()
        } else if let Some(group) = groups.iter().find(|g| g.key == active_key) {
            self.render_provider_brand_workspace(
                live,
                group,
                current_tab,
                pending_del.as_deref(),
                cx,
            )
            .into_any_element()
        } else {
            let cpid = custom_plugin_id;
            scroll_column("providers-empty-workspace")
                .flex_1()
                .p(px(28.))
                .child(empty_state_card(
                    p,
                    IconName::Bot,
                    if !search_query.trim().is_empty() {
                        "没有找到匹配的供应商或模型"
                    } else {
                        "尚未启用模型供应商"
                    },
                    if !search_query.trim().is_empty() {
                        "请尝试更换关键词，或点击左侧栏底部「+ 自定义接口」接入任意兼容模型服务。"
                    } else {
                        "可从插件市场安装常用模型供应商，或点击「+ 自定义接口」直接接入任意兼容 OpenAI / Claude / Gemini 的接口。"
                    },
                    Some(
                        div()
                            .flex()
                            .gap(px(8.))
                            .when_some(cpid, |d, pid| {
                                d.child(
                                    Button::new("prov-empty-add-custom")
                                        .label("+ 自定义接口")
                                        .outline()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_custom_std_modal(pid.clone(), None, cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("prov-empty-open-market")
                                    .label("去插件市场安装供应商")
                                    .primary()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_plugins(
                                            PluginSection::Marketplace,
                                            PluginCategory::Provider,
                                            cx,
                                        );
                                    })),
                            )
                            .into_any_element(),
                    ),
                ))
                .into_any_element()
        };

        let login_overlay = self.ensure_login_overlay(live, cx);
        let std_overlay = self.ensure_custom_std_overlay(live, cx);

        div()
            .debug_selector(|| "providers-2pane-workspace".to_string())
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .bg(c(p.canvas))
            .flex()
            .child(left_rail)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(right_workspace),
            )
            .child(login_overlay)
            .child(std_overlay)
            .into_any_element()
    }

    fn render_provider_brand_workspace(
        &self,
        live: &LiveMatrix,
        group: &ProviderBrandGroup,
        current_tab: ProviderDetailTab,
        pending_del: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let active_pid = self.active_plan_id_for_group(group);

        let status_label = match group.status {
            Status::Ok => format!(
                "运行正常 · {}/{} 把密钥可用",
                group.healthy_keys, group.total_keys
            ),
            Status::Warn => "限流恢复中".into(),
            Status::Error => "密钥异常".into(),
            Status::Idle => "尚未添加密钥".into(),
        };

        let mut header_actions = div().flex().items_center().gap(px(6.));
        if let Some(inst) = &group.custom_instance {
            let pid_edit = group.plugin_id.clone();
            let inst_edit = inst.clone();
            let pid_del = group.plugin_id.clone();
            let id_del = inst.id.clone();
            let id_confirm = inst.id.clone();
            let confirming = pending_del == Some(inst.id.as_str());

            header_actions = header_actions
                .child(
                    Button::new("prov-hdr-edit-std")
                        .label("编辑接口")
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_custom_std_modal(
                                pid_edit.clone(),
                                Some(inst_edit.clone()),
                                cx,
                            );
                        })),
                )
                .when(!confirming, |d| {
                    d.child(
                        Button::new("prov-hdr-del-std")
                            .label("删除接口")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.models_ui.borrow_mut().pending_delete_std_instance =
                                    Some(id_del.clone());
                                cx.notify();
                            })),
                    )
                })
                .when(confirming, |d| {
                    d.child(
                        Button::new("prov-hdr-del-std-confirm")
                            .label("确认删除")
                            .danger()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                delete_custom_std_instance(
                                    this,
                                    pid_del.clone(),
                                    id_confirm.clone(),
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("prov-hdr-del-std-cancel")
                            .label("取消")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.models_ui.borrow_mut().pending_delete_std_instance = None;
                                cx.notify();
                            })),
                    )
                });
        }

        let models_tab_label = if group.total_models > 0 {
            format!("可用模型 ({}/{})", group.enabled_models, group.total_models)
        } else {
            "可用模型".to_string()
        };
        let tab_idx = match current_tab {
            ProviderDetailTab::Keys => 0,
            ProviderDetailTab::Models => 1,
            ProviderDetailTab::PluginConfig => 2,
        };
        let shell_weak = cx.entity().downgrade();
        let top_tabs = themed_segmented_tab_bar(
            "provider-detail-3tabs",
            [
                "密钥与接入".to_string(),
                models_tab_label,
                "连接设置与诊断".to_string(),
            ],
            tab_idx,
            false,
            p,
            move |&idx, _window, cx| {
                let next_tab = match idx {
                    1 => ProviderDetailTab::Models,
                    2 => ProviderDetailTab::PluginConfig,
                    _ => ProviderDetailTab::Keys,
                };
                if let Some(shell) = shell_weak.upgrade() {
                    shell.update(cx, |this, cx| {
                        this.models_ui.borrow_mut().provider_tab = next_tab;
                        cx.notify();
                    });
                }
            },
        );

        let tab_body: AnyElement = match current_tab {
            ProviderDetailTab::Keys => self
                .ensure_keys_tab_view(live, group, &active_pid, cx)
                .into_any_element(),
            ProviderDetailTab::Models => self
                .ensure_models_tab_view(live, group, &active_pid, cx)
                .into_any_element(),
            ProviderDetailTab::PluginConfig => self
                .ensure_plugin_tab_view(live, group, cx)
                .into_any_element(),
        };

        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px(px(24.))
                    .pt(px(18.))
                    .pb(px(14.))
                    .border_b_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap(px(10.))
                                    .child(text(
                                        type_scale::H1,
                                        p.text_primary,
                                        group.title.clone(),
                                    ))
                                    .child(status_pill(p, group.status, status_label))
                                    .when(group.is_custom_endpoint, |d| {
                                        d.child(subtle_pill(p, "自定义接口"))
                                    }),
                            )
                            .child(header_actions),
                    )
                    .child(div().flex().items_center().child(top_tabs)),
            )
            .child(div().flex_1().min_h_0().child(tab_body))
    }

    fn render_remote_peer_detail(
        &self,
        peer: &PeerInfo,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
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
        let pid_probe = peer.id.clone();

        scroll_column("provider-remote-peer-detail")
            .flex_1()
            .p(px(24.))
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(dot(p, st))
                            .child(text(type_scale::H1, p.text_primary, peer.name.clone()))
                            .child(status_pill(p, st, health_label))
                            .child(text(type_scale::SUB, status_fg, peer.id.clone())),
                    )
                    .child(
                        Button::new("peer-detail-probe")
                            .label("测试连接")
                            .icon(IconName::RefreshCw)
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &this.live {
                                    let _ = live.tx.send(Command::ProbePeer {
                                        id: pid_probe.clone(),
                                    });
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                tonal_section(p)
                    .p(px(16.))
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(text(type_scale::SUB, p.text_secondary, "远程服务器地址"))
                            .child(mono(p.text_primary, peer.inference_url.clone(), cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(text(type_scale::SUB, p.text_secondary, "网络位置"))
                            .child(
                                text(type_scale::BODY, p.text_primary, zone_label(peer.zone))
                                    .font_weight(weight(500)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(text(type_scale::SUB, p.text_secondary, "远程可用模型数"))
                            .child(
                                text(
                                    type_scale::BODY,
                                    p.text_primary,
                                    format!("{} 个模型", peer.model_count),
                                )
                                .font_weight(weight(500)),
                            ),
                    ),
            )
    }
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
        assert_eq!(rec.len(), 2);

        let legacy = json!({
            "default_route": "coding",
            "aliases": { "fast": "coding" },
            "routes": [{
                "name": "coding",
                "strategy": "failover",
                "candidates": [{ "plugin": "provider-glm", "provider": "glm-cn", "model": "glm-4.7" }]
            }]
        });
        let dto = effective_router_config(&Default::default(), &legacy);
        assert_eq!(dto.default_route.as_deref(), Some("coding"));
        let roundtrip = router_config_to_legacy_settings(&legacy, &dto);
        assert_eq!(roundtrip["default_route"], "coding");
    }
}
