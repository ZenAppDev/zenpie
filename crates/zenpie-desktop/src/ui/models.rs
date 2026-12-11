//! Phase 0 CPUI compile stub for Models & Routing (`模型供应商` / `路由与转发`).
//!
//! Keeps pure [`catalog`] and [`route_catalog`] 100% untouched.
//! Phase 1 (`cpui-models`) will restore the full 1:1 workspace from
//! `git show main:crates/zenpie-desktop/src/ui/models.rs`.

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

use cpui::Ui;
use cpui_icons::IconName;

use crate::session::Command;
use crate::shell::PageId;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, padded_page, page_header_bar, segmented_control, tonal_section};
use catalog::{
    ModelCapabilityFilter, ProviderGroupContext, auth_supports_api_key, build_provider_groups,
    custom_instances_plugin_id, custom_std_instances, effective_provider_capabilities,
    is_model_provider_plugin, live_installed_plugins, login_methods, model_has_reasoning,
    model_has_vision, model_has_web_search, pool_health_status, provider_group_key,
    provider_matches_search, recommended_model_ids, resolve_selected_group_key, strip_prefix_ci,
};
use route_catalog::{
    build_route_catalog, collect_policy_tools_from_parts, effective_router_config,
    effort_option_index, format_context_input_value, is_legacy_router_only,
    matches_context_preset, normalize_policy_dto, parse_context_tokens_input,
    partition_router_routes, resolve_provider_display_name, router_config_to_legacy_settings,
};

/// Persistent UI state for the Models & Routing workspace.
#[derive(Debug, Default)]
pub(super) struct ModelsWindowState {
    pub(super) selected_group: Option<String>,
    pub(super) search: String,
    pub(super) cap_filter: usize,
}

impl ShellView {
    /// Render the Models (`模型供应商`) or Routing (`路由与转发`) page.
    pub(super) fn live_models(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let current_tab = usize::from(self.page == PageId::Routing);
        let title = if current_tab == 1 {
            "路由与转发"
        } else {
            "模型供应商"
        };
        let mut next_tab = current_tab;
        let mut refresh = false;

        padded_page(ui).children(|ui| {
            page_header_bar(
                ui,
                &p,
                title,
                Some("管理模型供应商密钥池、可用模型目录与路由策略"),
                |ui| {
                    if let Some(picked) =
                        segmented_control(ui, &p, &["模型供应商", "路由与转发"], current_tab)
                    {
                        next_tab = picked;
                    }
                    if ui.button("刷新").icon(IconName::Refresh).clicked() {
                        refresh = true;
                    }
                },
            );

            let Some(live) = self.live.as_ref() else {
                tonal_section(ui, &p).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地网关…");
                });
                return;
            };

            let caps = effective_provider_capabilities(live);
            let installed = live_installed_plugins(live);
            let custom_insts = custom_std_instances(&live.provider_std_settings);
            let custom_pid = custom_instances_plugin_id(&caps, &live.providers, installed);
            let groups = build_provider_groups(&ProviderGroupContext {
                caps: &caps,
                keypools: &live.keypools,
                provider_models: &live.provider_models.providers,
                plugin_ui_cache: &live.plugin_ui_cache,
                provider_quotas: live.provider_quotas.as_ref(),
                provider_std_settings: &live.provider_std_settings,
                search_query: &self.models_ui.search,
            });
            let selected_key = resolve_selected_group_key(
                self.models_ui.selected_group.as_deref(),
                &groups,
            );
            let route_cat = build_route_catalog(
                &caps,
                &live.keypools,
                &live.provider_models.providers,
                &live.peers,
            );
            let eff_router = effective_router_config(&live.router_config, &live.router_settings);
            let (custom_routes, auto_routes) = partition_router_routes(&eff_router.routes);
            let policy_tools = collect_policy_tools_from_parts(
                &live.agent_rows,
                &live.agents,
                &live.model_policy,
            );
            let _ = (
                policy_tools.first().map(|t| (&t.id, &t.label)),
                custom_pid,
                selected_key,
                live.models_tab,
                live.provider_models_refreshing,
                &live.web_search_policy,
                is_legacy_router_only(&live.router_config, &live.router_settings),
                router_config_to_legacy_settings(&live.router_settings, &eff_router),
                route_cat.default_candidate_dto(),
                normalize_policy_dto(&live.model_policy),
                matches_context_preset(live.model_policy.global_max_context_tokens, Some(262_144)),
                effort_option_index(
                    live.model_policy
                        .per_agent_reasoning_effort
                        .values()
                        .next()
                        .map(String::as_str),
                ),
                format_context_input_value(live.model_policy.global_max_context_tokens),
                parse_context_tokens_input("256k"),
                ModelCapabilityFilter::ALL
                    .get(self.models_ui.cap_filter)
                    .map(|f| f.label()),
                strip_prefix_ci("provider-openai", "provider-"),
                installed
                    .first()
                    .map(|pl| is_model_provider_plugin(&live.providers, installed, &pl.id)),
                caps.first().map(|cap| {
                    let models_entry = live
                        .provider_models
                        .providers
                        .iter()
                        .find(|e| e.provider_id == cap.provider_id);
                    (
                        auth_supports_api_key(&cap.auth),
                        login_methods(&cap.auth),
                        provider_group_key(cap),
                        resolve_provider_display_name(
                            &caps,
                            Some(&cap.plugin_id),
                            Some(&cap.provider_id),
                        ),
                        provider_matches_search(cap, models_entry, &self.models_ui.search),
                    )
                }),
                live.keypools.first().map(|kp| pool_health_status(&kp.keys)),
                live.provider_models.providers.first().map(|entry| {
                    let rec = recommended_model_ids(&entry.models);
                    let flags = entry.models.first().map(|m| {
                        (
                            model_has_reasoning(m),
                            model_has_vision(m),
                            model_has_web_search(m),
                        )
                    });
                    (rec.len(), flags)
                }),
            );

            tonal_section(ui, &p).children(|ui| {
                if current_tab == 0 {
                    label(
                        ui,
                        type_scale::GROUP,
                        p.text_primary,
                        format!(
                            "模型供应商 · {} 个品牌组 · {} 个自定义端点 · {} 个模型目录",
                            groups.len(),
                            custom_insts.len(),
                            live.detailed_models.len()
                        ),
                    );
                    for g in groups.iter().take(12) {
                        let _ = (
                            &g.key,
                            &g.plugin_id,
                            g.is_custom_endpoint,
                            &g.custom_instance,
                            &g.extra_pools,
                            g.connected_variants,
                            g.total_variants,
                            g.enabled_models,
                            g.total_models,
                            g.healthy_keys,
                            g.status,
                            g.matched_model_count,
                        );
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            format!(
                                "{} · {} 个方案 · {} 把密钥",
                                g.title,
                                g.variants.len(),
                                g.total_keys
                            ),
                        );
                    }
                } else {
                    label(
                        ui,
                        type_scale::GROUP,
                        p.text_primary,
                        format!(
                            "路由与转发 · {} 条自定义规则 · {} 条自动规则 · {} 个可选上游",
                            custom_routes.len(),
                            auto_routes.len(),
                            route_cat.providers.len()
                        ),
                    );
                }
            });
        });

        if next_tab != current_tab {
            let target = if next_tab == 1 {
                PageId::Routing
            } else {
                PageId::Providers
            };
            self.navigate_to(target);
        }
        if refresh && let Some(live) = &self.live {
            let _ = live.tx.send(Command::RefreshProviderQuotas);
        }
    }
}
