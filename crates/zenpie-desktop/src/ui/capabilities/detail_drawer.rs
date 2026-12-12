//! 能力页单选详情抽屉（468px）外壳、顶部 `cp-meta` 三列元数据区与底栏危险操作。

use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, SharedString,
    Styled, div,
};
use zenpie_api::McpServerInfo;
use zenpie_decl::LoadMode;

use crate::demo::{DemoAgent, DemoSkillMeta};
use crate::icons::tool_icon_path;
use crate::matrix::{Capability, MatrixRow, split_remote_skill_id, split_tool_id};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, OverflowTooltipText, SegmentItem, SegmentedUnderline, ZpButton, ZpButtonVariant,
    blend_event_lit_color, compact_latency_ms, event_lit_alpha,
};
use crate::ui::state::DangerAction;
use crate::ui::state_capabilities::remote_peer_attribution;

use super::CapabilitiesView;
use super::helpers::{
    capability_display_name, capability_drawer_subtitle, capability_group, find_mcp_server,
    find_skill_meta, is_search_capability, latest_mcp_trace_latency_ms,
};

struct DangerFooterParams {
    note_id: String,
    btn_id: String,
    danger_action: DangerAction,
    idle_label: &'static str,
    armed_note: &'static str,
    width_px: f32,
    closing: bool,
    rem_size: Pixels,
}

struct SingleDrawerMetaParams<'a> {
    row: &'a MatrixRow,
    is_search: bool,
    reflected_plugin_id: Option<&'a str>,
    plugin_disabled: bool,
    peer_id: Option<&'a str>,
    mcp_server: Option<&'a McpServerInfo>,
    skill_meta: Option<&'a DemoSkillMeta>,
}

impl CapabilitiesView {
    // ---------------------------------------------------------------- 4. Single DetailDrawer (468px)

    pub(super) fn render_single_drawer(
        &self,
        row: &MatrixRow,
        closing: bool,
        presence_progress: f32,
        rem_size: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let model = self.store.read(cx).model();

        let tool_id = row.assignment.id.clone();
        let capability = row.capability;
        let is_search = is_search_capability(row);
        let reflected_plugin_id = (capability == Capability::Mcp && !is_search)
            .then(|| split_tool_id(&tool_id).map(|(p, _)| p.to_string()))
            .flatten();
        let plugin_disabled = crate::matrix::is_disabled_plugin_tool_row(row);
        let reflected_plugin_status = reflected_plugin_id
            .as_deref()
            .map(|pid| model.capability_plugin_status(pid));
        let peer_attr = remote_peer_attribution(row, model);
        let display_name = capability_display_name(row, model);
        let mcp_server = find_mcp_server(model, &tool_id).cloned();
        let source_detail = match &mcp_server {
            Some(server) => server.id.clone(),
            None => capability_drawer_subtitle(row, model),
        };
        let icon_path = if let Some(ref attr) = peer_attr {
            attr.icon_path
        } else {
            tool_icon_path(&tool_id, capability == Capability::Skills, is_search)
        };
        let skill_meta = find_skill_meta(model, &tool_id).cloned();
        let mcp_probe_error = model
            .mcp_test_result(&tool_id)
            .filter(|res| !res.ok)
            .and_then(|res| res.message.clone());
        let managed_agents: Vec<DemoAgent> = model.managed_agents().into_iter().cloned().collect();

        let meta_section = self.render_single_drawer_meta(
            SingleDrawerMetaParams {
                row,
                is_search,
                reflected_plugin_id: reflected_plugin_id.as_deref(),
                plugin_disabled,
                peer_id: peer_attr.as_ref().map(|a| a.peer_id.as_str()),
                mcp_server: mcp_server.as_ref(),
                skill_meta: skill_meta.as_ref(),
            },
            cx,
        );
        let assignment_section = self.render_single_drawer_assignments(row, &managed_agents, cx);
        let write_section = self.render_single_drawer_write_locations(row, &managed_agents, cx);
        let mcp_edit_section = mcp_server
            .as_ref()
            .map(|server| self.render_single_drawer_mcp_edit(server, cx));

        let mut drawer = DetailDrawer::new("cap-detail-drawer", display_name)
            .icon_path(icon_path)
            .subtitle(source_detail)
            .content_key(SharedString::from(format!("single:{tool_id}")))
            .instant_swap(self.keyboard_nav_active)
            .instant_open(self.keyboard_nav_active)
            .presence_progress(presence_progress)
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .child(meta_section);

        if plugin_disabled {
            let (banner_msg, btn_label) = match reflected_plugin_status {
                Some(crate::ui::state::CapabilityPluginStatus::Active) => {
                    ("所属插件当前未导出该工具，可能已在新版本中移除", "查看插件")
                }
                Some(crate::ui::state::CapabilityPluginStatus::NeedsAttention) => {
                    ("所属插件未成功激活，请前往插件页检查状态", "查看插件状态")
                }
                _ => ("所属插件未启用或已卸载，启用后即可恢复调用", "前往插件页"),
            };
            drawer = drawer.child(self.render_plugin_warning_banner(
                "cap-single-disabled-plugin-banner",
                "cap-single-enable-plugin",
                banner_msg,
                btn_label,
                reflected_plugin_id.clone(),
                cx,
            ));
        }

        if let Some(edit_sec) = mcp_edit_section {
            drawer = drawer.child(edit_sec);
        }

        drawer = drawer.child(assignment_section).child(write_section);

        if let Some(err_msg) = mcp_probe_error {
            let fonts = zp_fonts(cx);
            drawer = drawer.child(
                div()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.md)
                    .border_t_1()
                    .border_color(c.line)
                    .text_color(c.err_fg)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(err_msg),
            );
        }

