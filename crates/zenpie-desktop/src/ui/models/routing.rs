//! Flattened `路由与转发` (`PageId::Routing`) workspace:
//! - Eliminates the old `224px` 2nd-level left sub-navigation rail
//! - Top spring `themed_segmented_tab_bar`:
//!   `自动备用路线` | `上下文与思考深度` | `接口格式兼容 (4×4)` | conditional `请求处理顺序`

use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::{MiddlewareErrorPolicy, PipelineSurface};

use super::catalog::effective_provider_capabilities;
use super::route_catalog::effective_router_config;
use super::{ModelsUiGlobal, RoutingSection, select_routing_section};
use crate::pages::Status;
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, page_header_bar, scroll_column, section_heading, status_color, text, tonal_section,
    weight,
};
use crate::ui::motion::{state_layer_hover, themed_segmented_tab_bar};
use crate::ui::state::{LiveMatrix, pipeline_status_to_config};

fn resolve_routing_section(selected: RoutingSection, has_middlewares: bool) -> RoutingSection {
    if selected == RoutingSection::Pipeline && !has_middlewares {
        RoutingSection::Routes
    } else {
        selected
    }
}

impl ShellView {
    pub(super) fn live_routing_page(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let caps = effective_provider_capabilities(live);
        let router_cfg = effective_router_config(&live.router_config, &live.router_settings);
        let has_middlewares = !live.pipeline.middlewares.is_empty();
        let saved_section = cx
            .try_global::<ModelsUiGlobal>()
            .map(|g| g.selected_routing_section)
            .unwrap_or_default();
        let active_section = resolve_routing_section(saved_section, has_middlewares);

        let mut sections: Vec<(RoutingSection, &'static str)> = vec![
            (RoutingSection::Routes, "自动备用路线"),
            (RoutingSection::ModelPolicy, "上下文与思考深度"),
            (RoutingSection::Protocol, "接口格式兼容 (4×4)"),
        ];
        if has_middlewares {
            sections.push((RoutingSection::Pipeline, "请求处理顺序"));
        }

        let selected_idx = sections
            .iter()
            .position(|(sec, _)| *sec == active_section)
            .unwrap_or(0);
        let labels: Vec<&'static str> = sections.iter().map(|(_, l)| *l).collect();
        let sec_order: Vec<RoutingSection> = sections.iter().map(|(s, _)| *s).collect();
        let shell_weak = cx.entity().downgrade();
        let top_tabs = themed_segmented_tab_bar(
            "routing-top-segmented-tabs",
            labels,
            selected_idx,
            false,
            p,
            move |&idx, _window, cx| {
                if let Some(&chosen) = sec_order.get(idx) {
                    select_routing_section(chosen, cx);
                    if let Some(shell) = shell_weak.upgrade() {
                        shell.update(cx, |_, cx| cx.notify());
                    }
                }
            },
        );

        let header = page_header_bar(
            p,
            "路由与转发",
            Some(
                "设置主模型限流或故障时的自动备用路线、各 AI 工具上下文上限与思考深度，以及 4×4 接口格式互转"
                    .into(),
            ),
            None,
        );

        let body_el: AnyElement = match active_section {
            RoutingSection::Routes => self
                .route_editor_panel(live, &caps, &router_cfg, cx)
                .into_any_element(),
            RoutingSection::ModelPolicy => self.model_policy_panel(live, cx).into_any_element(),
            RoutingSection::Protocol => self
                .protocol_translation_section(live, cx)
                .into_any_element(),
            RoutingSection::Pipeline => self.middleware_order_section(live, cx).into_any_element(),
        };

        let scroll = scroll_column(SharedString::from(format!(
            "live-routing-scroll-{}",
            active_section.as_key()
        )))
        .flex_1()
        .min_h_0()
        .w_full()
        .child(
            div()
                .w_full()
                .max_w(px(960.))
                .pb(px(24.))
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(body_el),
        );

        self.padded()
            .debug_selector(|| "routing-page-workspace".to_string())
            .gap(px(14.))
            .child(header)
            .child(div().flex().items_center().child(top_tabs))
            .child(scroll)
            .into_any_element()
    }

    fn middleware_order_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let total = live.pipeline.middlewares.len();
        let mut rows_box = tonal_section(p).overflow_hidden();

        for (idx, mw) in live.pipeline.middlewares.iter().enumerate() {
            let st = if !mw.active || !mw.enabled {
                Status::Idle
            } else if mw.error_count > 0 {
                Status::Warn
            } else {
                Status::Ok
            };
            let has_inf = mw.surfaces.contains(&PipelineSurface::Inference);
            let has_mcp = mw.surfaces.contains(&PipelineSurface::Mcp);
            let surface_mode = match (has_inf, has_mcp) {
                (true, true) => 0usize,
                (true, false) => 1usize,
                (false, true) => 2usize,
                (false, false) => 3usize,
            };
            let fail_closed = matches!(mw.on_error, MiddlewareErrorPolicy::FailClosed);

            let mut order_controls = div().flex_none().flex().items_center().gap(px(6.));
            if idx > 0 {
                order_controls = order_controls.child(
                    Button::new(SharedString::from(format!("mw-up-{}", mw.plugin_id)))
                        .label("上移")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if idx < cfg.middlewares.len() && idx > 0 {
                                    cfg.middlewares.swap(idx - 1, idx);
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );
            }
            if idx + 1 < total {
                order_controls = order_controls.child(
                    Button::new(SharedString::from(format!("mw-down-{}", mw.plugin_id)))
                        .label("下移")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if idx + 1 < cfg.middlewares.len() {
                                    cfg.middlewares.swap(idx, idx + 1);
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );
            }
            order_controls = order_controls.child(
                Switch::new(SharedString::from(format!("mw-switch-{}", mw.plugin_id)))
                    .checked(mw.enabled)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &this.live {
                            let mut cfg = pipeline_status_to_config(&live.pipeline);
                            if let Some(item) = cfg.middlewares.get_mut(idx) {
                                item.enabled = *checked;
                                let _ = live.tx.send(Command::SavePipeline(cfg));
                            }
                        }
                        cx.notify();
                    })),
            );

