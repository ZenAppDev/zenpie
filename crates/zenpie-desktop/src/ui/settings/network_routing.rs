//! Compact right-aligned target selector and 3-tab (`系统功能` / `模型供应商` / `AI 工具`)
//! routing card for `设置 -> 网络与代理`.

use std::collections::{BTreeMap, BTreeSet};

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{NetworkScopeRoutesDto, ProxyProfileDto, ProxyTargetDto};

use super::network::{
    build_agent_route_rows, clean_brand_text, humanize_provider_slug, is_raw_ascii_slug,
    split_trailing_paren, strip_prefix_ci,
};
use crate::hub::provider_std_instances;
use crate::pages::Status;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, hairline_h, label, pointer_on_hover, section_heading, segmented_control,
    state_layer_hover, status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::state::LiveMatrix;

/// Active sub-view inside `系统功能与分流策略`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum NetworkRoutingTab {
    #[default]
    Scopes,
    Providers,
    Agents,
}

impl NetworkRoutingTab {
    pub(super) const fn index(self) -> usize {
        match self {
            Self::Scopes => 0,
            Self::Providers => 1,
            Self::Agents => 2,
        }
    }

    pub(super) const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Providers,
            2 => Self::Agents,
            _ => Self::Scopes,
        }
    }
}

/// Human-friendly model provider routing row (internal `route_key` is never displayed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProviderRouteRow {
    pub(super) route_key: String,
    pub(super) title: String,
    pub(super) variant_badge: Option<String>,
    pub(super) search_index: String,
    pub(super) target: ProxyTargetDto,
}

/// Render a compact concentric pill selector (`继承默认` / `跟随系统` / `直连` / named profiles).
///
/// Never uses `w_fill()` so it aligns cleanly to the right edge of setting rows (`justify_end()`),
/// wrapping only when many named gateways are configured.
pub(super) fn render_proxy_target_pills(
    ui: &mut Ui<'_>,
    p: &Palette,
    current: &ProxyTargetDto,
    proxies: &[ProxyProfileDto],
    allow_inherit: bool,
) -> Option<ProxyTargetDto> {
    let hover_bg = state_layer_hover(p, false);
    let mut picked: Option<ProxyTargetDto> = None;
    let mut options: Vec<(String, ProxyTargetDto)> = Vec::with_capacity(proxies.len() + 4);
    if allow_inherit {
        options.push(("继承默认".into(), ProxyTargetDto::Inherit));
    }
    options.push(("跟随系统".into(), ProxyTargetDto::System));
    options.push(("直连".into(), ProxyTargetDto::Direct));
    for prof in proxies {
        let lbl = if prof.name.trim().is_empty() {
            prof.id.clone()
        } else {
            prof.name.trim().to_string()
        };
        options.push((lbl, ProxyTargetDto::Profile(prof.id.clone())));
    }
    if let ProxyTargetDto::Profile(cur_id) = current
        && !proxies.iter().any(|pr| &pr.id == cur_id)
    {
        options.push((
            format!("{cur_id}（已移除）"),
            ProxyTargetDto::Profile(cur_id.clone()),
        ));
    }

    let many_gateways = options.len() > 5;
    let active_border = c_alpha(p.accent, if p.is_dark() { 0.55 } else { 0.40 });

    ui.row()
        .p(size::TRACK_PADDING)
        .gap(2.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(p.segment_track))
        .items_center()
        .when(allow_inherit, |r| r.justify_end())
        .when(many_gateways, |r| {
            r.flex_wrap()
                .when(allow_inherit, |inner| inner.max_w(480.0))
        })
        .children(|ui| {
            for (lbl, target) in options {
                let active = *current == target;
                let fg = if active {
                    p.accent_text
                } else {
                    p.text_secondary
                };
                let fw = weight(if active { 600 } else { 500 });
                let (_, resp) = ui
                    .row()
                    .min_h(26.0)
                    .px(11.0)
                    .py(3.0)
                    .rounded(size::COMPACT_CONTROL_RADIUS)
                    .when(active, |r| {
                        r.bg(c(p.primary_container)).border(1.0, active_border)
                    })
                    .when(!active, |r| r.hover(|h| h.bg(hover_bg)))
                    .items_center()
                    .children_with_response(|ui| {
                        label(ui, type_scale::CAPTION, fg, &lbl).font_weight(fw);
                    });
                pointer_on_hover(ui, &resp);
                if resp.clicked() && !active {
                    picked = Some(target);
                }
            }
        });

    picked
}