        if let Some(ref server) = mcp_server {
            drawer = drawer.footer(self.render_danger_delete_footer(
                DangerFooterParams {
                    note_id: format!("cap-footer-note-{}", server.id),
                    btn_id: format!("cap-delete-mcp-{}", server.id),
                    danger_action: DangerAction::DeleteMcpServer {
                        id: server.id.clone(),
                    },
                    idle_label: "移除服务",
                    armed_note: "将从网关配置中移除该服务，Agent 不再能调用它",
                    width_px: 84.0,
                    closing,
                    rem_size,
                },
                cx,
            ));
        } else if capability == Capability::Skills
            && let Some((node_id, skill_id)) = split_remote_skill_id(&tool_id)
        {
            drawer = drawer.footer(self.render_danger_delete_footer(
                DangerFooterParams {
                    note_id: format!("cap-footer-note-rskill-{node_id}-{skill_id}"),
                    btn_id: format!("cap-delete-remote-skill-{node_id}-{skill_id}"),
                    danger_action: DangerAction::DeleteRemoteNodeSkill {
                        node_id: node_id.to_string(),
                        skill_id: skill_id.to_string(),
                    },
                    idle_label: "移除远程技能",
                    armed_note: "将从该远程节点删除此技能，关联的 Agent 不再可用",
                    width_px: 96.0,
                    closing,
                    rem_size,
                },
                cx,
            ));
        }

