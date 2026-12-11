//! 模型页 86px `PageHead` 无状态子视图与状态装配。

use gpui_kit::component::input::InputState;
use gpui_kit::component::{IconName, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    SharedString, Styled, Window, div,
};

use crate::tokens::px_to_rems;
use crate::ui::components::{
    FilterInput, PageHead, PageHeadKv, SegmentItem, SegmentedUnderline, StatusTone, ZpButton,
};
use crate::ui::state::DesktopStore;

use super::ModelsView;
use super::list_row::COMPACT_VERNIER_VIEWPORT_THRESHOLD_PX;
use super::projection::{
    aggregate_key_counts_excluding, derive_global_strategy, has_any_rate_limited_key_excluding,
    register_test_target,
};
use super::quota::{aggregate_first_token_latency_ms, format_latency_compact};

#[derive(IntoElement)]
struct ModelsPageHead {
    healthy_keys: usize,
    total_keys: usize,
    readout_tone: StatusTone,
    latency_text: String,
    active_pools: usize,
    total_pools: usize,
    active_strategy: &'static str,
    adv_open: bool,
    custom_open: bool,
    nav_return_label: Option<String>,
    search_open: bool,
    search_slot_w: f32,
    filter_input: Entity<InputState>,
    store: Entity<DesktopStore>,
    view: Entity<ModelsView>,
}

impl RenderOnce for ModelsPageHead {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let store_back = self.store;
        let nav_back_btn = self.nav_return_label.map(|src| {
            register_test_target(
                div().id("models-nav-back-wrap").flex_shrink_0().child(
                    ZpButton::new("models-nav-back")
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

        let view_for_search = self.view.clone();
        let view_for_strategy = self.view.clone();
        let view_for_adv = self.view.clone();
        let view_for_custom = self.view;

        // 固定右对齐搜索槽位并置于策略分段左侧：展开/失焦时 0ms 切换、零 width 布局动画，
        // 右侧 `故障转移 | 均衡轮询` 坐标偏移严格为 0.0px（The Fixed Position Rule）。
        let search_control = h_flex()
            .w(px_to_rems(self.search_slot_w))
            .flex_shrink_0()
            .justify_end()
            .child(if self.search_open {
                div()
                    .w(px_to_rems(self.search_slot_w))
                    .flex_shrink_0()
                    .child(FilterInput::filter(
                        "models-filter-input",
                        &self.filter_input,
                    ))
                    .into_any_element()
            } else {
                ZpButton::new("models-search-toggle")
                    .icon_only()
                    .smooth_hover(true)
                    .icon(IconName::Search)
                    .tooltip("筛选供应商或模型（/）")
                    .on_click(move |_, window, cx| {
                        view_for_search.update(cx, |this, cx| {
                            this.expand_search(window, cx);
                        });
                    })
                    .into_any_element()
            });

        PageHead::new(self.healthy_keys.to_string())
            .readout_denominator(self.total_keys.to_string())
            .readout_unit("可用密钥")
            .readout_tone(self.readout_tone)
            .kv(PageHeadKv::new("首字延迟", self.latency_text))
            .kv(PageHeadKv::new(
                "在用供应商",
                format!("{} / {}", self.active_pools, self.total_pools),
            ))
            .when_some(nav_back_btn, |ph, btn| ph.control(btn))
            .control(search_control)
            .control(register_test_target(
                div().id("models-global-strategy").child(
                    SegmentedUnderline::new(
                        "models-global-strategy-segment",
                        vec![
                            SegmentItem::new("failover", "故障转移"),
                            SegmentItem::new("round_robin", "均衡轮询"),
                        ],
                        self.active_strategy,
                    )
                    .on_select(move |selected: &SharedString, _, cx| {
                        view_for_strategy.update(cx, |this, cx| {
                            this.apply_global_strategy(selected.as_ref(), cx);
                        });
                    }),
                ),
            ))
            .control(register_test_target(
                div().id("models-open-advanced-routing-wrap").child(
                    ZpButton::new("models-open-advanced-routing")
                        .small()
                        .ghost()
                        .icon(IconName::Settings2)
                        .selected(self.adv_open)
                        .label("高级路由")
                        .tooltip("配置虚拟路由别名、全局默认路由与上下文上限")
                        .on_click(move |_, window, cx| {
                            view_for_adv.update(cx, |this, cx| {
                                if this
                                    .store
                                    .read(cx)
                                    .model()
                                    .is_advanced_routing_drawer_open()
                                {
                                    this.close_drawer_direct(window, cx);
                                } else {
                                    this.open_advanced_routing(window, cx);
                                }
                            });
                        }),
                ),
            ))
            .control(register_test_target(
                div().id("models-add-custom-provider-wrap").child(
                    ZpButton::new("models-add-custom-provider")
                        .small()
                        .icon(IconName::Plus)
                        .selected(self.custom_open)
                        .label("添加自定义供应商")
                        .tooltip("添加 OpenAI / Anthropic / Gemini 兼容上游")
                        .on_click(move |_, window, cx| {
                            view_for_custom.update(cx, |this, cx| {
                                if this
                                    .store
                                    .read(cx)
                                    .model()
                                    .custom_provider_drawer()
                                    .is_some()
                                {
                                    this.close_drawer_direct(window, cx);
                                } else {
                                    this.open_add_custom_provider(window, cx);
                                }
                            });
                        }),
                ),
            ))
    }
}

impl ModelsView {
    pub(super) fn render_page_head(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let model = self.store.read(cx).model();
        let (healthy_keys, total_keys) = aggregate_key_counts_excluding(model, &self.removed_pools);
        let any_rate_limited = has_any_rate_limited_key_excluding(model, &self.removed_pools);
        let active_pools = model
            .active_pools()
            .into_iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .count();
        let total_pools = model
            .visible_model_pools()
            .into_iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .count();
        let latency_text = match aggregate_first_token_latency_ms(
            model,
            &self.probed_latencies,
            &self.removed_pools,
        ) {
            Some(ms) => format_latency_compact(ms),
            None => "—".to_string(),
        };
        let active_strategy = derive_global_strategy(model, &self.removed_pools);
        let adv_open = model.is_advanced_routing_drawer_open();
        let custom_open = model.custom_provider_drawer().is_some();
        let nav_return_label = model.nav_return_label().map(ToString::to_string);

        let readout_tone = if total_keys > 0 && healthy_keys == 0 {
            StatusTone::Err
        } else if any_rate_limited {
            StatusTone::Warn
        } else {
            StatusTone::Neutral
        };

        let search_open = self.is_search_expanded(cx);
        let viewport_w_px: f32 = window.viewport_size().width.into();
        let search_slot_w =
            if viewport_w_px > 0.0 && viewport_w_px < COMPACT_VERNIER_VIEWPORT_THRESHOLD_PX {
                124.0
            } else {
                140.0
            };

        ModelsPageHead {
            healthy_keys,
            total_keys,
            readout_tone,
            latency_text,
            active_pools,
            total_pools,
            active_strategy,
            adv_open,
            custom_open,
            nav_return_label,
            search_open,
            search_slot_w,
            filter_input: self.filter_input.clone(),
            store: self.store.clone(),
            view: cx.entity().clone(),
        }
    }
}