/// Render the structured 3-tab (`系统功能` / `模型供应商` / `AI 工具`) routing card.
#[expect(
    clippy::too_many_arguments,
    reason = "routing card binds 3-tab UI state and live metadata with mutable route maps"
)]
pub(super) fn render_scope_and_entity_routing_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    proxies: &[ProxyProfileDto],
    routing_tab: &mut NetworkRoutingTab,
    provider_search: &mut String,
    provider_only_custom: &mut bool,
    scopes: &mut NetworkScopeRoutesDto,
    provider_routes: &mut BTreeMap<String, ProxyTargetDto>,
    agent_routes: &mut BTreeMap<String, ProxyTargetDto>,
    dirty: &mut bool,
    save_requested_at_seq: &mut Option<u64>,
) {
    let scope_overrides = [
        &scopes.ota_update,
        &scopes.git_sync,
        &scopes.plugin_registry,
        &scopes.mcp_and_tools,
    ]
    .into_iter()
    .filter(|t| !t.is_inherit())
    .count();
    let prov_overrides = provider_routes.values().filter(|t| !t.is_inherit()).count();
    let agent_overrides = agent_routes.values().filter(|t| !t.is_inherit()).count();
    if prov_overrides == 0 {
        *provider_only_custom = false;
    }

    let fmt_tab = |base: &str, n: usize| {
        if n > 0 {
            format!("{base} ({n})")
        } else {
            base.to_string()
        }
    };
    let tab_labels = [
        fmt_tab("系统功能", scope_overrides),
        fmt_tab("模型供应商", prov_overrides),
        fmt_tab("AI 工具", agent_overrides),
    ];

    tonal_section(ui, p).p(20.0).gap(14.0).children(|ui| {
        section_heading(
            ui,
            p,
            IconName::Diagram,
            "系统功能与分流策略",
            |ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "未单独指定的项目默认继承全局代理策略",
                );
            },
        );

        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(12.0)
            .children(|ui| {
                let opts = [
                    tab_labels[0].as_str(),
                    tab_labels[1].as_str(),
                    tab_labels[2].as_str(),
                ];
                if let Some(next_idx) = segmented_control(ui, p, &opts, routing_tab.index()) {
                    *routing_tab = NetworkRoutingTab::from_index(next_idx);
                }
                if *routing_tab == NetworkRoutingTab::Scopes
                    && scope_overrides > 0
                    && ui.button("全部恢复继承").ghost().clicked()
                {
                    *scopes = NetworkScopeRoutesDto::default();
                    *dirty = true;
                    *save_requested_at_seq = None;
                }
            });

        match *routing_tab {
            NetworkRoutingTab::Scopes => {
                render_system_scopes_tab(ui, p, proxies, scopes, dirty, save_requested_at_seq);
            }
            NetworkRoutingTab::Providers => render_providers_routing_tab(
                ui,
                p,
                live,
                proxies,
                provider_search,
                provider_only_custom,
                prov_overrides,
                provider_routes,
                dirty,
                save_requested_at_seq,
            ),
            NetworkRoutingTab::Agents => render_agents_routing_tab(
                ui,
                p,
                live,
                proxies,
                agent_overrides,
                agent_routes,
                dirty,
                save_requested_at_seq,
            ),
        }
    });
}