        drawer
    }

    fn render_danger_delete_footer(
        &self,
        params: DangerFooterParams,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let DangerFooterParams {
            note_id,
            btn_id,
            danger_action,
            idle_label,
            armed_note,
            width_px,
            closing,
            rem_size,
        } = params;
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let armed = self.store.read(cx).model().is_danger_armed(&danger_action);
        let delete_label = if armed { "确认移除" } else { idle_label };
        let footer_note = if armed { armed_note } else { "" };
        let note_color = if armed { c.err_fg } else { c.ink_3 };
        let store_delete = self.store.clone();
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                OverflowTooltipText::new(SharedString::from(note_id), footer_note)
                    .role(tokens.typography.label)
                    .color(note_color)
                    .flex_1(),
            )
            .child(
                ZpButton::new(SharedString::from(btn_id))
                    .with_variant(if armed {
                        ZpButtonVariant::Danger
                    } else {
                        ZpButtonVariant::Ghost
                    })
                    .disabled(closing)
                    .fixed_width(px_to_rems(width_px).to_pixels(rem_size))
                    .label(delete_label)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        store_delete.update(cx, |s, cx| {
                            s.trigger_danger_action(danger_action.clone(), cx);
                        });
                    }),
            )
    }

    pub(super) fn render_plugin_warning_banner(
        &self,
        banner_id: &'static str,
        btn_id: &'static str,
        message: &'static str,
        btn_label: &'static str,
        target_plugin_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let store_for_plugin = self.store.clone();
        h_flex()
            .id(banner_id)
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.sm)
            .bg(c.warn_soft)
            .border_b_1()
            .border_color(c.warn_line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c.warn_fg)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(message),
            )
            .child(
                ZpButton::new(btn_id)
                    .small()
                    .label(btn_label)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        store_for_plugin.update(cx, |s, cx| {
                            s.open_plugin_in_plugins(target_plugin_id.as_deref(), cx);
                        });
                    }),
            )
    }

    fn render_single_drawer_meta(
        &self,
        params: SingleDrawerMetaParams<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let SingleDrawerMetaParams {
            row,
            is_search,
            reflected_plugin_id,
            plugin_disabled,
            peer_id,
            mcp_server,
            skill_meta,
        } = params;
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let tool_id = row.assignment.id.clone();
        let capability = row.capability;
        let test_result = model.mcp_test_result(&tool_id).cloned();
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
        let load_mode = self.effective_load_mode(row);

        let type_label = if peer_id.is_some() {
            if capability == Capability::Skills {
                "远程技能"
            } else {
                "远程节点"
            }
        } else if reflected_plugin_id.is_some() {
            "插件工具"
        } else {
            capability_group(row).label()
        };
        let type_col = v_flex()
            .gap(tokens.spacing.xs)
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("类型"),
            )
            .child(
                h_flex().h(tokens.height.control).items_center().child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.control, &fonts)
                        .child(type_label),
                ),
            );

        let latency_col = if let Some(pid) = peer_id {
            v_flex()
                .min_w_0()
                .max_w(px_to_rems(180.0))
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("来源节点"),
                )
                .child(
                    h_flex()
                        .min_w_0()
                        .h(tokens.height.control)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            div().flex_shrink_0().child(
                                Icon::new(IconName::HardDrive)
                                    .size(px_to_rems(13.0))
                                    .text_color(c.ink_3),
                            ),
                        )
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("cap-single-peer-id-{pid}")),
                                pid.to_string(),
                            )
                            .role(tokens.typography.mono)
                            .color(c.ink_2)
                            .max_w(px_to_rems(156.0)),
                        ),
                )
        } else if is_search {
            v_flex()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("搜索源"),
                )
                .child(
                    h_flex()
                        .h(tokens.height.control)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            ZpButton::new("cap-single-open-search-config")
                                .ghost()
                                .small()
                                .icon(IconName::Settings2)
                                .label("配置搜索源")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.open_search_drawer(cx);
                                })),
                        ),
                )
        } else if let Some(plugin_id) = reflected_plugin_id {
            let store_for_plugin = self.store.clone();
            let pid_click = plugin_id.to_string();
            v_flex()
                .min_w_0()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("来源插件"),
                )
                .child(
                    h_flex()
                        .min_w_0()
                        .h(tokens.height.control)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("cap-single-plugin-id-{plugin_id}")),
                                plugin_id.to_string(),
                            )
                            .role(tokens.typography.mono)
                            .color(if plugin_disabled { c.warn_fg } else { c.ink_2 })
                            .max_w(px_to_rems(136.0)),
                        )
                        .child(
                            ZpButton::new("cap-single-goto-plugin")
                                .ghost()
                                .small()
                                .label(if plugin_disabled {
                                    "前往启用"
                                } else {
                                    "查看插件"
                                })
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_for_plugin.update(cx, |s, cx| {
                                        s.open_plugin_in_plugins(Some(&pid_click), cx);
                                    });
                                }),
                        ),
                )
        } else if capability == Capability::Mcp {
            let (value_text, value_color, show_err_dot, tool_count_text) = match &test_result {
                Some(res) if res.ok => {
                    let fg = blend_event_lit_color(
                        c.ink,
                        c.live_fg,
                        lit_intensity,
                        &tokens.motion,
                        reduced_motion,
                    );
                    let tools = res.tool_count.map(|n| format!("{n} 个工具"));
                    (
                        compact_latency_ms(u32::try_from(res.latency_ms).unwrap_or(u32::MAX)),
                        fg,
                        false,
                        tools,
                    )
                }
                Some(_) => ("不可达".to_string(), c.err_fg, true, None),
                None => match trace_latency {
                    Some(ms) => (
                        compact_latency_ms(u32::try_from(ms).unwrap_or(u32::MAX)),
                        c.ink_2,
                        false,
                        None,
                    ),
                    None => ("—".to_string(), c.ink_3, false, None),
                },
            };
            let test_btn = mcp_server.map(|server| {
                let server_id = server.id.clone();
                let probing = model.is_probing(&format!("mcp:{server_id}"));
                ZpButton::new(SharedString::from(format!("cap-meta-probe-{server_id}")))
                    .small()
                    .label(if probing {
                        "测试中…"
                    } else {
                        "测试连通"
                    })
                    .disabled(probing)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.trigger_mcp_test(&server_id, cx);
                    }))
            });

            v_flex()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("连通性"),
                )
                .child(
                    h_flex()
                        .h(tokens.height.control)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            h_flex()
                                .min_w(px_to_rems(48.0))
                                .flex_shrink_0()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .text_color(value_color)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .zp_tabular_nums()
                                        .child(value_text),
                                )
                                // 遵循 The Fixed Position Rule：5×5px 状态点永久挂载于数值之后，
                                // 仅驱动透明度显隐，保证「连通性」与数值左缘严格对齐且零位移闪烁
                                .child(
                                    div()
                                        .size(tokens.layout.status_dot_size)
                                        .flex_shrink_0()
                                        .rounded(tokens.radius.full)
                                        .bg(if show_err_dot { c.err } else { c.live })
                                        .opacity(if show_err_dot { 1.0 } else { lit_alpha }),
                                ),
                        )
                        // 按钮紧贴固定宽度的延迟槽之后，测活后出现的工具数置于按钮右侧，彻底避免点击后按钮右移
                        .when_some(test_btn, |el, btn| el.child(btn))
                        .when_some(tool_count_text, |el, count_label| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .zp_tabular_nums()
                                    .child(count_label),
                            )
                        }),
                )
        } else {
            v_flex()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("来源"),
                )
                .child(
                    h_flex().h(tokens.height.control).items_center().child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.control, &fonts)
                            .child("本机技能库"),
                    ),
                )
        };

        let load_mode_col = (capability != Capability::Skills).then(|| {
            let tool_id_for_mode = tool_id.clone();
            let active_load_mode = if load_mode == LoadMode::Dynamic {
                "dynamic"
            } else {
                "static"
            };
            v_flex()
                .gap(tokens.spacing.xs)
                .items_end()
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("加载方式"),
                )
                .child(
                    SegmentedUnderline::new(
                        SharedString::from(format!("cap-load-mode-{tool_id}")),
                        vec![
                            SegmentItem::new("static", "常驻"),
                            SegmentItem::new("dynamic", "按需"),
                        ],
                        active_load_mode,
                    )
                    .on_select(cx.listener(
                        move |this, selected: &SharedString, _, cx| {
                            let next = if selected.as_ref() == "dynamic" {
                                LoadMode::Dynamic
                            } else {
                                LoadMode::Static
                            };
                            this.set_load_mode(&tool_id_for_mode, next, cx);
                        },
                    )),
                )
        });

        let mut meta_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(type_col)
                    .child(latency_col)
                    .when_some(load_mode_col, |el, col| el.child(col)),
            );

        if let Some(skill) = skill_meta
            && !skill.summary.trim().is_empty()
        {
            meta_section = meta_section.child(
                div()
                    .w_full()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(skill.summary.clone()),
            );
        }

        meta_section
    }
}
