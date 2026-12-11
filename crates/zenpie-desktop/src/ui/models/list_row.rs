//! 虚拟化 6 列 `56px` 供应商密钥池列表与无状态行子视图（`PoolListRow`）。

use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Entity, InteractiveElement as _, IntoElement, ListSizingBehavior, MouseButton,
    ParentElement as _, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled, Window,
    div, px, uniform_list,
};
use zenpie_api::PoolStatus;

use crate::icons::provider_icon_path;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    AgentChip, AgentStrip, KeySegmentState, ListRow, MeterSegments, OverflowTooltipText,
    VernierScaleView, VernierTone, ZpButton,
};
use crate::ui::state::DesktopStore;

use super::ModelsView;
use super::projection::{
    filter_visible_pools, ordered_keys_and_segments, pool_host, pool_interactive_agent_chips,
    pool_models_preview_for_budget, register_test_target,
};
use super::quota::{
    PoolQuotaDisplay, blend_event_lit_color, derive_pool_quota, format_latency_compact,
    pool_latency_ms,
};

/// 列表行大号计量竖条单行最大段数，防止 16 把 Key 极限场景挤偏右侧列。
const MAX_VISIBLE_METER_SEGMENTS: usize = 8;

/// 游标刻度尺标准刻度数（与 `DESIGN.md` 与 HTML Demo 对齐）。
pub(super) const QUOTA_VERNIER_TICKS: usize = 20;

/// 窄视口（`< 1040px`）游标刻度尺紧凑刻度数，为右侧精确读数保留充裕水平余量。
pub(super) const QUOTA_VERNIER_COMPACT_TICKS: usize = 16;

/// 窄视口切换紧凑游标刻度的阈值（像素）。
pub(super) const COMPACT_VERNIER_VIEWPORT_THRESHOLD_PX: f32 = 1040.0;

/// 模型预览列降级为 `"{n} 模型"` 紧凑计数的宽度阈值（像素）。
const MODELS_COL_COMPACT_THRESHOLD_PX: f32 = 96.0;

/// `ListRow` 固定壳体开销：左右 `24px` 边距 + `17px` 图标 + `16px` 间距 + `220px` 名称列 + `16px` 间距 + `16px` 行尾间距。
const LIST_ROW_FIXED_OVERHEAD_PX: f32 = 48.0 + 17.0 + 16.0 + 220.0 + 16.0 + 16.0;

/// 列表行各列固定宽度与间距预算（像素），确保 `960px` 最小窗口总行宽 `<= 960px` 零裁切。
const METER_COL_WIDTH_PX: f32 = 152.0;
const AGENTS_COL_WIDTH_PX: f32 = 108.0;
const QUOTA_COL_WIDTH_PX: f32 = 148.0;
const QUOTA_COL_WIDE_WIDTH_PX: f32 = 160.0;
const LATENCY_COL_WIDTH_PX: f32 = 60.0;
const CHEVRON_COL_WIDTH_PX: f32 = 16.0;
const ROW_COL_GAP_PX: f32 = 12.0;
const ROW_RIGHT_SAFETY_MARGIN_PX: f32 = 4.0;

/// 列表行响应式列宽预算（`960px` 零裁切、`1400px` 铺满，永不截断精确数字）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PoolRowColumnBudget {
    pub meter_col_px: f32,
    pub agents_col_px: f32,
    pub max_agent_chips: usize,
    pub quota_col_px: f32,
    pub latency_col_px: f32,
    pub models_col_px: f32,
    pub vernier_ticks: usize,
    pub vernier_major_every: usize,
    pub compact_models_count: bool,
}