fn render_system_scopes_tab(
    ui: &mut Ui<'_>,
    p: &Palette,
    proxies: &[ProxyProfileDto],
    scopes: &mut NetworkScopeRoutesDto,
    dirty: &mut bool,
    save_requested_at_seq: &mut Option<u64>,
) {
    let scope_rows: [(&str, &str, &mut ProxyTargetDto); 4] = [
        (
            "应用更新（OTA）",
            "版本检查与客户端更新包下载",
            &mut scopes.ota_update,
        ),
        (
            "Git 配置同步",
            "跨设备加密配置备份与拉取",
            &mut scopes.git_sync,
        ),
        (
            "插件市场与下载",
            "插件目录索引刷新与 Wasm 包下载",
            &mut scopes.plugin_registry,
        ),
        (
            "MCP、技能与工具插件",
            "外部 MCP 服务、联网搜索与后台统计插件的对外请求",
            &mut scopes.mcp_and_tools,
        ),
    ];

    for (title, desc, slot) in scope_rows {
        let customized = !slot.is_inherit();
        hairline_h(ui, p);
        ui.row()
            .w_fill()
            .py(2.0)
            .items_center()
            .justify_between()
            .gap(16.0)
            .children(|ui| {
                ui.column().w_fill().min_w(0.0).gap(3.0).children(|ui| {
                    ui.row().items_center().gap(8.0).children(|ui| {
                        let fw = weight(if customized { 600 } else { 500 });
                        label(ui, type_scale::BODY, p.text_primary, title).font_weight(fw);
                        if customized {
                            status_pill(ui, p, Status::Ok, "已单独分流");
                        }
                    });
                    label(ui, type_scale::CAPTION, p.text_secondary, desc);
                });
                if let Some(next) = render_proxy_target_pills(ui, p, slot, proxies, true) {
                    *slot = next;
                    *dirty = true;
                    *save_requested_at_seq = None;
                }
            });
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "provider tab binds search/filter controls with mutable provider_routes state"
)]
fn render_providers_routing_tab(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    proxies: &[ProxyProfileDto],
    provider_search: &mut String,
    provider_only_custom: &mut bool,
    prov_overrides: usize,
    provider_routes: &mut BTreeMap<String, ProxyTargetDto>,
    dirty: &mut bool,
    save_requested_at_seq: &mut Option<u64>,
) {
    let all_rows = build_provider_route_rows(live, provider_routes);
    let mut clear_all = false;
    let mut clear_filters = false;

    hairline_h(ui, p);
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(10.0)
        .children(|ui| {
            ui.row().w_fill().max_w(320.0).children(|ui| {
                ui.text_input(provider_search)
                    .placeholder("搜索模型供应商…")
                    .icon(IconName::Search)
                    .clearable()
                    .w_fill();
            });
            ui.row().items_center().gap(8.0).children(|ui| {
                if prov_overrides > 0 {
                    if render_filter_toggle_pill(ui, p, "仅看已自定义", *provider_only_custom)
                    {
                        *provider_only_custom = !*provider_only_custom;
                    }
                    if ui.button("全部恢复继承").ghost().clicked() {
                        clear_all = true;
                    }
                } else if !all_rows.is_empty() {
                    let count_text = format!("共 {} 个供应商项目", all_rows.len());
                    label(ui, type_scale::CAPTION, p.text_secondary, count_text);
                }
            });
        });

    if clear_all {
        provider_routes.clear();
        *provider_only_custom = false;
        *dirty = true;
        *save_requested_at_seq = None;
        return;
    }

    if all_rows.is_empty() {
        hairline_h(ui, p);
        label(
            ui,
            type_scale::SUB,
            p.text_secondary,
            "暂未安装或启用模型供应商插件；安装后可在此按供应商单独指定代理或直连。",
        );
        return;
    }

    let visible = filter_provider_route_rows(&all_rows, provider_search, *provider_only_custom);
    if visible.is_empty() {
        hairline_h(ui, p);
        ui.row()
            .w_fill()
            .py(6.0)
            .items_center()
            .justify_between()
            .gap(12.0)
            .children(|ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "没有找到匹配的模型供应商",
                );
                let filtered = !provider_search.trim().is_empty() || *provider_only_custom;
                if filtered && ui.button("清除筛选").ghost().clicked() {
                    clear_filters = true;
                }
            });
        if clear_filters {
            provider_search.clear();
            *provider_only_custom = false;
        }
        return;
    }

    let mut updates: Vec<(String, ProxyTargetDto)> = Vec::new();
    for row in visible {
        if let Some(next) = render_entity_route_row(
            ui,
            p,
            ("prov-proxy-route", row.route_key.as_str()),
            &row.title,
            row.variant_badge.as_deref(),
            &row.target,
            proxies,
        ) {
            updates.push((row.route_key.clone(), next));
        }
    }

    for (route_key, next) in updates {
        if next.is_inherit() {
            provider_routes.remove(&route_key);
        } else {
            provider_routes.insert(route_key, next);
        }
        *dirty = true;
        *save_requested_at_seq = None;
    }
    if provider_routes.values().all(ProxyTargetDto::is_inherit) {
        *provider_only_custom = false;
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "agent tab binds live AI tool labels with mutable agent_routes state"
)]
fn render_agents_routing_tab(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    proxies: &[ProxyProfileDto],
    agent_overrides: usize,
    agent_routes: &mut BTreeMap<String, ProxyTargetDto>,
    dirty: &mut bool,
    save_requested_at_seq: &mut Option<u64>,
) {
    let rows = build_agent_route_rows(live, agent_routes);
    let mut clear_all = false;

    hairline_h(ui, p);
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(10.0)
        .children(|ui| {
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "优先级高于模型供应商：来自指定 AI 工具的请求优先按这里的代理线路发送",
            );
            if agent_overrides > 0 && ui.button("全部恢复继承").ghost().clicked() {
                clear_all = true;
            }
        });

    if clear_all {
        agent_routes.clear();
        *dirty = true;
        *save_requested_at_seq = None;
        return;
    }

    if rows.is_empty() {
        hairline_h(ui, p);
        label(
            ui,
            type_scale::SUB,
            p.text_secondary,
            "暂未检测到已接入的 AI 工具；接入 Claude Code、Codex、OpenCode 等工具后，可在此按工具单独分流。",
        );
        return;
    }

    let mut updates: Vec<(String, String, ProxyTargetDto)> = Vec::new();
    for row in rows {
        if let Some(next) = render_entity_route_row(
            ui,
            p,
            ("agent-proxy-route", row.route_key.as_str()),
            &row.title,
            None,
            &row.target,
            proxies,
        ) {
            updates.push((row.route_key, row.canonical_key, next));
        }
    }

    for (route_key, canonical_key, next) in updates {
        agent_routes.remove(&route_key);
        if !canonical_key.is_empty() {
            agent_routes.remove(&canonical_key);
        }
        if !next.is_inherit() {
            let store_key = if canonical_key.is_empty() {
                route_key
            } else {
                canonical_key
            };
            agent_routes.insert(store_key, next);
        }
        *dirty = true;
        *save_requested_at_seq = None;
    }
}

