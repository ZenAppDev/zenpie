//! 工作台未接管提示态与虚拟化工具勾选框三视图区（双列网格 / 单列详情列表 / 紧凑平铺）。

use std::ops::Range;

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled, TestSupportExt as _, div, px, uniform_list,
};

use super::WorkbenchView;
use super::helpers::{ToolCategoryFilter, build_updated_policy};
use super::snapshot::{DetailHeaderData, SelectedAgentSnapshot, WorkbenchCapabilityItem};
use super::tool_cells::{
    ToolCellViewData, build_global_rules_cell_data, build_tool_cell_data, build_tool_list_row,
    build_tool_slot, build_tool_tile_slot,
};
use crate::agent_sync::AgentOwnershipMode;
use crate::prefs::WorkbenchToolsViewMode;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    FilterInput, SegmentItem, SegmentedUnderline, ZpButton, zp_tooltip_delay, zp_tooltip_mark_left,
    zp_tooltip_mark_shown,
};
use crate::ui::shell::NavTab;
use crate::ui::state::CapabilityPluginStatus;

/// 渲染工作台虚拟化工具区所需的单帧参数包。
pub(super) struct ToolsSectionParams<'a> {
    pub(super) selected: &'a SelectedAgentSnapshot,
    pub(super) tools_view_mode: WorkbenchToolsViewMode,
    pub(super) total_key_count: usize,
    pub(super) is_demo: bool,
    pub(super) is_narrow: bool,
    pub(super) detail_effective_w: Pixels,
    pub(super) filter_query: &'a str,
}