impl PoolRowColumnBudget {
    /// 根据当前视口宽度计算列表行各列预算。
    pub(crate) fn for_viewport(viewport_w_px: f32) -> Self {
        let (vernier_ticks, vernier_major_every, quota_col_px) =
            if viewport_w_px < COMPACT_VERNIER_VIEWPORT_THRESHOLD_PX {
                (QUOTA_VERNIER_COMPACT_TICKS, 4, QUOTA_COL_WIDTH_PX)
            } else {
                (QUOTA_VERNIER_TICKS, 5, QUOTA_COL_WIDE_WIDTH_PX)
            };
        let (max_agent_chips, agents_col_px) = if viewport_w_px >= 1320.0 {
            (7, 182.0)
        } else if viewport_w_px >= 1120.0 {
            (6, 156.0)
        } else {
            (4, AGENTS_COL_WIDTH_PX)
        };
        let fixed_without_models = LIST_ROW_FIXED_OVERHEAD_PX
            + METER_COL_WIDTH_PX
            + ROW_COL_GAP_PX
            + agents_col_px
            + ROW_COL_GAP_PX
            + quota_col_px
            + LATENCY_COL_WIDTH_PX
            + ROW_COL_GAP_PX
            + ROW_COL_GAP_PX
            + CHEVRON_COL_WIDTH_PX;
        let models_col_px =
            (viewport_w_px - fixed_without_models - ROW_RIGHT_SAFETY_MARGIN_PX).clamp(64.0, 440.0);
        Self {
            meter_col_px: METER_COL_WIDTH_PX,
            agents_col_px,
            max_agent_chips,
            quota_col_px,
            latency_col_px: LATENCY_COL_WIDTH_PX,
            models_col_px,
            vernier_ticks,
            vernier_major_every,
            compact_models_count: models_col_px < MODELS_COL_COMPACT_THRESHOLD_PX,
        }
    }

    /// 计算该预算下整行实际占用宽度（像素，含 `ListRow` 左右 `24px` 边距与全部列间距）。
    #[cfg(test)]
    pub(crate) fn total_row_width_px(&self) -> f32 {
        LIST_ROW_FIXED_OVERHEAD_PX
            + self.meter_col_px
            + ROW_COL_GAP_PX
            + self.agents_col_px
            + ROW_COL_GAP_PX
            + self.quota_col_px
            + self.latency_col_px
            + ROW_COL_GAP_PX
            + self.models_col_px
            + ROW_COL_GAP_PX
            + CHEVRON_COL_WIDTH_PX
    }
}

/// 单行配额列的预计算渲染载荷。
enum PoolRowQuotaView {
    Ok {
        animated_norm: f32,
        animated_readout: String,
        is_low: bool,
        is_over_limit: bool,
        quota_tip: SharedString,
        quota_lit: f32,
    },
    Unsupported,
    Unconfigured,
    Error,
    Missing,
}

/// 纯无状态 6 列 `56px` 供应商行子视图。
#[derive(IntoElement)]
struct PoolListRow {
    pool_id: String,
    label: String,
    host: String,
    is_used: bool,
    is_selected: bool,
    budget: PoolRowColumnBudget,
    visible_segments: Vec<KeySegmentState>,
    overflow_keys: usize,
    avail_keys: usize,
    total_keys: usize,
    rate_limited_count: usize,
    error_count: usize,
    interactive_chips: Vec<AgentChip>,
    quota_view: PoolRowQuotaView,
    latency_text: String,
    latency_lit: f32,
    models_preview_text: String,
    models_tip: Option<String>,
    store: Entity<DesktopStore>,
    view: Entity<ModelsView>,
}