fn render_entity_route_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    row_key: (&str, &str),
    title: &str,
    badge: Option<&str>,
    target: &ProxyTargetDto,
    proxies: &[ProxyProfileDto],
) -> Option<ProxyTargetDto> {
    let customized = !target.is_inherit();
    let fw = weight(if customized { 600 } else { 500 });
    let mut picked = None;
    hairline_h(ui, p);
    ui.key(row_key, |ui| {
        ui.row()
            .w_fill()
            .py(2.0)
            .items_center()
            .justify_between()
            .gap(16.0)
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .flex_wrap()
                    .items_center()
                    .gap(8.0)
                    .children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, title)
                            .font_weight(fw)
                            .truncate();
                        if let Some(b) = badge {
                            subtle_pill(ui, p, b);
                        }
                        if customized {
                            status_pill(ui, p, Status::Ok, "已单独分流");
                        }
                    });
                picked = render_proxy_target_pills(ui, p, target, proxies, true);
            });
    });
    picked
}

fn render_filter_toggle_pill(ui: &mut Ui<'_>, p: &Palette, text: &str, active: bool) -> bool {
    let hover_bg = state_layer_hover(p, false);
    let bg = c(if active {
        p.primary_container
    } else {
        p.surface_container_high
    });
    let border = c(if active { p.accent } else { p.hairline });
    let fg = if active {
        p.accent_text
    } else {
        p.text_secondary
    };
    let fw = weight(if active { 600 } else { 500 });
    let (_, resp) = ui
        .row()
        .h(28.0)
        .px(11.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(bg)
        .border(1.0, border)
        .when(!active, |r| r.hover(|h| h.bg(hover_bg)))
        .items_center()
        .gap(5.0)
        .children_with_response(|ui| {
            if active {
                ui.icon(IconName::Check)
                    .size(12.0)
                    .text_color(c(p.accent_text));
            }
            label(ui, type_scale::CAPTION, fg, text).font_weight(fw);
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

// ------------------------------------------------------------------ Pure Provider Formatting & Sorting

struct RawProviderMeta {
    route_key: String,
    plugin_id: String,
    plugin_name: String,
    provider_id: String,
    name: String,
    brand_label: Option<String>,
    region: Option<String>,
    plan: Option<String>,
    plan_label: Option<String>,
    aliases: Vec<String>,
    is_custom_endpoint: bool,
}

/// Filter pre-sorted [`ProviderRouteRow`] items by search query and `仅看已自定义` toggle.
pub(super) fn filter_provider_route_rows<'a>(
    rows: &'a [ProviderRouteRow],
    search_query: &str,
    only_custom: bool,
) -> Vec<&'a ProviderRouteRow> {
    let q = search_query.trim().to_lowercase();
    rows.iter()
        .filter(|r| {
            (!only_custom || !r.target.is_inherit())
                && (q.is_empty() || r.search_index.contains(&q))
        })
        .collect()
}

/// Build human-friendly, deduplicated, custom-first sorted provider rows without raw internal IDs.
pub(super) fn build_provider_route_rows(
    live: &LiveMatrix,
    provider_routes: &BTreeMap<String, ProxyTargetDto>,
) -> Vec<ProviderRouteRow> {
    let mut seen_keys: BTreeSet<String> = BTreeSet::new();
    let mut raw_items: Vec<RawProviderMeta> = Vec::new();
    let mut push_raw = |pl: &str,
                        pl_name: &str,
                        pr: &str,
                        name: &str,
                        brand: Option<String>,
                        region: Option<String>,
                        plan: Option<String>,
                        plan_label: Option<String>,
                        aliases: Vec<String>,
                        is_custom: bool| {
        let (pl, pr) = (pl.trim(), pr.trim());
        if !pl.is_empty() && !pr.is_empty() {
            let route_key = format!("{pl}/{pr}");
            if seen_keys.insert(route_key.clone()) {
                raw_items.push(RawProviderMeta {
                    route_key,
                    plugin_id: pl.to_string(),
                    plugin_name: pl_name.to_string(),
                    provider_id: pr.to_string(),
                    name: name.to_string(),
                    brand_label: brand,
                    region,
                    plan,
                    plan_label,
                    aliases,
                    is_custom_endpoint: is_custom,
                });
            }
        }
    };

    for c in &live.provider_capabilities {
        let is_custom = c.supports_custom_instances && c.kind.as_deref() == Some("custom");
        push_raw(
            &c.plugin_id,
            &c.plugin_name,
            &c.provider_id,
            &c.name,
            c.brand_label.clone(),
            c.region.clone(),
            c.plan.clone(),
            c.plan_label.clone(),
            c.aliases.clone(),
            is_custom,
        );
    }
    for pr in &live.providers {
        let is_custom = pr.kind.as_deref() == Some("custom");
        push_raw(
            &pr.plugin_id,
            &pr.plugin_name,
            &pr.provider_id,
            &pr.name,
            pr.brand_label.clone(),
            pr.region.clone(),
            pr.plan.clone(),
            pr.plan_label.clone(),
            pr.aliases.clone(),
            is_custom,
        );
    }
    if let Some(custom_pid) = find_custom_instances_plugin_id(live) {
        for inst in provider_std_instances(&live.provider_std_settings) {
            push_raw(
                &custom_pid,
                "自定义接口",
                &inst.id,
                &inst.label,
                None,
                None,
                None,
                None,
                Vec::new(),
                true,
            );
        }
    }

    let mut plugin_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut plugin_regions: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    for item in &raw_items {
        *plugin_counts.entry(item.plugin_id.clone()).or_insert(0) += 1;
        if let Some(reg) = item_region_label(item) {
            plugin_regions
                .entry(item.plugin_id.clone())
                .or_default()
                .insert(reg);
        }
    }

    let mut rows: Vec<(ProviderRouteRow, String, String)> = Vec::with_capacity(raw_items.len());
    let mut brand_by_plugin: BTreeMap<String, String> = BTreeMap::new();

    for item in raw_items {
        let variants = plugin_counts.get(&item.plugin_id).copied().unwrap_or(1);
        let multi_region = plugin_regions
            .get(&item.plugin_id)
            .is_some_and(|r| r.len() > 1);
        let title = resolve_provider_brand_title(&item, live, variants);
        brand_by_plugin
            .entry(item.plugin_id.clone())
            .or_insert_with(|| title.clone());
        let variant_badge = resolve_provider_variant_badge(&item, &title, variants, multi_region);
        let target = provider_routes
            .get(&item.route_key)
            .cloned()
            .unwrap_or(ProxyTargetDto::Inherit);
        let search_index = build_provider_search_index(
            &title,
            variant_badge.as_deref(),
            &item.plugin_id,
            &item.provider_id,
            &item.aliases,
        );
        rows.push((
            ProviderRouteRow {
                route_key: item.route_key,
                title,
                variant_badge,
                search_index,
                target,
            },
            item.plugin_id,
            item.provider_id,
        ));
    }

    let mut sig_counts: BTreeMap<(String, Option<String>), usize> = BTreeMap::new();
    for (row, _, _) in &rows {
        *sig_counts
            .entry((row.title.to_lowercase(), row.variant_badge.clone()))
            .or_insert(0) += 1;
    }
    for (row, pl, pr) in &mut rows {
        if sig_counts
            .get(&(row.title.to_lowercase(), row.variant_badge.clone()))
            .copied()
            .unwrap_or(0)
            > 1
        {
            let extra =
                derive_orphan_variant_badge(pl, pr).unwrap_or_else(|| "默认站点".to_string());
            row.variant_badge = match &row.variant_badge {
                Some(cur) if !cur.contains(&extra) => Some(format!("{cur} · {extra}")),
                None => Some(extra),
                cur => cur.clone(),
            };
            row.search_index =
                build_provider_search_index(&row.title, row.variant_badge.as_deref(), pl, pr, &[]);
        }
    }

    let mut out: Vec<ProviderRouteRow> = rows.into_iter().map(|(r, _, _)| r).collect();
    for (existing_key, target) in provider_routes {
        if target.is_inherit() || seen_keys.contains(existing_key) {
            continue;
        }
        let (raw_pl, opt_pr) = existing_key
            .split_once('/')
            .map_or((existing_key.trim(), None), |(a, b)| {
                (a.trim(), Some(b.trim()))
            });
        let title = brand_by_plugin
            .get(raw_pl)
            .cloned()
            .or_else(|| lookup_installed_or_catalog_brand(live, raw_pl))
            .unwrap_or_else(|| humanize_provider_slug(raw_pl));
        let variant_badge = match opt_pr {
            Some(prov) => derive_orphan_variant_badge(raw_pl, prov),
            None => out
                .iter()
                .any(|r| r.title.eq_ignore_ascii_case(&title))
                .then(|| "全部站点".into()),
        };
        let search_index = build_provider_search_index(
            &title,
            variant_badge.as_deref(),
            raw_pl,
            opt_pr.unwrap_or(""),
            &[],
        );
        out.push(ProviderRouteRow {
            route_key: existing_key.clone(),
            title,
            variant_badge,
            search_index,
            target: target.clone(),
        });
    }

    out.sort_by(|a, b| {
        a.target
            .is_inherit()
            .cmp(&b.target.is_inherit())
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            .then_with(|| a.variant_badge.cmp(&b.variant_badge))
            .then_with(|| a.route_key.cmp(&b.route_key))
    });
    out
}

fn find_custom_instances_plugin_id(live: &LiveMatrix) -> Option<String> {
    if let Some(cap) = live
        .provider_capabilities
        .iter()
        .find(|c| c.supports_custom_instances)
    {
        return Some(cap.plugin_id.clone());
    }
    if let Some(pid) = live
        .custom_provider_presets_plugin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(pid.to_string());
    }
    live.local_plugins.as_ref().and_then(|snap| {
        snap.installed
            .iter()
            .find(|pl| {
                (pl.active || pl.enabled)
                    && pl
                        .capabilities
                        .get("supports_custom_instances")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
            })
            .map(|pl| pl.id.clone())
    })
}

fn lookup_installed_or_catalog_brand(live: &LiveMatrix, plugin_id: &str) -> Option<String> {
    live.local_plugins
        .as_ref()
        .and_then(|l| l.installed.iter().find(|r| r.id == plugin_id))
        .and_then(|r| clean_brand_text(plugin_id, &r.name))
        .or_else(|| {
            live.remote_catalog
                .as_ref()
                .and_then(|c| c.catalog.iter().find(|r| r.entry.id == plugin_id))
                .and_then(|r| clean_brand_text(plugin_id, &r.entry.name))
        })
}

fn friendly_region_label(raw: &str) -> Option<&'static str> {
    match raw.trim().to_lowercase().as_str() {
        "cn" | "china" | "zh" | "zh-cn" | "domestic" | "mainland" | "国内" | "国内站" | "中国"
        | "中国大陆" => Some("国内站"),
        "global" | "intl" | "international" | "overseas" | "worldwide" | "io" | "国际"
        | "国际站" | "海外" | "海外站" => Some("国际站"),
        _ => None,
    }
}

