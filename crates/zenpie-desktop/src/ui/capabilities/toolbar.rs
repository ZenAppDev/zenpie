//! 能力页顶栏（PageHead）、44px 行内导入条、导入反馈悬浮提示与空态。

use gpui_kit::component::input::Input;
use gpui_kit::component::{IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, div,
};

use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    FilterInput, OverflowTooltipText, PageHead, PageHeadKv, SegmentItem, SegmentedUnderline,
    StatusTone, ZpButton, ZpButtonVariant,
};
use crate::ui::shell::NavTab;
use crate::ui::state::IntakeTab;

use super::filters::CapabilityFilter;
use super::helpers::capability_assigned_counts;
use super::{CapabilitiesView, register_test_target};

impl CapabilitiesView {
    // ---------------------------------------------------------------- 1. PageHead (86px)

    pub(super) fn render_page_head(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.store.read(cx).model();
        let (assigned_count, total_count) = capability_assigned_counts(model);
        let (managed_agents, total_agents) = model.managed_agent_count();
        let nav_return_label = model.nav_return_label().map(ToString::to_string);

        let nav_back_btn = nav_return_label.map(|src| {
            let store_back = self.store.clone();
            register_test_target(
                div().id("cap-nav-back-wrap").flex_shrink_0().child(
                    ZpButton::new("cap-nav-back")
                        .ghost()
                        .small()
                        .icon(IconName::ArrowLeft)
                        .label(format!("返回{src}"))
                        .tooltip("返回跳转前页面（⌘[）")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_back.update(cx, |s, cx| {
                                let _ = s.navigate_back(cx);
                            });
                        }),
                ),
            )
        });

        let segments = vec![
            SegmentItem::new(CapabilityFilter::All.id(), CapabilityFilter::All.label()),
            SegmentItem::new(CapabilityFilter::Mcp.id(), CapabilityFilter::Mcp.label()),
            SegmentItem::new(
                CapabilityFilter::Search.id(),
                CapabilityFilter::Search.label(),
            ),
            SegmentItem::new(
                CapabilityFilter::Skills.id(),
                CapabilityFilter::Skills.label(),
            ),
            SegmentItem::new(
                CapabilityFilter::Rules.id(),
                CapabilityFilter::Rules.label(),
            ),
        ];

        let filter_segment =
            SegmentedUnderline::new("capabilities-category-filter", segments, self.filter.id())
                .on_select(cx.listener(|this, id: &SharedString, _, cx| {
                    this.set_filter(CapabilityFilter::from_id(id.as_ref()), cx);
                }));

        let filter_input = div()
            .w(px_to_rems(156.0))
            .flex_shrink_0()
            .child(FilterInput::filter(
                "capabilities-filter-input",
                &self.search_input,
            ));

        let search_config_btn = register_test_target(
            div()
                .id("capabilities-open-search-config-wrap")
                .flex_shrink_0()
                .child(
                    ZpButton::new("capabilities-open-search-config")
                        .ghost()
                        .small()
                        .icon(IconName::Settings2)
                        .label("配置搜索源")
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_search_drawer(cx);
                        })),
                ),
        );

        PageHead::new(format!("{assigned_count}"))
            .readout_denominator(format!("{total_count}"))
            .readout_unit("已启用")
            .kv(PageHeadKv::new(
                "接管的 Agent",
                format!("{managed_agents} / {total_agents}"),
            ))
            .when_some(nav_back_btn, |ph, btn| ph.control(btn))
            .control(filter_segment)
            .control(filter_input)
            .control(search_config_btn)
    }

    // ---------------------------------------------------------------- 2. 44px Borderless Inline Intake Bar

    pub(super) fn render_intake_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let intake_has_text = !self.intake_input.read(cx).value().trim().is_empty();
        let any_drawer_open = self.store.read(cx).model().has_any_right_drawer_open();
        let submit_variant = if intake_has_text && !any_drawer_open {
            ZpButtonVariant::Primary
        } else {
            ZpButtonVariant::Default
        };

        h_flex()
            .id("capabilities-intake-bar")
            .w_full()
            .h(tokens.height.topbar)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .gap(tokens.spacing.sm)
            .child(register_test_target(
                div()
                    .id("capabilities-intake-input-wrap")
                    .flex_1()
                    .min_w_0()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.control, &fonts)
                    .child(Input::new(&self.intake_input).xsmall().appearance(false)),
            ))
            .child(register_test_target(
                div()
                    .id("capabilities-intake-catalog-wrap")
                    .flex_shrink_0()
                    .child(
                        ZpButton::new("capabilities-intake-catalog-btn")
                            .ghost()
                            .small()
                            .icon(IconName::Globe)
                            .label("浏览官方目录")
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_catalog_drawer(IntakeTab::McpRegistry, cx);
                            })),
                    ),
            ))
            .child(register_test_target(
                div()
                    .id("capabilities-intake-submit-wrap")
                    .flex_shrink_0()
                    .child(
                        ZpButton::new("capabilities-intake-submit")
                            .with_variant(submit_variant)
                            .small()
                            .label("添加服务")
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.submit_intake(window, cx);
                            })),
                    ),
            ))
    }

    pub(super) fn render_intake_feedback_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let (msg, tone) = self.intake_feedback.as_ref()?;
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let dot_color = match tone {
            StatusTone::Err => Some(c.err),
            StatusTone::Warn => Some(c.warn),
            StatusTone::Live => Some(c.live),
            StatusTone::Neutral => None,
        };

        Some(register_test_target(
            h_flex()
                .id("capabilities-intake-feedback")
                .absolute()
                .top(tokens.height.page_head + tokens.height.topbar + tokens.spacing.xs)
                .right(tokens.spacing.xl)
                .max_w(px_to_rems(420.0))
                .h(tokens.height.control)
                .px(tokens.spacing.md)
                .rounded(tokens.radius.md)
                .bg(c.ink)
                .shadow(tokens.shadow.overlay_shadows())
                .items_center()
                .gap(tokens.spacing.sm)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.clear_intake_feedback(cx);
                }))
                .when_some(dot_color, |this, dc| {
                    this.child(
                        div()
                            .size(tokens.layout.status_dot_size)
                            .flex_shrink_0()
                            .rounded(tokens.radius.full)
                            .bg(dc),
                    )
                })
                .child(
                    OverflowTooltipText::new("capabilities-intake-feedback-text", msg.clone())
                        .role(tokens.typography.control)
                        .color(c.ink_inv)
                        .flex_1(),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(c.ink_inv.opacity(0.68))
                        .zp_text(tokens.typography.label, &fonts)
                        .child("关闭"),
                ),
        ))
    }

    pub(super) fn render_empty_state(
        &self,
        has_any_rows: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        if has_any_rows {
            let query = self.search_input.read(cx).value();
            let detail = if !query.trim().is_empty() {
                format!(
                    "在「{}」分类下未找到匹配「{}」的能力",
                    self.filter.label(),
                    query.trim()
                )
            } else {
                format!("「{}」分类下暂无能力条目", self.filter.label())
            };

            v_flex()
                .id("capabilities-empty-filtered")
                .flex_1()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xxl)
                .items_center()
                .justify_center()
                .gap(tokens.spacing.md)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_drawer_direct(window, cx);
                }))
                .child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.name, &fonts)
                        .child("没有匹配的能力"),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child(detail),
                )
                .child(
                    ZpButton::new("capabilities-clear-filter")
                        .label("清除筛选")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.clear_filters(window, cx);
                        })),
                )
        } else {
            let store_for_plugins = self.store.clone();
            v_flex()
                .id("capabilities-empty-catalog")
                .flex_1()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xxl)
                .items_center()
                .justify_center()
                .gap(tokens.spacing.md)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_drawer_direct(window, cx);
                }))
                .child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.name, &fonts)
                        .child("尚未配置任何能力"),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("新增能力默认不自动分配，可在上方粘贴配置或通过插件添加"),
                )
                .child(
                    ZpButton::new("capabilities-open-plugins")
                        .label("前往插件页")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_for_plugins.update(cx, |s, cx| {
                                s.set_active_tab(NavTab::Plugins, cx);
                            });
                        }),
                )
        }
    }
}