impl RenderOnce for PoolListRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let reduced_motion = cx.reduce_motion();
        let pool_id = self.pool_id;
        let budget = self.budget;

        let has_rate_limit = self.rate_limited_count > 0;
        let has_error = self.error_count > 0;
        let meter_summary = format!("{}/{}", self.avail_keys, self.total_keys);
        let meter_summary_color = if has_error {
            c.err_fg
        } else if has_rate_limit {
            c.warn_fg
        } else {
            c.ink_2
        };
        let meter_status_tip: Option<SharedString> = if has_error && has_rate_limit {
            Some(SharedString::from(format!(
                "{}/{} 可用，{} 把异常，{} 把 429 限流",
                self.avail_keys, self.total_keys, self.error_count, self.rate_limited_count
            )))
        } else if has_error {
            Some(SharedString::from(format!(
                "{}/{} 可用，{} 把密钥异常",
                self.avail_keys, self.total_keys, self.error_count
            )))
        } else if has_rate_limit {
            Some(SharedString::from(format!(
                "{}/{} 可用，{} 把 429 限流",
                self.avail_keys, self.total_keys, self.rate_limited_count
            )))
        } else {
            None
        };
        let meter_dot_color = if has_error { c.err } else { c.warn };

        // Column 2：固定宽度大号 8×16px MeterSegments + 永不截断的 avail/total 读数 + 固定槽状态点
        let meter_col = h_flex()
            .id(SharedString::from(format!("models-meter-col-{pool_id}")))
            .w(px_to_rems(budget.meter_col_px))
            .flex_shrink_0()
            .items_center()
            .gap(tokens.spacing.xs)
            .when_some(meter_status_tip, |this, tip| {
                this.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .child(
                MeterSegments::new(
                    SharedString::from(format!("models-meter-{pool_id}")),
                    self.visible_segments,
                )
                .large(),
            )
            .when(self.overflow_keys > 0, |this| {
                let overflow_tip = SharedString::from(format!(
                    "共 {} 把密钥，点击展开抽屉管理全部密钥",
                    self.total_keys
                ));
                this.child(
                    div()
                        .id(SharedString::from(format!(
                            "models-keys-overflow-{pool_id}"
                        )))
                        .flex_shrink_0()
                        .px(px(3.0))
                        .rounded(tokens.radius.sm)
                        .hover(move |s| s.bg(c.hover))
                        .whitespace_nowrap()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.mono, &fonts)
                        .zp_tabular_nums()
                        .tooltip(move |window, cx| {
                            Tooltip::new(overflow_tip.clone()).build(window, cx)
                        })
                        .child(format!("+{}", self.overflow_keys)),
                )
            })
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(meter_summary_color)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(meter_summary),
            )
            // 固定占位 5px 状态圆点（仅异常/限流时显形，零行内文字追加与零位移）
            .child(
                div()
                    .size(tokens.layout.status_dot_size)
                    .flex_shrink_0()
                    .rounded(tokens.radius.full)
                    .bg(meter_dot_color)
                    .opacity(if has_error || has_rate_limit {
                        1.0
                    } else {
                        0.0
                    }),
            );

        // Column 3：可交互无框单色 SVG AgentStrip
        let store_for_strip = self.store;
        let pool_id_for_strip = pool_id.clone();
        let agents_col = h_flex()
            .w(px_to_rems(budget.agents_col_px))
            .flex_shrink_0()
            .items_center()
            .gap(tokens.spacing.xs)
            .map(|this| {
                if self.interactive_chips.is_empty() {
                    this.child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("—"),
                    )
                } else {
                    // 阻止点击 Agent 芯片或 `+N` 弹层时冒泡触发整行 ListRow 打开/关闭抽屉
                    let strip_wrap = div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            AgentStrip::new(
                                SharedString::from(format!("models-agents-{pool_id}")),
                                self.interactive_chips,
                            )
                            .max_visible(budget.max_agent_chips)
                            .on_toggle(
                                move |agent_id: &SharedString, _, cx| {
                                    store_for_strip.update(cx, |s, cx| {
                                        s.assign_pool_primary_model_to_agent(
                                            &pool_id_for_strip,
                                            agent_id.as_ref(),
                                            cx,
                                        );
                                    });
                                },
                            ),
                        );
                    this.child(strip_wrap)
                }
            });

        // Column 4：居中对称 VernierScaleView（窄窗自动收紧至 16 格）+ 永不截断的配额读数
        let quota_col = match self.quota_view {
            PoolRowQuotaView::Ok {
                animated_norm,
                animated_readout,
                is_low,
                is_over_limit,
                quota_tip,
                quota_lit,
            } => {
                let base_color = if is_over_limit { c.err_fg } else { c.ink_3 };
                let readout_color = blend_event_lit_color(
                    base_color,
                    c.live_fg,
                    quota_lit,
                    &tokens.motion,
                    reduced_motion,
                );
                h_flex()
                    .id(SharedString::from(format!("models-quota-col-{pool_id}")))
                    .w(px_to_rems(budget.quota_col_px))
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .tooltip(move |window, cx| Tooltip::new(quota_tip.clone()).build(window, cx))
                    .child(
                        VernierScaleView::new(
                            SharedString::from(format!("models-vernier-{pool_id}")),
                            animated_norm,
                        )
                        .tick_count(budget.vernier_ticks)
                        .major_every(budget.vernier_major_every)
                        .tone(if is_low {
                            VernierTone::Warn
                        } else {
                            VernierTone::Quota
                        }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_color(readout_color)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(animated_readout),
                    )
                    .into_any_element()
            }
            PoolRowQuotaView::Unsupported => div()
                .w(px_to_rems(budget.quota_col_px))
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("不支持查询")
                .into_any_element(),
            PoolRowQuotaView::Unconfigured => div()
                .w(px_to_rems(budget.quota_col_px))
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("未配置配额")
                .into_any_element(),
            PoolRowQuotaView::Error => div()
                .w(px_to_rems(budget.quota_col_px))
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.err_fg)
                .zp_text(tokens.typography.label, &fonts)
                .child("查询失败")
                .into_any_element(),
            PoolRowQuotaView::Missing => div()
                .w(px_to_rems(budget.quota_col_px))
                .flex_shrink_0()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("—")
                .into_any_element(),
        };

        let middle = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(tokens.spacing.md)
            .child(meter_col)
            .child(agents_col)
            .child(quota_col);

        // Column 5 & 6（行尾）：紧凑延迟读数（永不截断）+ 去噪模型预览（<96px 降级为 "{n} 模型"）+ 悬停微弱箭头
        let latency_color = blend_event_lit_color(
            c.ink_2,
            c.live_fg,
            self.latency_lit,
            &tokens.motion,
            reduced_motion,
        );
        let mut models_preview_el = OverflowTooltipText::new(
            SharedString::from(format!("models-preview-{pool_id}")),
            self.models_preview_text,
        )
        .role(if budget.compact_models_count {
            tokens.typography.label
        } else {
            tokens.typography.mono
        })
        .color(c.ink_3)
        .tabular_nums(budget.compact_models_count)
        .available_width_hint(px(budget.models_col_px))
        .w(px_to_rems(budget.models_col_px))
        .flex_shrink_0();
        if let Some(tip) = self.models_tip {
            models_preview_el = models_preview_el.full_text(tip);
        }

        let trailing = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(tokens.spacing.md)
            .child(
                div()
                    .w(px_to_rems(budget.latency_col_px))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_right()
                    .text_color(latency_color)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(self.latency_text),
            )
            .child(models_preview_el)
            .child(
                div()
                    .w(px_to_rems(CHEVRON_COL_WIDTH_PX))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .opacity(if self.is_selected { 1.0 } else { 0.0 })
                    .group_hover("row", |s| s.opacity(1.0))
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size(px_to_rems(13.0))
                            .text_color(c.ink_3),
                    ),
            );

        let click_pool_id = pool_id.clone();
        let view_for_click = self.view;
        let row_test_id = SharedString::from(format!("models-row-{pool_id}"));
        let list_row = ListRow::new(
            SharedString::from(format!("models-list-row-{pool_id}")),
            self.label,
        )
        .leading_icon_path(provider_icon_path(&pool_id))
        .subtitle(self.host)
        .selected(self.is_selected)
        .unused(!self.is_used)
        .show_unused_tag(!self.is_used)
        .middle(middle)
        .trailing(trailing)
        .on_click(move |_, window, cx| {
            view_for_click.update(cx, |this, cx| {
                this.click_pool_row(&click_pool_id, window, cx);
            });
        });

        register_test_target(
            div()
                .id(row_test_id)
                .w_full()
                .h(tokens.height.list_row)
                .child(list_row),
        )
    }
}