fn friendly_plan_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    match trimmed.to_lowercase().as_str() {
        "" | "default" | "standard" => None,
        "payg" | "pay_as_you_go" | "pay-as-you-go" => Some("按量付费".into()),
        "coding" | "coding_plan" | "coding-plan" | "token_plan" | "token-plan" => {
            Some("编程套餐".into())
        }
        "subscription" | "sub" => Some("订阅套餐".into()),
        "free" => Some("免费额度".into()),
        _ if !is_raw_ascii_slug(trimmed)
            && strip_prefix_ci(trimmed, "provider-").is_none()
            && !trimmed.contains('/') =>
        {
            Some(trimmed.to_string())
        }
        _ => Some(humanize_provider_slug(trimmed)),
    }
}

fn item_region_label(item: &RawProviderMeta) -> Option<&'static str> {
    split_trailing_paren(&item.name)
        .1
        .and_then(friendly_region_label)
        .or_else(|| item.region.as_deref().and_then(friendly_region_label))
}

fn resolve_provider_brand_title(
    item: &RawProviderMeta,
    live: &LiveMatrix,
    variants: usize,
) -> String {
    if item.is_custom_endpoint {
        let clean = item.name.trim();
        if !clean.is_empty()
            && !is_raw_ascii_slug(clean)
            && strip_prefix_ci(clean, "provider-").is_none()
            && !clean.contains('/')
        {
            return clean.to_string();
        }
        return humanize_provider_slug(if clean.is_empty() {
            &item.provider_id
        } else {
            clean
        });
    }
    if let Some(b) = item
        .brand_label
        .as_deref()
        .and_then(|b| clean_brand_text(&item.plugin_id, b))
    {
        return b;
    }
    let (base, _) = split_trailing_paren(&item.name);
    let head = if variants > 1 {
        base.split_once(" · ").map_or(base, |(h, _)| h.trim())
    } else {
        base
    };
    clean_brand_text(&item.plugin_id, head)
        .or_else(|| clean_brand_text(&item.plugin_id, &item.plugin_name))
        .or_else(|| lookup_installed_or_catalog_brand(live, &item.plugin_id))
        .unwrap_or_else(|| humanize_provider_slug(&item.plugin_id))
}