impl WorkbenchView {
    pub(super) fn render_unmanaged_state(
        &self,
        header: &DetailHeaderData,
        total_key_count: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let store = self.store.clone();
        let store_for_models = self.store.clone();
        let plugin_id = header.plugin_id.clone();

        let (headline, detail) = if !header.active {
            (
                format!("{} 插件未启用", header.name),
                "ZenPie 不会修改此 Agent 的本地配置。切换为合并接管或完全接管后，点击「预览 Diff」确认变更才会写盘。".to_string(),
            )
        } else {
            (
                format!("{} 未接管", header.name),
                "ZenPie 不会修改此 Agent 的本地配置。切换为合并接管或完全接管后，点击「预览 Diff」确认变更才会写盘。".to_string(),
            )
        };

        v_flex()
            .id("workbench-unmanaged-state")
            .test_support()
            .flex_1()
            .min_h_0()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.xxl)
            .gap(tokens.spacing.md)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child(headline),
            )
            .child(
                div()
                    .max_w(px_to_rems(520.0))
                    .text_color(c.ink_2)
                    .zp_text(tokens.typography.body, &fonts)
                    .child(detail),
            )
            .when(total_key_count == 0, |this| {
                this.child(
                    h_flex()
                        .id("wb-unmanaged-no-keys-hint")
                        .test_support()
                        .max_w(px_to_rems(520.0))
                        .px(tokens.spacing.md)
                        .py(tokens.spacing.sm)
                        .rounded(tokens.radius.md)
                        .bg(c.warn_soft)
                        .border_1()
                        .border_color(c.warn_line)
                        .items_center()
                        .gap(tokens.spacing.sm)
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size(px_to_rems(13.0))
                                .text_color(c.warn_fg),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(c.warn_fg)
                                .zp_text(tokens.typography.control, &fonts)
                                .child("尚未配置任何模型供应商密钥，建议先前往模型页添加密钥。"),
                        ),
                )
            })
            .child(
                h_flex()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        div().id("wb-enable-takeover-slot").test_support().child(
                            ZpButton::new(SharedString::from(format!(
                                "wb-enable-takeover:{}",
                                header.plugin_id
                            )))
                            .primary()
                            .label("切换为合并接管")
                            .on_click(move |_, _, cx| {
                                store.update(cx, |s, cx| {
                                    let Some(current) = s.model().find_agent(&plugin_id).cloned()
                                    else {
                                        return;
                                    };
                                    let next = build_updated_policy(
                                        s.model(),
                                        &current,
                                        AgentOwnershipMode::Merge,
                                    );
                                    s.save_agent_sync_policy(&plugin_id, next, cx);
                                });
                            }),
                        ),
                    )
                    .when(total_key_count == 0, |this| {
                        let agent_id_for_models = header.agent_id.clone();
                        this.child(
                            div()
                                .id("wb-coldstart-goto-models-slot")
                                .test_support()
                                .child(
                                    ZpButton::new("wb-coldstart-goto-models")
                                        .label("前往模型页添加密钥")
                                        .on_click(move |_, _, cx| {
                                            store_for_models.update(cx, |s, cx| {
                                                s.jump_to_intake_for_agent(
                                                    &agent_id_for_models,
                                                    NavTab::Models,
                                                    cx,
                                                );
                                            });
                                        }),
                                ),
                        )
                    }),
            )
    }

    pub(super) fn render_tools_section(
        &self,
        params: ToolsSectionParams<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ToolsSectionParams {
            selected,
            tools_view_mode,
            total_key_count,
            is_demo,
            is_narrow,
            detail_effective_w,
            filter_query,
        } = params;

        if !selected.header.is_managed {
            return self
                .render_unmanaged_state(&selected.header, total_key_count, cx)
                .into_any_element();
        }

        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let agent_id_for_add_cap = selected.header.agent_id.clone();
        let store_for_add_cap = self.store.clone();
        let agent_id_for_empty_caps = selected.header.agent_id.clone();

        // 5 档安静分类页签（左缘精确对齐 x=24px，纳入一等「规则」分类）
        let category_items = vec![
            SegmentItem::new(
                ToolCategoryFilter::All.id(),
                ToolCategoryFilter::All.label(),
            ),
            SegmentItem::new(
                ToolCategoryFilter::Mcp.id(),
                ToolCategoryFilter::Mcp.label(),
            ),
            SegmentItem::new(
                ToolCategoryFilter::Search.id(),
                ToolCategoryFilter::Search.label(),
            ),
            SegmentItem::new(
                ToolCategoryFilter::Skills.id(),
                ToolCategoryFilter::Skills.label(),
            ),
            SegmentItem::new(
                ToolCategoryFilter::Rules.id(),
                ToolCategoryFilter::Rules.label(),
            ),
        ];

        let view_btn = |id: &'static str,
                        mode: WorkbenchToolsViewMode,
                        icon: LucideIcon,
                        tip: &'static str| {
            let active = tools_view_mode == mode;
            let st = self.store.clone();
            let weak = cx.weak_entity();
            let tip_delay = zp_tooltip_delay(cx);
            div()
                .id(id)
                .test_support()
                .size(px_to_rems(24.0))
                .rounded(tokens.radius.sm)
                .flex()
                .items_center()
                .justify_center()
                .bg(if active { c.slab } else { c.bench.opacity(0.0) })
                .when(active, |this| this.border_1().border_color(c.line_strong))
                .text_color(if active { c.ink } else { c.ink_3 })
                .when(!active, |this| {
                    this.hover(move |s| s.bg(c.hover).text_color(c.ink_2))
                })
                .on_hover(|hovered, _, cx| {
                    if !*hovered {
                        zp_tooltip_mark_left(cx);
                    }
                })
                .tooltip_show_delay(tip_delay)
                .tooltip(move |window, cx| {
                    zp_tooltip_mark_shown(cx);
                    Tooltip::new(tip).build(window, cx)
                })
                .on_click(move |_, _, cx| {
                    st.update(cx, |s, cx| s.set_workbench_tools_view(mode, cx));
                    let _ = weak.update(cx, |view, cx| {
                        view.reset_tools_scroll();
                        cx.notify();
                    });
                })
                .child(Icon::new(icon).size(px_to_rems(13.0)))
        };

        let view_switcher = h_flex()
            .id("wb-tools-view-switcher")
            .test_support()
            .h(px_to_rems(28.0))
            .p(px(2.0))
            .gap(tokens.spacing.xxs)
            .rounded(tokens.radius.md)
            .bg(c.bench)
            .border_1()
            .border_color(c.line)
            .items_center()
            .flex_shrink_0()
            .child(view_btn(
                "wb-tools-view-grid",
                WorkbenchToolsViewMode::Grid,
                LucideIcon::LayoutGrid,
                "双列网格视图",
            ))
            .child(view_btn(
                "wb-tools-view-list",
                WorkbenchToolsViewMode::List,
                LucideIcon::List,
                "单列详情列表视图",
            ))
            .child(view_btn(
                "wb-tools-view-tiles",
                WorkbenchToolsViewMode::Tiles,
                LucideIcon::Grid3x3,
                "紧凑平铺视图",
            ));

        let add_cap_btn = if is_narrow {
            ZpButton::new("wb-tools-add-capability")
                .icon_only()
                .icon(IconName::Plus)
                .tooltip("添加能力")
                .on_click(move |_, _, cx| {
                    store_for_add_cap.update(cx, |s, cx| {
                        s.jump_to_intake_for_agent(&agent_id_for_add_cap, NavTab::Capabilities, cx);
                    });
                })
        } else {
            ZpButton::new("wb-tools-add-capability")
                .ghost()
                .small()
                .icon(IconName::Plus)
                .label("添加能力")
                .on_click(move |_, _, cx| {
                    store_for_add_cap.update(cx, |s, cx| {
                        s.jump_to_intake_for_agent(&agent_id_for_add_cap, NavTab::Capabilities, cx);
                    });
                })
        };

        // 遵循接近性原则：左侧聚合「分类页签 + 12px 间距 + 搜索框」，右侧聚合「计数 + macOS Finder 三档视图切换 + 添加能力」
        let toolbar = h_flex()
            .id("workbench-tools-toolbar")
            .w_full()
            .h(tokens.height.topbar)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.md)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .id("wb-tool-category-slot")
                            .test_support()
                            .flex_shrink_0()
                            .child(
                                SegmentedUnderline::new(
                                    "wb-tool-category",
                                    category_items,
                                    self.tool_category.id(),
                                )
                                .on_select(cx.listener(
                                    |this, seg_id: &SharedString, _, cx| {
                                        this.set_tool_category(
                                            ToolCategoryFilter::from_id(seg_id.as_ref()),
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .id("wb-tool-filter-slot")
                            .test_support()
                            .flex_1()
                            .min_w(px_to_rems(88.0))
                            .max_w(px_to_rems(if is_narrow { 120.0 } else { 172.0 }))
                            .child(
                                FilterInput::filter("workbench-tool-filter", &self.filter_input)
                                    .prefix_icon(None),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(format!(
                                "{} / {}",
                                selected.assigned_count, selected.eligible_count
                            )),
                    )
                    .child(view_switcher)
                    .child(
                        div()
                            .id("wb-tools-add-capability-slot")
                            .test_support()
                            .flex_shrink_0()
                            .child(add_cap_btn),
                    ),
            );

        let has_active_filter =
            !filter_query.trim().is_empty() || self.tool_category != ToolCategoryFilter::All;
        let ordered_items = selected.ordered_items.clone();

        let grid_area = if ordered_items.is_empty() {
            let store_for_caps = self.store.clone();
            let store_for_plugins = self.store.clone();
            let category_missing_plugin = if filter_query.trim().is_empty() {
                let model = self.store.read(cx).model();
                let resolved = match self.tool_category {
                    ToolCategoryFilter::Mcp => {
                        let (st, pid) = model.capability_slot_status("mcp", "mcp-hub");
                        Some((st, pid, "MCP Hub"))
                    }
                    ToolCategoryFilter::Search => {
                        let pid = crate::matrix::WEB_SEARCH_PLUGIN_ID;
                        Some((
                            model.capability_plugin_status(pid),
                            pid.to_string(),
                            "联网搜索",
                        ))
                    }
                    ToolCategoryFilter::Skills => {
                        let (st, pid) = model.capability_slot_status("skills", "skills-hub");
                        Some((st, pid, "Skills Hub"))
                    }
                    ToolCategoryFilter::All | ToolCategoryFilter::Rules => None,
                };
                resolved.and_then(|(status, pid, name)| match status {
                    CapabilityPluginStatus::Active | CapabilityPluginStatus::Unknown => None,
                    other => Some((pid, name, other)),
                })
            } else {
                None
            };

            v_flex()
                .id("workbench-tools-empty")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xxl)
                .gap(tokens.spacing.md)
                .child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.body, &fonts)
                        .child(if let Some((_, name, status)) = &category_missing_plugin {
                            match status {
                                CapabilityPluginStatus::NotInstalled => {
                                    format!("尚未安装 {name} 插件，安装后即可为 Agent 分配对应能力")
                                }
                                CapabilityPluginStatus::NeedsAttention => {
                                    format!("{name} 插件未成功激活，请前往插件页检查状态")
                                }
                                _ => format!("{name} 插件未启用，启用后即可管理对应能力"),
                            }
                        } else if has_active_filter {
                            "当前筛选条件下没有匹配的能力".to_string()
                        } else {
                            "尚未接入任何能力，新增能力默认对已有 Agent 不可见".to_string()
                        }),
                )
                .child(if let Some((pid, _, status)) = category_missing_plugin {
                    let btn_label = match status {
                        CapabilityPluginStatus::NotInstalled => "前往插件页安装",
                        CapabilityPluginStatus::NeedsAttention => "查看插件状态",
                        _ => "前往插件页启用",
                    };
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.sm)
                        .child(
                            div().id("wb-goto-plugins-slot").test_support().child(
                                ZpButton::new("wb-goto-plugins")
                                    .primary()
                                    .label(btn_label)
                                    .on_click(move |_, _, cx| {
                                        store_for_plugins.update(cx, |s, cx| {
                                            s.open_plugin_in_plugins(Some(&pid), cx);
                                        });
                                    }),
                            ),
                        )
                        .child(
                            div().id("wb-clear-filter-slot").test_support().child(
                                ZpButton::new("wb-clear-filter")
                                    .ghost()
                                    .label("清除筛选")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.clear_filter(window, cx);
                                    })),
                            ),
                        )
                        .into_any_element()
                } else if has_active_filter {
                    div()
                        .id("wb-clear-filter-slot")
                        .test_support()
                        .child(ZpButton::new("wb-clear-filter").label("清除筛选").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.clear_filter(window, cx);
                            }),
                        ))
                        .into_any_element()
                } else {
                    div()
                        .id("wb-goto-capabilities-slot")
                        .test_support()
                        .child(
                            ZpButton::new("wb-goto-capabilities")
                                .label("前往能力页")
                                .on_click(move |_, _, cx| {
                                    store_for_caps.update(cx, |s, cx| {
                                        s.jump_to_intake_for_agent(
                                            &agent_id_for_empty_caps,
                                            NavTab::Capabilities,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .into_any_element()
                })
                .into_any_element()
        } else {
            let cols = match tools_view_mode {
                WorkbenchToolsViewMode::List => 1,
                WorkbenchToolsViewMode::Grid => {
                    if is_narrow {
                        1
                    } else {
                        2
                    }
                }
                WorkbenchToolsViewMode::Tiles => {
                    if is_narrow {
                        1
                    } else if detail_effective_w < px(760.0) {
                        2
                    } else {
                        3
                    }
                }
            };
            let data_row_count = ordered_items.len().div_ceil(cols);
            let has_staged_changes = !self
                .store
                .read(cx)
                .model()
                .dirty_agents_summary()
                .is_empty();
            let trailing_spacer_rows = if has_staged_changes { 2 } else { 0 };
            let row_count = data_row_count + trailing_spacer_rows;
            let store = self.store.clone();
            let weak_view = cx.weak_entity();
            let agent_id = selected.header.agent_id.clone();

            let virtual_grid = uniform_list(
                "workbench-tools-grid",
                row_count,
                move |range: Range<usize>, _window, cx| {
                    let tokens = zp_tokens(cx);
                    let line_color = tokens.colors.line;
                    let row_height = match tools_view_mode {
                        WorkbenchToolsViewMode::Grid => tokens.height.grid_cell,
                        WorkbenchToolsViewMode::List => px_to_rems(52.0),
                        WorkbenchToolsViewMode::Tiles => px_to_rems(40.0),
                    };

                    let visible_rows: Vec<Option<Vec<Option<ToolCellViewData>>>> = {
                        let store_ref = store.read(cx);
                        let model = store_ref.model();
                        let all_rows = model.matrix_rows();
                        let resolve = |item: WorkbenchCapabilityItem| -> Option<ToolCellViewData> {
                            match item {
                                WorkbenchCapabilityItem::Matrix(ix) => all_rows
                                    .get(ix)
                                    .map(|r| build_tool_cell_data(model, &agent_id, r)),
                                WorkbenchCapabilityItem::GlobalRules => {
                                    Some(build_global_rules_cell_data(model, &agent_id))
                                }
                            }
                        };
                        range
                            .map(|row_ix| {
                                if row_ix >= data_row_count {
                                    return None;
                                }
                                Some(
                                    (0..cols)
                                        .map(|col| {
                                            ordered_items
                                                .get(row_ix * cols + col)
                                                .copied()
                                                .and_then(resolve)
                                        })
                                        .collect(),
                                )
                            })
                            .collect()
                    };

                    visible_rows
                        .into_iter()
                        .map(|row_opt| {
                            let Some(cells) = row_opt else {
                                return div()
                                    .w_full()
                                    .h(row_height)
                                    .flex_shrink_0()
                                    .into_any_element();
                            };
                            match tools_view_mode {
                                WorkbenchToolsViewMode::List => {
                                    if let Some(Some(data)) = cells.into_iter().next() {
                                        build_tool_list_row(data, &store, &weak_view, is_demo, cx)
                                            .into_any_element()
                                    } else {
                                        div().w_full().h(row_height).into_any_element()
                                    }
                                }
                                WorkbenchToolsViewMode::Grid => {
                                    let total_cols = cells.len();
                                    h_flex()
                                        .w_full()
                                        .h(row_height)
                                        .flex_shrink_0()
                                        .items_stretch()
                                        .children(cells.into_iter().enumerate().map(
                                            |(col_ix, opt)| {
                                                let rb =
                                                    (col_ix + 1 < total_cols).then_some(line_color);
                                                if let Some(data) = opt {
                                                    build_tool_slot(
                                                        data, &store, &weak_view, is_demo, rb,
                                                    )
                                                    .into_any_element()
                                                } else {
                                                    div().flex_1().min_w_0().into_any_element()
                                                }
                                            },
                                        ))
                                        .into_any_element()
                                }
                                WorkbenchToolsViewMode::Tiles => {
                                    let total_cols = cells.len();
                                    h_flex()
                                        .w_full()
                                        .h(row_height)
                                        .flex_shrink_0()
                                        .items_stretch()
                                        .children(cells.into_iter().enumerate().map(
                                            |(col_ix, opt)| {
                                                let rb =
                                                    (col_ix + 1 < total_cols).then_some(line_color);
                                                if let Some(data) = opt {
                                                    build_tool_tile_slot(
                                                        data, &store, &weak_view, is_demo, rb, cx,
                                                    )
                                                    .into_any_element()
                                                } else {
                                                    div().flex_1().min_w_0().into_any_element()
                                                }
                                            },
                                        ))
                                        .into_any_element()
                                }
                            }
                        })
                        .collect()
                },
            )
            .size_full()
            .track_scroll(&self.tools_scroll_handle);

            div()
                .id("workbench-tools-viewport")
                .test_support()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_scroll(cx.listener(|this, _, _, cx| {
                    this.check_scroll_collapse(cx);
                }))
                .child(virtual_grid)
                .child(Scrollbar::vertical(&self.tools_scroll_handle).viewport_from_layout())
                .into_any_element()
        };

        v_flex()
            .id("workbench-tools-section")
            .test_support()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(toolbar)
            .child(grid_area)
            .into_any_element()
    }
}