impl ModelsView {
    pub(super) fn render_pool_list(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let query = self.filter_input.read(cx).value();
        let (total_pools, mut filtered) = {
            let model = self.store.read(cx).model();
            let total = model
                .visible_model_pools()
                .into_iter()
                .filter(|p| !self.removed_pools.contains(&p.pool))
                .count();
            let list: Vec<PoolStatus> = filter_visible_pools(model, query.as_ref())
                .into_iter()
                .filter(|p| !self.removed_pools.contains(&p.pool))
                .collect();
            (total, list)
        };
        {
            let model = self.store.read(cx).model().clone();
            let mut pool_ids: Vec<String> = filtered.iter().map(|p| p.pool.clone()).collect();
            pool_ids.sort();
            let sig = (query.trim().to_lowercase(), pool_ids);
            if self.frozen_pool_sig != sig {
                filtered.sort_by_key(|p| {
                    if model.is_pool_used(&p.pool) {
                        0u8
                    } else if !p.keys.is_empty() {
                        1u8
                    } else {
                        2u8
                    }
                });
                self.frozen_pool_order = filtered.iter().map(|p| p.pool.clone()).collect();
                self.frozen_pool_sig = sig;
            } else {
                let pos: BTreeMap<&str, usize> = self
                    .frozen_pool_order
                    .iter()
                    .enumerate()
                    .map(|(ix, id)| (id.as_str(), ix))
                    .collect();
                filtered.sort_by_key(|p| pos.get(p.pool.as_str()).copied().unwrap_or(usize::MAX));
            }
        }

        // 空状态分支：遵循 Interaction Convention #5（说明原因并给出出路）
        if filtered.is_empty() {
            let trimmed = query.trim().to_string();
            let store_for_refresh = self.store.clone();
            return v_flex()
                .id("models-list-empty")
                .size_full()
                .bg(c.bench)
                .items_center()
                .justify_center()
                .gap(tokens.spacing.md)
                .px(tokens.spacing.xl)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child(if total_pools == 0 {
                            SharedString::from("尚未添加任何供应商")
                        } else {
                            SharedString::from(format!("没有匹配“{trimmed}”的供应商或模型"))
                        }),
                )
                .child(if total_pools == 0 {
                    register_test_target(
                        div().id("models-empty-refresh-wrap").child(
                            ZpButton::new("models-empty-refresh")
                                .label("刷新目录")
                                .on_click(move |_, _, cx| {
                                    store_for_refresh.update(cx, |s, cx| {
                                        s.refresh_provider_models(None, None, true, cx);
                                    });
                                }),
                        ),
                    )
                    .into_any_element()
                } else {
                    register_test_target(
                        div().id("models-clear-filter-wrap").child(
                            ZpButton::new("models-clear-filter")
                                .label("清除筛选")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.clear_filter(window, cx);
                                })),
                        ),
                    )
                    .into_any_element()
                })
                .into_any_element();
        }

        // 计算所有行共享的响应式列宽预算，保证 960px 总行宽严格 <= 960px 零裁切，1400px 铺满无留白
        let viewport_w_px: f32 = window.viewport_size().width.into();
        let budget = PoolRowColumnBudget::for_viewport(viewport_w_px);
        let has_staged_changes = !self
            .store
            .read(cx)
            .model()
            .dirty_agents_summary()
            .is_empty();
        let trailing_spacer_rows = if has_staged_changes { 2 } else { 0 };
        let filtered_rc = Rc::new(filtered);
        let item_count = filtered_rc.len() + trailing_spacer_rows;

        let list_el = uniform_list(
            "models-pool-list",
            item_count,
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                let drawer_pool = this.store.read(cx).model().models_drawer_pool.clone();
                let row_h = zp_tokens(cx).height.list_row;
                let mut rows = Vec::with_capacity(range.len());
                for ix in range {
                    if let Some(pool) = filtered_rc.get(ix) {
                        rows.push(
                            this.build_pool_row(pool, drawer_pool.as_deref(), budget, cx)
                                .into_any_element(),
                        );
                    } else {
                        rows.push(
                            div()
                                .id(SharedString::from(format!(
                                    "models-list-staging-spacer-{ix}"
                                )))
                                .w_full()
                                .h(row_h)
                                .flex_shrink_0()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_drawer_direct(window, cx);
                                }))
                                .into_any_element(),
                        );
                    }
                }
                rows
            }),
        )
        .with_sizing_behavior(ListSizingBehavior::Infer)
        .track_scroll(&self.pool_list_scroll_handle)
        .w_full()
        .max_h_full();

        v_flex()
            .id("models-list-scroll")
            .size_full()
            .overflow_hidden()
            .bg(c.bench)
            .child(
                div()
                    .relative()
                    .w_full()
                    .max_h_full()
                    .flex_shrink_1()
                    .min_h_0()
                    .child(list_el)
                    .child(div().absolute().inset_0().child(
                        Scrollbar::vertical(&self.pool_list_scroll_handle).viewport_from_layout(),
                    )),
            )
            // 列表下方兄弟空白区：点击关闭抽屉（绝不作为行祖先包裹，杜绝冒泡吞并）
            .child(register_test_target(
                div()
                    .id("models-list-blank-area")
                    .flex_1()
                    .w_full()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_drawer_direct(window, cx);
                    })),
            ))
            .into_any_element()
    }

    fn build_pool_row(
        &self,
        pool: &PoolStatus,
        drawer_pool: Option<&str>,
        budget: PoolRowColumnBudget,
        cx: &mut Context<Self>,
    ) -> PoolListRow {
        let model = self.store.read(cx).model();

        let pool_id = pool.pool.clone();
        let label = model.resolve_pool_display_name(&pool.pool);
        let host = pool_host(model, pool);
        let is_used = model.is_pool_used(&pool.pool);

        // 仅当抽屉在此行打开或用户显式键盘 ↑/↓ 导航至此行时才高亮
        let is_selected = drawer_pool == Some(pool.pool.as_str())
            || (drawer_pool.is_none()
                && self.keyboard_nav_active
                && self.selected_pool.as_deref() == Some(pool.pool.as_str()));

        let ordered = ordered_keys_and_segments(model, pool);
        let all_segments: Vec<KeySegmentState> = ordered.iter().map(|(_, s)| *s).collect();
        let segment_cap = if all_segments.len() > MAX_VISIBLE_METER_SEGMENTS {
            6
        } else {
            MAX_VISIBLE_METER_SEGMENTS
        };
        let visible_segments: Vec<KeySegmentState> =
            all_segments.iter().copied().take(segment_cap).collect();
        let overflow_keys = all_segments.len().saturating_sub(segment_cap);

        let (avail_keys, total_keys) = model.pool_available_key_counts(pool);
        let rate_limited_count = all_segments
            .iter()
            .filter(|s| matches!(s, KeySegmentState::RateLimited))
            .count();
        let error_count = all_segments
            .iter()
            .filter(|s| matches!(s, KeySegmentState::Error))
            .count();

        let interactive_chips = pool_interactive_agent_chips(model, &pool.pool);
        let quota_display = derive_pool_quota(model, pool);
        let quota_lit = self
            .watched_lit_intensity(&format!("quota:{}", pool.pool), cx)
            .max(self.watched_lit_intensity("quotas", cx));

        let quota_view = match quota_display {
            PoolQuotaDisplay::Ok {
                remaining_pct,
                used_pct,
                normalized,
                is_low,
                is_over_limit,
                readout,
                balance_display,
                ..
            } => {
                // 窄列表行超限时以紧凑 `"超限 142%"` 配合 `err_fg` 明确区分于剩余百分比，完整说明见悬停与抽屉
                let row_readout = if is_over_limit {
                    format!("超限 {:.0}%", used_pct)
                } else {
                    readout
                };
                let (animated_norm, animated_readout) =
                    if let Some(spring) = self.quota_springs.get(&pool.pool) {
                        let disp = spring.display_value().clamp(0.0, 100.0);
                        let norm = (disp / 100.0).clamp(0.0, 1.0) as f32;
                        let text = if is_over_limit {
                            row_readout
                        } else if !spring.is_settled() {
                            format!("{:.0}%", disp)
                        } else {
                            row_readout
                        };
                        (norm, text)
                    } else {
                        (normalized, row_readout)
                    };
                let quota_tip = if is_over_limit {
                    SharedString::from(format!("已用 {:.0}%（超限）", used_pct))
                } else if let Some(bal) = balance_display {
                    SharedString::from(format!("剩余 {:.0}%  余额 {bal}", remaining_pct))
                } else {
                    SharedString::from(format!("剩余配额 {:.0}%", remaining_pct))
                };
                PoolRowQuotaView::Ok {
                    animated_norm,
                    animated_readout,
                    is_low,
                    is_over_limit,
                    quota_tip,
                    quota_lit,
                }
            }
            PoolQuotaDisplay::Unsupported(_) => PoolRowQuotaView::Unsupported,
            PoolQuotaDisplay::Unconfigured(_) => PoolRowQuotaView::Unconfigured,
            PoolQuotaDisplay::Error(_) => PoolRowQuotaView::Error,
            PoolQuotaDisplay::Missing => PoolRowQuotaView::Missing,
        };

        let latency_ms =
            pool_latency_ms(model, pool, self.probed_latencies.get(&pool.pool).copied());
        let latency_text = match latency_ms {
            Some(ms) => format_latency_compact(ms),
            None => "—".to_string(),
        };
        let latency_lit = self
            .watched_lit_intensity(&format!("probe:{}", pool.pool), cx)
            .max(quota_lit);

        let (models_preview, models_tip) =
            pool_models_preview_for_budget(model, pool, budget.compact_models_count);
        let models_preview_text = if models_preview.is_empty() {
            "—".to_string()
        } else {
            models_preview
        };

        PoolListRow {
            pool_id,
            label,
            host,
            is_used,
            is_selected,
            budget,
            visible_segments,
            overflow_keys,
            avail_keys,
            total_keys,
            rate_limited_count,
            error_count,
            interactive_chips,
            quota_view,
            latency_text,
            latency_lit,
            models_preview_text,
            models_tip,
            store: self.store.clone(),
            view: cx.entity().clone(),
        }
    }
}