fn resolve_provider_variant_badge(
    item: &RawProviderMeta,
    brand_title: &str,
    variants: usize,
    multi_region: bool,
) -> Option<String> {
    if item.is_custom_endpoint {
        return Some("自定义接口".into());
    }
    let (base, paren) = split_trailing_paren(&item.name);
    let paren_reg = paren.and_then(friendly_region_label);
    let meta_reg = item.region.as_deref().and_then(friendly_region_label);
    let region_part = paren_reg.or((variants > 1 && multi_region).then_some(meta_reg).flatten());

    let valid_detail = |s: &str| {
        !s.is_empty()
            && !s.eq_ignore_ascii_case(brand_title)
            && friendly_region_label(s).is_none()
            && strip_prefix_ci(s, "provider-").is_none()
            && !s.contains('/')
    };
    let mut detail = item
        .plan_label
        .as_deref()
        .map(str::trim)
        .filter(|s| valid_detail(s))
        .map(str::to_string);
    if detail.is_none() && paren_reg.is_none() {
        detail = paren.filter(|p| valid_detail(p)).map(str::to_string);
    }
    if detail.is_none() && variants > 1 {
        if let Some((_, after_dot)) = base.split_once(" · ") {
            detail = Some(after_dot.trim())
                .filter(|s| valid_detail(s))
                .map(str::to_string);
        } else if let Some(rest) = strip_prefix_ci(base, brand_title) {
            let t = rest
                .trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '·' | ':'))
                .trim();
            if !t.is_empty() {
                detail = friendly_region_label(t)
                    .map(str::to_string)
                    .or_else(|| Some(t.to_string()));
            }
        }
    }
    if detail.is_none() && variants > 1 {
        detail = item.plan.as_deref().and_then(friendly_plan_label);
    }

    match (region_part, detail) {
        (Some(reg), Some(det)) if !det.contains(reg) => Some(format!("{reg} · {det}")),
        (_, Some(det)) => Some(det),
        (Some(reg), None) => Some(reg.to_string()),
        (None, None) => None,
    }
}