            let surface_options: [(usize, &str, Vec<PipelineSurface>); 3] = [
                (
                    0,
                    "全部",
                    vec![PipelineSurface::Inference, PipelineSurface::Mcp],
                ),
                (1, "仅模型", vec![PipelineSurface::Inference]),
                (2, "仅工具", vec![PipelineSurface::Mcp]),
            ];
            let mut surface_seg = div()
                .flex()
                .items_center()
                .p(px(2.))
                .gap(px(2.))
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .bg(c(p.surface_container_high));
            for (opt_idx, label, surfaces) in surface_options {
                let active = surface_mode == opt_idx;
                let surfaces_for_click = surfaces.clone();
                surface_seg = surface_seg.child(
                    div()
                        .id(SharedString::from(format!(
                            "mw-surface-{}-{opt_idx}",
                            mw.plugin_id
                        )))
                        .h(px(24.))
                        .px(px(9.))
                        .rounded(px(size::COMPACT_CONTROL_RADIUS))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .when(active, |d| d.bg(c(p.primary_container)))
                        .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .child(
                            text(
                                type_scale::SUB,
                                if active {
                                    p.on_primary_container
                                } else {
                                    p.text_secondary
                                },
                                label,
                            )
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if let Some(item) = cfg.middlewares.get_mut(idx) {
                                    item.surfaces = surfaces_for_click.clone();
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );
            }

            let error_options: [(bool, &str, MiddlewareErrorPolicy); 2] = [
                (false, "继续放行", MiddlewareErrorPolicy::FailOpen),
                (true, "拦截报错", MiddlewareErrorPolicy::FailClosed),
            ];
            let mut error_seg = div()
                .flex()
                .items_center()
                .p(px(2.))
                .gap(px(2.))
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .bg(c(p.surface_container_high));
            for (is_closed, label, policy) in error_options {
                let active = fail_closed == is_closed;
                error_seg = error_seg.child(
                    div()
                        .id(SharedString::from(format!(
                            "mw-policy-{}-{}",
                            mw.plugin_id,
                            if is_closed { "closed" } else { "open" }
                        )))
                        .h(px(24.))
                        .px(px(9.))
                        .rounded(px(size::COMPACT_CONTROL_RADIUS))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .when(active, |d| d.bg(c(p.primary_container)))
                        .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .child(
                            text(
                                type_scale::SUB,
                                if active {
                                    p.on_primary_container
                                } else {
                                    p.text_secondary
                                },
                                label,
                            )
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if let Some(item) = cfg.middlewares.get_mut(idx) {
                                    item.on_error = policy;
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );
            }

            let policy_bar = div()
                .pl(px(24.))
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(16.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(text(type_scale::SUB, p.text_secondary, "生效范围："))
                        .child(surface_seg),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(text(type_scale::SUB, p.text_secondary, "出错时："))
                        .child(error_seg),
                );

            let stats_line = if mw.error_count > 0 {
                format!(
                    "已处理 {} 次 · 出错 {} 次",
                    mw.requests_processed, mw.error_count
                )
            } else if mw.requests_processed == 0 {
                "已处理 0 次（仅统计真实网关请求，插件内试跑不计入）".to_string()
            } else {
                format!("已处理 {} 次", mw.requests_processed)
            };

            rows_box = rows_box.child(
                div()
                    .px(px(16.))
                    .py(px(12.))
                    .when(idx > 0, |d| d.border_t_1().border_color(c(p.hairline)))
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        text(
                                            type_scale::SUB,
                                            p.text_tertiary,
                                            format!("{}", idx + 1),
                                        )
                                        .font_weight(weight(600)),
                                    )
                                    .child(dot(p, st))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(1.))
                                            .child(
                                                text(
                                                    type_scale::BODY,
                                                    p.text_primary,
                                                    mw.plugin_id.clone(),
                                                )
                                                .font_weight(weight(500)),
                                            )
                                            .child(text(
                                                type_scale::SUB,
                                                if mw.error_count > 0 {
                                                    status_color(p, Status::Warn)
                                                } else {
                                                    p.text_secondary
                                                },
                                                stats_line,
                                            )),
                                    ),
                            )
                            .child(order_controls),
                    )
                    .child(policy_bar),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(section_heading(
                p,
                IconName::Settings2,
                format!("请求处理顺序（{total}）"),
                Some(
                    Button::new("mw-goto-plugins")
                        .label("在插件管理中查看处理插件")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_plugins(
                                PluginSection::Installed,
                                PluginCategory::Middleware,
                                cx,
                            );
                        }))
                        .into_any_element(),
                ),
            ))
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                "请求会按从上到下的顺序依次经过已启用的请求处理插件（例如隐私脱敏、审计记录等）。仅统计真实经过本地网关的请求（插件内模拟试跑不计入）；本机服务重启后计数从 0 开始。",
            ))
            .child(rows_box)
    }
}
