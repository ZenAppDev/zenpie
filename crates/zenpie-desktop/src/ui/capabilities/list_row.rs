//! 能力页分组头、虚拟化能力行、冻结排序与全局规则（AGENTS.md）行。

use std::collections::HashMap;

use gpui_kit::component::{Icon, IconName, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, div, px,
};

use crate::icons::{agent_icon_path, tool_icon_path};
use crate::matrix::{Capability, MatrixRow, split_tool_id};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    AgentStrip, ListRow, OverflowTooltipText, ZpButton, blend_event_lit_color, compact_latency_ms,
    event_lit_alpha, smart_truncate_path,
};
use crate::ui::state::DesktopModel;
use crate::ui::state_capabilities::remote_peer_attribution;
use crate::ui::state_navigation::GLOBAL_RULES_CAPABILITY_ID;

use super::filters::CapabilityGroup;
use super::helpers::{
    capability_display_name, capability_row_subtitle, is_row_assigned_to_any_managed,
    is_search_capability, latest_mcp_trace_latency_ms, load_mode_short_label,
};
use super::{CapabilitiesView, GROUP_HEADER_HEIGHT_PX, register_test_target};

impl CapabilitiesView {
    // ---------------------------------------------------------------- 3. Grouped List & Rows

    pub(super) fn render_group_header(
        &self,
        group: CapabilityGroup,
        count: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let (mcp_enabled, skills_enabled) = {
            let model = self.store.read(cx).model();
            (model.is_mcp_enabled(), model.is_skills_enabled())
        };
        let store_toggle = self.store.clone();

        let right_action = match group {
            CapabilityGroup::Mcp => {
                let next = !mcp_enabled;
                let (dot_color, text_color, label) = if mcp_enabled {
                    (c.ink_3, c.ink_3, "MCP 服务已启用")
                } else {
                    (c.warn, c.warn_fg, "MCP 服务已停用")
                };
                Some(register_test_target(
                    h_flex()
                        .id("cap-toggle-mcp-hub")
                        .h(px_to_rems(22.0))
                        .px(tokens.spacing.xs)
                        .rounded(tokens.radius.sm)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .hover(move |s| s.bg(c.hover_on(c.bench)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_toggle.update(cx, |s, cx| s.set_mcp_enabled(next, cx));
                        })
                        .child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .flex_shrink_0()
                                .rounded(tokens.radius.full)
                                .bg(dot_color),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(text_color)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(label),
                        ),
                ))
            }
            CapabilityGroup::Search => Some(register_test_target(
                h_flex()
                    .id("cap-group-config-search")
                    .h(px_to_rems(22.0))
                    .px(tokens.spacing.xs)
                    .rounded(tokens.radius.sm)
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .hover(move |s| s.bg(c.hover_on(c.bench)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.open_search_drawer(cx);
                    }))
                    .child(
                        Icon::new(IconName::Settings2)
                            .size(px_to_rems(11.0))
                            .text_color(c.ink_3),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("配置搜索源"),
                    ),
            )),
            CapabilityGroup::Skills => {
                let next = !skills_enabled;
                let (dot_color, text_color, label) = if skills_enabled {
                    (c.ink_3, c.ink_3, "Skills 服务已启用")
                } else {
                    (c.warn, c.warn_fg, "Skills 服务已停用")
                };
                let store_scan = self.store.clone();
                Some(
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(register_test_target(
                            div()
                                .id("cap-open-external-skills-scan")
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .child(
                                    ZpButton::new("cap-open-external-skills-scan-btn")
                                        .ghost()
                                        .small()
                                        .label("收编本机技能")
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            store_scan.update(cx, |s, cx| {
                                                s.open_external_skills_intake(cx);
                                            });
                                        }),
                                ),
                        ))
                        .child(register_test_target(
                            h_flex()
                                .id("cap-toggle-skills-hub")
                                .h(px_to_rems(22.0))
                                .px(tokens.spacing.xs)
                                .rounded(tokens.radius.sm)
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .hover(move |s| s.bg(c.hover_on(c.bench)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_toggle.update(cx, |s, cx| s.set_skills_enabled(next, cx));
                                })
                                .child(
                                    div()
                                        .size(tokens.layout.status_dot_size)
                                        .flex_shrink_0()
                                        .rounded(tokens.radius.full)
                                        .bg(dot_color),
                                )
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(text_color)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(label),
                                ),
                        ))
                        .into_any_element(),
                )
            }
            CapabilityGroup::Rules => None,
        };

        register_test_target(
            h_flex()
                .id(SharedString::from(format!("cap-group-{}", group.id())))
                .w_full()
                .h(px_to_rems(GROUP_HEADER_HEIGHT_PX))
                .flex_shrink_0()
                .px(tokens.spacing.xl)
                .bg(c.bench)
                .border_b_1()
                .border_color(c.line)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(group.label()),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .zp_tabular_nums()
                                .child(count.to_string()),
                        ),
                )
                .when_some(right_action, |this, el| this.child(el)),
        )
    }

    pub(super) fn render_list_row(
        &self,
        row: &MatrixRow,
        visible_order: &[String],
        max_visible_chips: usize,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let tool_id = row.assignment.id.clone();
        let capability = row.capability;
        let is_search = is_search_capability(row);
        let is_reflected_tool =
            capability == Capability::Mcp && !is_search && split_tool_id(&tool_id).is_some();
        let is_plugin_disabled = crate::matrix::is_disabled_plugin_tool_row(row);
        let peer_attr = remote_peer_attribution(row, model);
        let display_name = capability_display_name(row, model);
        let subtitle = capability_row_subtitle(row, model);
        let is_selected = model.is_capability_selected(&tool_id);
        let is_assigned = is_row_assigned_to_any_managed(model, row);
        let is_newly_added = model.newly_added_highlight_id() == Some(tool_id.as_str());

        // 为 AgentStrip 芯片挂载无框单色 LobeHub SVG 路径
        let chips: Vec<_> = model
            .capability_agent_chips(row)
            .into_iter()
            .map(|chip| {
                let path = agent_icon_path(chip.id.as_ref());
                chip.icon_path(path)
            })
            .collect();

        // 遵循 The Status-Only Color Rule：远程节点工具（peer:<id>）固定使用单色服务器图标，绝不着色
        let icon_path = if let Some(ref attr) = peer_attr {
            attr.icon_path
        } else {
            tool_icon_path(&tool_id, capability == Capability::Skills, is_search)
        };

        let store_for_strip = self.store.clone();
        let tool_id_for_strip = tool_id.clone();
        let strip_id = SharedString::from(format!("cap-strip-{}-{}", capability.slot(), tool_id));

        // 阻止 AgentStrip 内点击事件冒泡到整行 ListRow，避免切换分配时误开/误关抽屉
        let agent_strip = div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                AgentStrip::new(strip_id, chips)
                    .max_visible(max_visible_chips)
                    .on_toggle(move |agent_id: &SharedString, _, cx| {
                        store_for_strip.update(cx, |s, cx| {
                            if s.model().newly_added_highlight_id()
                                == Some(tool_id_for_strip.as_str())
                            {
                                s.set_newly_added_highlight(None, cx);
                            }
                            s.toggle_tool_assignment(
                                agent_id.as_ref(),
                                capability,
                                &tool_id_for_strip,
                                cx,
                            );
                        });
                    }),
            );

        // 远程节点归属标记：单色服务器图标 + 等宽节点名（带 min_w_0 + max_w + OverflowTooltipText 防溢出），严禁彩色来源药丸
        let middle_slot = h_flex()
            .min_w_0()
            .items_center()
            .gap(tokens.spacing.md)
            .child(agent_strip)
            .when(is_newly_added, |el| {
                el.child(register_test_target(
                    h_flex()
                        .id(SharedString::from(format!("cap-new-highlight-{tool_id}")))
                        .flex_shrink_0()
                        .px(tokens.spacing.xs)
                        .py(tokens.spacing.xxs)
                        .rounded(tokens.radius.sm)
                        .bg(c.live_soft)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .flex_shrink_0()
                                .rounded(tokens.radius.full)
                                .bg(c.live),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.live_fg)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("新增"),
                        ),
                ))
            })
            .when_some(peer_attr.as_ref(), |el, attr| {
                let peer_id_text = attr.peer_id.clone();
                el.child(register_test_target(
                    h_flex()
                        .id(SharedString::from(format!(
                            "cap-peer-marker-{peer_id_text}"
                        )))
                        .min_w_0()
                        .max_w(px_to_rems(136.0))
                        .flex_shrink_0()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            div().flex_shrink_0().child(
                                Icon::new(IconName::HardDrive)
                                    .size(px_to_rems(12.0))
                                    .text_color(c.ink_3),
                            ),
                        )
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("cap-peer-marker-text-{peer_id_text}")),
                                peer_id_text,
                            )
                            .role(tokens.typography.mono)
                            .color(c.ink_3)
                            .max_w(px_to_rems(116.0)),
                        ),
                ))
            })
            .into_any_element();

        let test_result = if capability == Capability::Mcp {
            model.mcp_test_result(&tool_id)
        } else {
            None
        };
        let trace_latency = if capability == Capability::Mcp && test_result.is_none() {
            latest_mcp_trace_latency_ms(model, &tool_id)
        } else {
            None
        };
        let lit_intensity = if capability == Capability::Mcp {
            self.event_lit_intensity_for(model, &format!("mcp:{tool_id}"))
        } else {
            0.0
        };
        let reduced_motion = cx.reduce_motion();
        let lit_alpha = event_lit_alpha(lit_intensity, &tokens.motion, reduced_motion);

        let latency_slot = {
            let base = h_flex()
                .w(px_to_rems(68.0))
                .flex_shrink_0()
                .items_baseline()
                .justify_end();
            if let Some(res) = test_result {
                if res.ok {
                    let fg = blend_event_lit_color(
                        c.ink_3,
                        c.live_fg,
                        lit_intensity,
                        &tokens.motion,
                        reduced_motion,
                    );
                    let formatted =
                        compact_latency_ms(u32::try_from(res.latency_ms).unwrap_or(u32::MAX));
                    base.child(
                        div()
                            .relative()
                            .pl(px(9.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(6.0))
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.live)
                                    .opacity(lit_alpha),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(fg)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(formatted),
                            ),
                    )
                } else {
                    base.child(
                        div()
                            .relative()
                            .pl(px(9.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(5.0))
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.err),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(c.err_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("失败"),
                            ),
                    )
                }
            } else if let Some(ms) = trace_latency {
                let formatted = compact_latency_ms(u32::try_from(ms).unwrap_or(u32::MAX));
                base.child(
                    div()
                        .relative()
                        .pl(px(9.0))
                        .flex_shrink_0()
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(6.0))
                                .size(tokens.layout.status_dot_size)
                                .rounded(tokens.radius.full)
                                .bg(c.live)
                                .opacity(0.0),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(formatted),
                        ),
                )
            } else {
                base
            }
        };

        let trailing = if is_plugin_disabled {
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .size(tokens.layout.status_dot_size)
                        .rounded(tokens.radius.full)
                        .bg(c.warn)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.warn_fg)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("插件未启用"),
                )
                .into_any_element()
        } else {
            let load_mode_text = if capability == Capability::Skills {
                "Skill"
            } else if is_reflected_tool {
                "插件工具"
            } else {
                load_mode_short_label(self.effective_load_mode(row))
            };
            h_flex()
                .items_baseline()
                .gap(tokens.spacing.lg)
                .child(
                    div()
                        .min_w(px_to_rems(32.0))
                        .flex_shrink_0()
                        .flex()
                        .justify_end()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(load_mode_text),
                )
                .child(latency_slot)
                .into_any_element()
        };

        let row_test_id = SharedString::from(format!("cap-row-{}-{}", capability.slot(), tool_id));
        let list_row_id =
            SharedString::from(format!("cap-list-row-{}-{}", capability.slot(), tool_id));
        let click_tool_id = tool_id;
        let visible_for_click = visible_order.to_vec();
        let store_for_row = self.store.clone();
        let focus_for_row = self.focus_handle.clone();
        let weak_for_row = cx.weak_entity();

        let list_row = ListRow::new(list_row_id, display_name)
            .title_width(px_to_rems(320.0))
            .subtitle(subtitle)
            .leading_icon_path(icon_path)
            .selected(is_selected)
            .unused(!is_assigned || is_plugin_disabled)
            .middle(middle_slot)
            .trailing(trailing)
            .on_click(move |ev, window, cx| {
                cx.stop_propagation();
                let _ = weak_for_row.update(cx, |view, _| {
                    view.keyboard_nav_active = false;
                });
                window.focus(&focus_for_row, cx);
                let mods = ev.modifiers();
                store_for_row.update(cx, |s, cx| {
                    if s.model().newly_added_highlight_id().is_some() {
                        s.set_newly_added_highlight(None, cx);
                    }
                    if mods.shift {
                        s.select_range(&click_tool_id, &visible_for_click, cx);
                    } else if mods.secondary(cx) || mods.platform || mods.control {
                        s.toggle_select(&click_tool_id, cx);
                    } else if is_search {
                        s.select_single(&click_tool_id, cx);
                        s.open_search_drawer(cx);
                    } else {
                        s.close_search_drawer(cx);
                        s.close_intake_drawer(cx);
                        s.click_capability_row(&click_tool_id, cx);
                    }
                });
            });

        register_test_target(
            div()
                .id(row_test_id)
                .relative()
                .w_full()
                .h(tokens.height.list_row)
                .child(list_row)
                .when(is_newly_added, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px_to_rems(2.0))
                            .bg(c.live),
                    )
                }),
        )
    }

    pub(super) fn apply_frozen_sort_order(
        &mut self,
        model: &DesktopModel,
        raw_query: &str,
        groups: &mut [(CapabilityGroup, Vec<MatrixRow>)],
    ) {
        let mut id_set: Vec<String> = groups
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|r| r.assignment.id.clone()))
            .collect();
        id_set.sort();
        let sig = (self.filter, raw_query.trim().to_lowercase(), id_set);

        if self.frozen_sort_sig != sig {
            let mut ordered = Vec::new();
            for (_, rows) in groups.iter_mut() {
                rows.sort_by(|a, b| {
                    let a_on = is_row_assigned_to_any_managed(model, a);
                    let b_on = is_row_assigned_to_any_managed(model, b);
                    b_on.cmp(&a_on)
                        .then_with(|| {
                            capability_display_name(a, model)
                                .to_lowercase()
                                .cmp(&capability_display_name(b, model).to_lowercase())
                        })
                        .then_with(|| a.assignment.id.cmp(&b.assignment.id))
                });
                ordered.extend(rows.iter().map(|r| r.assignment.id.clone()));
            }
            self.frozen_row_order = ordered;
            self.frozen_sort_sig = sig;
        } else {
            let pos: HashMap<&str, usize> = self
                .frozen_row_order
                .iter()
                .enumerate()
                .map(|(ix, id)| (id.as_str(), ix))
                .collect();
            for (_, rows) in groups.iter_mut() {
                rows.sort_by(|a, b| {
                    let pa = pos
                        .get(a.assignment.id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX);
                    let pb = pos
                        .get(b.assignment.id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX);
                    pa.cmp(&pb)
                        .then_with(|| a.assignment.id.cmp(&b.assignment.id))
                });
            }
        }
    }

    pub(super) fn render_global_rules_row(
        &self,
        max_visible_chips: usize,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let rules = model.global_rules();
        let subtitle = if rules.exists {
            smart_truncate_path(&rules.path.display().to_string(), 48)
        } else {
            "~/.zenpie/config/AGENTS.md（尚未创建）".to_string()
        };
        let is_selected = model.is_capability_selected(GLOBAL_RULES_CAPABILITY_ID);
        let chips: Vec<_> = model
            .global_rules_agent_chips()
            .into_iter()
            .map(|chip| {
                let path = agent_icon_path(chip.id.as_ref());
                chip.icon_path(path)
            })
            .collect();
        let any_synced = model
            .managed_agents()
            .into_iter()
            .any(|a| a.policy.sync_rules);

        let store_for_strip = self.store.clone();
        let agent_strip = div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                AgentStrip::new("cap-strip-rules-global-rules", chips)
                    .max_visible(max_visible_chips)
                    .on_toggle(move |agent_id: &SharedString, _, cx| {
                        store_for_strip.update(cx, |s, cx| {
                            let _ = s.toggle_agent_global_rules_sync(agent_id.as_ref(), cx);
                        });
                    }),
            );

        let size_label = if rules.exists {
            if rules.bytes >= 1024 {
                format!("{:.1} KB", rules.bytes as f64 / 1024.0)
            } else {
                format!("{} B", rules.bytes)
            }
        } else {
            "未创建".to_string()
        };

        let trailing = h_flex()
            .items_baseline()
            .gap(tokens.spacing.lg)
            .child(
                div()
                    .w(px_to_rems(32.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .whitespace_nowrap()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("常驻"),
            )
            .child(
                div()
                    .w(px_to_rems(60.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .whitespace_nowrap()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(size_label),
            );

        let store_for_row = self.store.clone();
        let focus_for_row = self.focus_handle.clone();
        let weak_for_row = cx.weak_entity();
        let list_row = ListRow::new("cap-list-row-rules-global-rules", "全局指令（AGENTS.md）")
            .title_width(px_to_rems(320.0))
            .subtitle(subtitle)
            .leading_icon_path("icons/book-open.svg")
            .selected(is_selected)
            .unused(!any_synced)
            .middle(agent_strip)
            .trailing(trailing)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                let _ = weak_for_row.update(cx, |view, _| {
                    view.keyboard_nav_active = false;
                });
                window.focus(&focus_for_row, cx);
                store_for_row.update(cx, |s, cx| {
                    s.close_search_drawer(cx);
                    s.close_intake_drawer(cx);
                    s.click_capability_row(GLOBAL_RULES_CAPABILITY_ID, cx);
                });
            });

        register_test_target(
            div()
                .id("cap-row-rules-global-rules")
                .relative()
                .w_full()
                .h(tokens.height.list_row)
                .child(list_row),
        )
    }
}
