use super::network::{
    build_agent_route_rows, clean_brand_text, humanize_provider_slug, is_raw_ascii_slug,
    split_trailing_paren, strip_prefix_ci,
};
use crate::ui::components::{
    ContainerDynExt, c, c_alpha, hairline_h, label, pointer_on_hover, section_heading,
    segmented_control, state_layer_hover, status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::models::catalog::{custom_instances_plugin_id, live_installed_plugins};
use crate::ui::state::LiveMatrix;
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::hub::provider_std_instances;
use desktop_model::pages::Status;
use desktop_model::tokens::{Palette, size, type_scale};
use std::collections::{BTreeMap, BTreeSet};
use zenpie_api::{NetworkScopeRoutesDto, ProxyProfileDto, ProxyTargetDto};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetworkRoutingTab {
    #[default]
    Scopes,
    Providers,
    Agents,
}

impl NetworkRoutingTab {
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Providers,
            2 => Self::Agents,
            _ => Self::Scopes,
        }
    }
}

struct ProviderRouteRow {
    route_key: String,
    title: String,
    variant_badge: Option<String>,
    search_index: String,
    target: ProxyTargetDto,
}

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

fn raw_meta(
    ids: (&str, &str, &str, &str),
    opts: (
        &Option<String>,
        &Option<String>,
        &Option<String>,
        &Option<String>,
    ),
    aliases: &[String],
    is_custom_endpoint: bool,
) -> RawProviderMeta {
    let (pl, pl_name, pv, name) = ids;
    let (brand, region, plan, plan_label) = opts;
    let (pl, pv) = (pl.trim(), pv.trim());
    RawProviderMeta {
        route_key: format!("{pl}/{pv}"),
        plugin_id: pl.into(),
        plugin_name: pl_name.into(),
        provider_id: pv.into(),
        name: name.into(),
        brand_label: brand.clone(),
        region: region.clone(),
        plan: plan.clone(),
        plan_label: plan_label.clone(),
        aliases: aliases.to_vec(),
        is_custom_endpoint,
    }
}