fn plugin_stem(plugin_id: &str) -> &str {
    let t = plugin_id.trim();
    strip_prefix_ci(t, "provider-")
        .or_else(|| strip_prefix_ci(t, "provider_"))
        .unwrap_or(t)
}

fn derive_orphan_variant_badge(plugin_id: &str, provider_id: &str) -> Option<String> {
    let stem = plugin_stem(plugin_id);
    let prov = provider_id.trim();
    if prov.is_empty() || prov.eq_ignore_ascii_case(stem) {
        return None;
    }
    let suffix = strip_prefix_ci(prov, stem)
        .map(|s| s.trim_matches(['-', '_']))
        .filter(|s| !s.is_empty())
        .unwrap_or(prov);
    friendly_region_label(suffix)
        .map(str::to_string)
        .or_else(|| friendly_plan_label(suffix))
}

fn build_provider_search_index(
    title: &str,
    badge: Option<&str>,
    plugin_id: &str,
    provider_id: &str,
    aliases: &[String],
) -> String {
    let mut buf = title.to_lowercase();
    if let Some(b) = badge {
        buf.push(' ');
        buf.push_str(&b.to_lowercase());
    }
    buf.push(' ');
    buf.push_str(&plugin_stem(plugin_id).to_lowercase());
    buf.push(' ');
    buf.push_str(&provider_id.to_lowercase());
    for alias in aliases {
        buf.push(' ');
        buf.push_str(&alias.to_lowercase());
    }
    buf
}