pub fn render_proxy_target_pills(
    ui: &mut Ui<'_>,
    p: &Palette,
    current: &ProxyTargetDto,
    proxies: &[ProxyProfileDto],
    allow_inherit: bool,
) -> Option<ProxyTargetDto> {
    let hover_bg = state_layer_hover(p, false);
    let mut picked = None;
    let mut options = Vec::with_capacity(proxies.len() + 4);
    if allow_inherit {
        options.push(("继承默认".into(), ProxyTargetDto::Inherit));
    }
    options.push(("跟随系统".into(), ProxyTargetDto::System));
    options.push(("直连".into(), ProxyTargetDto::Direct));
    for prof in proxies {
        let lbl = if prof.name.trim().is_empty() {
            prof.id.clone()
        } else {
            prof.name.trim().into()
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

    let wrap = options.len() > 5;
    let active_border = c_alpha(p.accent, if p.is_dark() { 0.55 } else { 0.40 });
    ui.row()
        .p(size::TRACK_PADDING)
        .gap(2.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(p.segment_track))
        .items_center()
        .when(allow_inherit, |r| r.justify_end())
        .when(wrap, |r| {
            r.flex_wrap().when(allow_inherit, |i| i.max_w(480.0))
        })
        .show(|ui| {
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
                    .show_with_response(|ui| {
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

struct RoutingCtx<'a> {
    live: &'a LiveMatrix,
    proxies: &'a [ProxyProfileDto],
    dirty: &'a mut bool,
    save_seq: &'a mut Option<u64>,
}

impl RoutingCtx<'_> {
    fn mark_dirty(&mut self) {
        *self.dirty = true;
        *self.save_seq = None;
    }
}

pub fn render_scope_and_entity_routing_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    read: (&LiveMatrix, &[ProxyProfileDto]),
    ui_state: (&mut NetworkRoutingTab, &mut String, &mut bool),
    routes: (
        &mut NetworkScopeRoutesDto,
        &mut BTreeMap<String, ProxyTargetDto>,
        &mut BTreeMap<String, ProxyTargetDto>,
    ),
    save_state: (&mut bool, &mut Option<u64>),
) {
    let (live, proxies) = read;
    let (routing_tab, provider_search, provider_only_custom) = ui_state;
    let (scopes, provider_routes, agent_routes) = routes;
    let (dirty, save_requested_at_seq) = save_state;
    let scope_n = [
        &scopes.ota_update,
        &scopes.git_sync,
        &scopes.plugin_registry,
        &scopes.mcp_and_tools,
    ]
    .into_iter()
    .filter(|t| !t.is_inherit())
    .count();
    let prov_n = provider_routes.values().filter(|t| !t.is_inherit()).count();
    let agent_n = agent_routes.values().filter(|t| !t.is_inherit()).count();
    if prov_n == 0 {
        *provider_only_custom = false;
    }
    let fmt_tab = |base: &str, n: usize| {
        if n > 0 {
            format!("{base} ({n})")
        } else {
            base.to_string()
        }
    };
    let tabs = [
        fmt_tab("系统功能", scope_n),
        fmt_tab("模型供应商", prov_n),
        fmt_tab("AI 工具", agent_n),
    ];
    let mut ctx = RoutingCtx {
        live,
        proxies,
        dirty,
        save_seq: save_requested_at_seq,
    };

    tonal_section(ui, p).p(20.0).gap(14.0).show(|ui| {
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
            .show(|ui| {
                let opts = [tabs[0].as_str(), tabs[1].as_str(), tabs[2].as_str()];
                if let Some(idx) = segmented_control(ui, p, &opts, routing_tab.index()) {
                    *routing_tab = NetworkRoutingTab::from_index(idx);
                }
                if *routing_tab == NetworkRoutingTab::Scopes
                    && scope_n > 0
                    && ui.button("全部恢复继承").ghost().clicked()
                {
                    *scopes = NetworkScopeRoutesDto::default();
                    ctx.mark_dirty();
                }
            });
        match *routing_tab {
            NetworkRoutingTab::Scopes => render_scopes_tab(ui, p, &mut ctx, scopes),
            NetworkRoutingTab::Providers => render_providers_tab(
                ui,
                p,
                &mut ctx,
                provider_search,
                provider_only_custom,
                prov_n,
                provider_routes,
            ),
            NetworkRoutingTab::Agents => render_agents_tab(ui, p, &mut ctx, agent_n, agent_routes),
        }
    });
}

#[inline(never)]
fn route_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    badge: Option<&str>,
    desc: Option<&str>,
    target: &ProxyTargetDto,
    proxies: &[ProxyProfileDto],
) -> Option<ProxyTargetDto> {
    let customized = !target.is_inherit();
    let fw = weight(if customized { 600 } else { 500 });
    let mut picked = None;
    hairline_h(ui, p);
    ui.row()
        .w_fill()
        .py(2.0)
        .items_center()
        .justify_between()
        .gap(16.0)
        .show(|ui| {
            ui.column().w_fill().min_w(0.0).gap(3.0).show(|ui| {
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .flex_wrap()
                    .items_center()
                    .gap(8.0)
                    .show(|ui| {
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
                if let Some(d) = desc {
                    label(ui, type_scale::CAPTION, p.text_secondary, d);
                }
            });
            picked = render_proxy_target_pills(ui, p, target, proxies, true);
        });
    picked
}

fn render_scopes_tab(
    ui: &mut Ui<'_>,
    p: &Palette,
    ctx: &mut RoutingCtx<'_>,
    scopes: &mut NetworkScopeRoutesDto,
) {
    let rows = [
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
    for (title, desc, slot) in rows {
        if let Some(next) = route_row(ui, p, title, None, Some(desc), slot, ctx.proxies) {
            *slot = next;
            ctx.mark_dirty();
        }
    }
}

fn render_providers_tab(
    ui: &mut Ui<'_>,
    p: &Palette,
    ctx: &mut RoutingCtx<'_>,
    search: &mut String,
    only_custom: &mut bool,
    overrides: usize,
    routes: &mut BTreeMap<String, ProxyTargetDto>,
) {
    let all_rows = build_provider_route_rows(ctx.live, routes);
    let mut clear_all = false;

    hairline_h(ui, p);
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(10.0)
        .show(|ui| {
            ui.row().w_fill().max_w(320.0).show(|ui| {
                ui.text_input(search)
                    .placeholder("搜索模型供应商…")
                    .icon(IconName::Search)
                    .clearable()
                    .w_fill();
            });
            ui.row().items_center().gap(8.0).show(|ui| {
                if overrides > 0 {
                    if render_filter_toggle_pill(ui, p, "仅看已自定义", *only_custom) {
                        *only_custom = !*only_custom;
                    }
                    if ui.button("全部恢复继承").ghost().clicked() {
                        clear_all = true;
                    }
                } else if !all_rows.is_empty() {
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        format!("共 {} 个供应商项目", all_rows.len()),
                    );
                }
            });
        });

    if clear_all {
        routes.clear();
        *only_custom = false;
        ctx.mark_dirty();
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

    let q = search.trim().to_lowercase();
    let visible: Vec<&ProviderRouteRow> = all_rows
        .iter()
        .filter(|r| {
            (!*only_custom || !r.target.is_inherit())
                && (q.is_empty() || r.search_index.contains(&q))
        })
        .collect();
    if visible.is_empty() {
        hairline_h(ui, p);
        ui.row()
            .w_fill()
            .py(6.0)
            .items_center()
            .justify_between()
            .gap(12.0)
            .show(|ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "没有找到匹配的模型供应商",
                );
                if (!q.is_empty() || *only_custom) && ui.button("清除筛选").ghost().clicked() {
                    search.clear();
                    *only_custom = false;
                }
            });
        return;
    }

    let mut updates = Vec::new();
    for row in visible {
        ui.key(("prov-proxy-route", row.route_key.as_str()), |ui| {
            if let Some(next) = route_row(
                ui,
                p,
                &row.title,
                row.variant_badge.as_deref(),
                None,
                &row.target,
                ctx.proxies,
            ) {
                updates.push((row.route_key.clone(), next));
            }
        });
    }
    if !updates.is_empty() {
        for (key, next) in updates {
            if next.is_inherit() {
                routes.remove(&key);
            } else {
                routes.insert(key, next);
            }
        }
        ctx.mark_dirty();
        if routes.values().all(ProxyTargetDto::is_inherit) {
            *only_custom = false;
        }
    }
}

fn render_agents_tab(
    ui: &mut Ui<'_>,
    p: &Palette,
    ctx: &mut RoutingCtx<'_>,
    overrides: usize,
    routes: &mut BTreeMap<String, ProxyTargetDto>,
) {
    let rows = build_agent_route_rows(ctx.live, routes);
    hairline_h(ui, p);
    let mut clear_all = false;
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(10.0)
        .show(|ui| {
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "优先级高于模型供应商：来自指定 AI 工具的请求优先按这里的代理线路发送",
            );
            if overrides > 0 && ui.button("全部恢复继承").ghost().clicked() {
                clear_all = true;
            }
        });
    if clear_all {
        routes.clear();
        ctx.mark_dirty();
        return;
    }
    if rows.is_empty() {
        hairline_h(ui, p);
        label(
            ui,
            type_scale::SUB,
            p.text_secondary,
            "暂未检测到已接入的 AI 工具；接入 Claude Code、Codex、OpenCode 等 AI 工具后，可在此按 AI 工具单独分流。",
        );
        return;
    }

    let mut updates = Vec::new();
    for row in rows {
        let key = row.route_key.clone();
        ui.key(("agent-proxy-route", key.as_str()), |ui| {
            if let Some(next) = route_row(ui, p, &row.title, None, None, &row.target, ctx.proxies) {
                updates.push((row.route_key, row.canonical_key, next));
            }
        });
    }
    if !updates.is_empty() {
        for (route_key, canon, next) in updates {
            routes.remove(&route_key);
            if !canon.is_empty() {
                routes.remove(&canon);
            }
            if !next.is_inherit() {
                routes.insert(if canon.is_empty() { route_key } else { canon }, next);
            }
        }
        ctx.mark_dirty();
    }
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
        .show_with_response(|ui| {
            if active {
                ui.icon(IconName::Check)
                    .size(12.0)
                    .text_color(c(p.accent_text));
            }
            label(ui, type_scale::CAPTION, fg, text).font_weight(weight(if active {
                600
            } else {
                500
            }));
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

fn build_provider_route_rows(
    live: &LiveMatrix,
    provider_routes: &BTreeMap<String, ProxyTargetDto>,
) -> Vec<ProviderRouteRow> {
    let mut seen = BTreeSet::new();
    let mut raw = Vec::new();
    let mut push = |item: RawProviderMeta| {
        if !item.plugin_id.is_empty()
            && !item.provider_id.is_empty()
            && seen.insert(item.route_key.clone())
        {
            raw.push(item);
        }
    };

    for c in &live.provider_capabilities {
        let is_custom = c.supports_custom_instances && c.kind.as_deref() == Some("custom");
        push(raw_meta(
            (&c.plugin_id, &c.plugin_name, &c.provider_id, &c.name),
            (&c.brand_label, &c.region, &c.plan, &c.plan_label),
            &c.aliases,
            is_custom,
        ));
    }
    for pr in &live.providers {
        push(raw_meta(
            (&pr.plugin_id, &pr.plugin_name, &pr.provider_id, &pr.name),
            (&pr.brand_label, &pr.region, &pr.plan, &pr.plan_label),
            &pr.aliases,
            pr.kind.as_deref() == Some("custom"),
        ));
    }
    if let Some(cpid) = custom_instances_plugin_id(
        &live.provider_capabilities,
        &live.providers,
        live_installed_plugins(live),
        &live.plugin_ui_cache,
        live.custom_provider_presets_plugin.as_deref(),
    ) {
        for inst in provider_std_instances(&live.provider_std_settings) {
            push(raw_meta(
                (&cpid, "自定义接口", &inst.id, &inst.label),
                (&None, &None, &None, &None),
                &[],
                true,
            ));
        }
    }

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut regions: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    for item in &raw {
        *counts.entry(item.plugin_id.clone()).or_default() += 1;
        if let Some(reg) = split_trailing_paren(&item.name)
            .1
            .and_then(friendly_region_label)
            .or_else(|| item.region.as_deref().and_then(friendly_region_label))
        {
            regions
                .entry(item.plugin_id.clone())
                .or_default()
                .insert(reg);
        }
    }

    let mut rows = Vec::with_capacity(raw.len());
    let mut brands: BTreeMap<String, String> = BTreeMap::new();
    for item in raw {
        let variants = counts.get(&item.plugin_id).copied().unwrap_or(1);
        let multi_region = regions.get(&item.plugin_id).is_some_and(|r| r.len() > 1);
        let title = resolve_brand_title(&item, live, variants);
        brands
            .entry(item.plugin_id.clone())
            .or_insert_with(|| title.clone());
        let badge = resolve_variant_badge(&item, &title, variants, multi_region);
        let target = provider_routes
            .get(&item.route_key)
            .cloned()
            .unwrap_or(ProxyTargetDto::Inherit);
        let search_index = search_idx(
            &title,
            badge.as_deref(),
            &item.plugin_id,
            &item.provider_id,
            &item.aliases,
        );
        rows.push((
            ProviderRouteRow {
                route_key: item.route_key,
                title,
                variant_badge: badge,
                search_index,
                target,
            },
            item.plugin_id,
            item.provider_id,
        ));
    }

    let mut sig_counts: BTreeMap<(String, Option<String>), usize> = BTreeMap::new();
    for (r, _, _) in &rows {
        *sig_counts
            .entry((r.title.to_lowercase(), r.variant_badge.clone()))
            .or_default() += 1;
    }
    for (r, pl, pr) in &mut rows {
        if sig_counts
            .get(&(r.title.to_lowercase(), r.variant_badge.clone()))
            .copied()
            .unwrap_or(0)
            > 1
        {
            let extra = orphan_badge(pl, pr).unwrap_or_else(|| "默认站点".into());
            r.variant_badge = match &r.variant_badge {
                Some(cur) if !cur.contains(&extra) => Some(format!("{cur} · {extra}")),
                None => Some(extra),
                cur => cur.clone(),
            };
            r.search_index = search_idx(&r.title, r.variant_badge.as_deref(), pl, pr, &[]);
        }
    }

    let mut out: Vec<ProviderRouteRow> = rows.into_iter().map(|(r, _, _)| r).collect();
    for (key, target) in provider_routes {
        if target.is_inherit() || seen.contains(key) {
            continue;
        }
        let (pl, opt_pr) = key
            .split_once('/')
            .map_or((key.trim(), None), |(a, b)| (a.trim(), Some(b.trim())));
        let title = brands
            .get(pl)
            .cloned()
            .or_else(|| lookup_brand(live, pl))
            .unwrap_or_else(|| humanize_provider_slug(pl));
        let badge = match opt_pr {
            Some(pv) => orphan_badge(pl, pv),
            None => out
                .iter()
                .any(|r| r.title.eq_ignore_ascii_case(&title))
                .then(|| "全部站点".into()),
        };
        out.push(ProviderRouteRow {
            route_key: key.clone(),
            search_index: search_idx(&title, badge.as_deref(), pl, opt_pr.unwrap_or(""), &[]),
            title,
            variant_badge: badge,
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

fn lookup_brand(live: &LiveMatrix, plugin_id: &str) -> Option<String> {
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
    let t = raw.trim();
    match t.to_lowercase().as_str() {
        "" | "default" | "standard" => None,
        "payg" | "pay_as_you_go" | "pay-as-you-go" => Some("按量付费".into()),
        "coding" | "coding_plan" | "coding-plan" | "token_plan" | "token-plan" => {
            Some("编程套餐".into())
        }
        "subscription" | "sub" => Some("订阅套餐".into()),
        "free" => Some("免费额度".into()),
        _ if !is_raw_ascii_slug(t)
            && strip_prefix_ci(t, "provider-").is_none()
            && !t.contains('/') =>
        {
            Some(t.into())
        }
        _ => Some(humanize_provider_slug(t)),
    }
}

fn resolve_brand_title(item: &RawProviderMeta, live: &LiveMatrix, variants: usize) -> String {
    if item.is_custom_endpoint {
        let s = item.name.trim();
        return if !s.is_empty()
            && !is_raw_ascii_slug(s)
            && strip_prefix_ci(s, "provider-").is_none()
            && !s.contains('/')
        {
            s.into()
        } else {
            humanize_provider_slug(if s.is_empty() { &item.provider_id } else { s })
        };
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
        .or_else(|| lookup_brand(live, &item.plugin_id))
        .unwrap_or_else(|| humanize_provider_slug(&item.plugin_id))
}

fn resolve_variant_badge(
    item: &RawProviderMeta,
    brand: &str,
    variants: usize,
    multi_region: bool,
) -> Option<String> {
    if item.is_custom_endpoint {
        return Some("自定义接口".into());
    }
    let (base, paren) = split_trailing_paren(&item.name);
    let paren_reg = paren.and_then(friendly_region_label);
    let region = paren_reg.or_else(|| {
        (variants > 1 && multi_region)
            .then(|| item.region.as_deref().and_then(friendly_region_label))
            .flatten()
    });
    let valid = |s: &str| {
        !s.is_empty()
            && !s.eq_ignore_ascii_case(brand)
            && friendly_region_label(s).is_none()
            && strip_prefix_ci(s, "provider-").is_none()
            && !s.contains('/')
    };
    let mut detail = item
        .plan_label
        .as_deref()
        .map(str::trim)
        .filter(|s| valid(s))
        .map(str::to_string)
        .or_else(|| {
            paren_reg
                .is_none()
                .then(|| paren.filter(|p| valid(p)).map(str::to_string))
                .flatten()
        });
    if detail.is_none() && variants > 1 {
        detail = if let Some((_, after)) = base.split_once(" · ") {
            Some(after.trim()).filter(|s| valid(s)).map(str::to_string)
        } else {
            strip_prefix_ci(base, brand)
                .map(|r| {
                    r.trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '·' | ':'))
                        .trim()
                })
                .filter(|t| !t.is_empty())
                .map(|t| friendly_region_label(t).map_or_else(|| t.to_string(), str::to_string))
        }
        .or_else(|| item.plan.as_deref().and_then(friendly_plan_label));
    }
    match (region, detail) {
        (Some(r), Some(d)) if !d.contains(r) => Some(format!("{r} · {d}")),
        (_, Some(d)) => Some(d),
        (Some(r), None) => Some(r.into()),
        (None, None) => None,
    }
}

fn plugin_stem(plugin_id: &str) -> &str {
    let t = plugin_id.trim();
    strip_prefix_ci(t, "provider-")
        .or_else(|| strip_prefix_ci(t, "provider_"))
        .unwrap_or(t)
}

fn orphan_badge(plugin_id: &str, provider_id: &str) -> Option<String> {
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

fn search_idx(
    title: &str,
    badge: Option<&str>,
    plugin_id: &str,
    provider_id: &str,
    aliases: &[String],
) -> String {
    let mut parts = vec![
        title.to_lowercase(),
        plugin_stem(plugin_id).to_lowercase(),
        provider_id.to_lowercase(),
    ];
    if let Some(b) = badge {
        parts.push(b.to_lowercase());
    }
    parts.extend(aliases.iter().map(|a| a.to_lowercase()));
    parts.join(" ")
}
