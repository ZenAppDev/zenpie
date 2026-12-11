//! 顶层插件页「核心能力与独占槽位 / 中间件管线 / 协议转换」分区渲染。

use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, div, svg,
};
use zenpie_api::{ProtocolConfig, ProtocolLossyMode};

use super::{PluginsView, slot_display_label};
use crate::plugins::PluginHost;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{SegmentItem, SegmentedUnderline, ZpButton};

impl PluginsView {
    pub(super) fn render_slots_and_pipeline_section(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let (mcp_enabled, skills_enabled, local_plugins, pipeline, protocol) = {
            let model = self.store.read(cx).model();
            (
                model.is_mcp_enabled(),
                model.is_skills_enabled(),
                model.local_plugins(),
                model.effective_pipeline_status(),
                model.protocol_status().clone(),
            )
        };
        let slots = local_plugins.exclusive_slots.clone();
        let has_mcp_plugin = local_plugins
            .installed
            .iter()
            .any(|p| p.slots.iter().any(|s| s == "mcp") || p.id == "mcp-hub");
        let has_skills_plugin = local_plugins
            .installed
            .iter()
            .any(|p| p.slots.iter().any(|s| s == "skills") || p.id == "skills-hub");

        let store_mcp = self.store.clone();
        let store_mcp_install = self.store.clone();
        let store_skills = self.store.clone();
        let store_skills_install = self.store.clone();
        let section_row_count =
            2 + slots.len() + pipeline.middlewares.len() + pipeline.observers.len() + 1;
        let mut root = v_flex()
            .id("plugins-slots-section")
            .w_full()
            .child(Self::render_group_header(
                "核心能力与独占槽位",
                section_row_count,
                cx,
            ))
            .child(
                h_flex()
                    .id("plugins-hub-mcp")
                    .w_full()
                    .h(tokens.height.list_row)
                    .px(tokens.spacing.xl)
                    .bg(c.bench)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.lg)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.md)
                            .child(
                                svg()
                                    .path("icons/box.svg")
                                    .size(px_to_rems(16.0))
                                    .text_color(if has_mcp_plugin && mcp_enabled {
                                        c.ink
                                    } else {
                                        c.ink_3
                                    })
                                    .flex_shrink_0(),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(tokens.spacing.xxs)
                                    .child(
                                        div()
                                            .text_color(c.ink)
                                            .zp_text(tokens.typography.name, &fonts)
                                            .child("MCP 核心服务"),
                                    )
                                    .child(
                                        div()
                                            .text_color(if has_mcp_plugin {
                                                c.ink_3
                                            } else {
                                                c.warn_fg
                                            })
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child(if has_mcp_plugin {
                                                "代理远程 Streamable HTTP MCP 与联网搜索能力（mcp-hub）"
                                            } else {
                                                "尚未安装 MCP 核心插件，安装后即可启用远程 MCP 与联网搜索"
                                            }),
                                    ),
                            ),
                    )
                    .child(if has_mcp_plugin {
                        Switch::new("plugins-hub-mcp-switch")
                            .small()
                            .checked(mcp_enabled)
                            .accessibility_label("切换 MCP 核心服务")
                            .on_change(move |&next, _, cx| {
                                store_mcp.update(cx, |s, cx| s.set_mcp_enabled(next, cx));
                            })
                            .into_any_element()
                    } else {
                        ZpButton::new("plugins-install-mcp-hub")
                            .primary()
                            .small()
                            .label("安装 mcp-hub")
                            .on_click(move |_, _, cx| {
                                store_mcp_install.update(cx, |s, cx| {
                                    s.preview_plugin_install_flow(
                                        "mcp-hub".into(),
                                        Some("official".into()),
                                        PluginHost::Gateway,
                                        cx,
                                    );
                                });
                            })
                            .into_any_element()
                    }),
            )
            .child(
                h_flex()
                    .id("plugins-hub-skills")
                    .w_full()
                    .h(tokens.height.list_row)
                    .px(tokens.spacing.xl)
                    .bg(c.bench)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.lg)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.md)
                            .child(
                                Icon::new(IconName::BookOpen)
                                    .size(px_to_rems(16.0))
                                    .text_color(if has_skills_plugin && skills_enabled {
                                        c.ink
                                    } else {
                                        c.ink_3
                                    }),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(tokens.spacing.xxs)
                                    .child(
                                        div()
                                            .text_color(c.ink)
                                            .zp_text(tokens.typography.name, &fonts)
                                            .child("Skills 核心服务"),
                                    )
                                    .child(
                                        div()
                                            .text_color(if has_skills_plugin {
                                                c.ink_3
                                            } else {
                                                c.warn_fg
                                            })
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child(if has_skills_plugin {
                                                "管理本机技能索引与按 Agent 隔离落盘（skills-hub）"
                                            } else {
                                                "尚未安装 Skills 核心插件，安装后即可启用本机技能共管"
                                            }),
                                    ),
                            ),
                    )
                    .child(if has_skills_plugin {
                        Switch::new("plugins-hub-skills-switch")
                            .small()
                            .checked(skills_enabled)
                            .accessibility_label("切换 Skills 核心服务")
                            .on_change(move |&next, _, cx| {
                                store_skills.update(cx, |s, cx| s.set_skills_enabled(next, cx));
                            })
                            .into_any_element()
                    } else {
                        ZpButton::new("plugins-install-skills-hub")
                            .primary()
                            .small()
                            .label("安装 skills-hub")
                            .on_click(move |_, _, cx| {
                                store_skills_install.update(cx, |s, cx| {
                                    s.preview_plugin_install_flow(
                                        "skills-hub".into(),
                                        Some("official".into()),
                                        PluginHost::Local,
                                        cx,
                                    );
                                });
                            })
                            .into_any_element()
                    }),
            );

        for slot in slots {
            let slot_name = slot.slot.clone();
            let slot_host = slot.host;
            let active_label = match slot.active_id.as_deref() {
                Some(id) if !id.is_empty() && id != "builtin" => id.to_string(),
                _ if slot_name == "protocol" => "内置四协议转换".to_string(),
                _ => "内置默认".to_string(),
            };
            let active_is_builtin = slot
                .active_id
                .as_deref()
                .is_none_or(|id| id.is_empty() || id == "builtin");
            let mut right_el = h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(tokens.spacing.xs);
            if slot.candidates.len() > 1 {
                for cand in slot.candidates {
                    let is_cur = slot.active_id.as_deref() == Some(cand.as_str());
                    let store_sw = self.store.clone();
                    let cand_id = cand.clone();
                    let sname = slot_name.clone();
                    right_el = right_el.child(
                        ZpButton::new(SharedString::from(format!(
                            "plugins-slot-{slot_name}-{cand}"
                        )))
                        .small()
                        .ghost()
                        .selected(is_cur)
                        .label(cand)
                        .on_click(move |_, _, cx| {
                            store_sw.update(cx, |s, cx| {
                                s.switch_exclusive_slot_flow(
                                    cand_id.clone(),
                                    sname.clone(),
                                    slot_host,
                                    cx,
                                );
                            });
                        }),
                    );
                }
            } else {
                right_el = right_el.child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(
                            if active_is_builtin {
                                tokens.typography.control
                            } else {
                                tokens.typography.mono
                            },
                            &fonts,
                        )
                        .child(active_label),
                );
            }

            root = root.child(
                h_flex()
                    .id(SharedString::from(format!("plugins-slot-row-{slot_name}")))
                    .w_full()
                    .h(tokens.height.dense_row)
                    .px(tokens.spacing.xl)
                    .bg(c.bench)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.lg)
                    .child(
                        h_flex()
                            .items_baseline()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.name, &fonts)
                                    .child(slot_display_label(&slot_name).to_string()),
                            )
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(slot_name),
                            )
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(slot_host.label()),
                            ),
                    )
                    .child(right_el),
            );
        }

        // 中间件管线与协议转换
        let mw_len = pipeline.middlewares.len();
        for (ix, mw) in pipeline.middlewares.iter().enumerate() {
            let pid = mw.plugin_id.clone();
            let enabled = mw.enabled;
            let store_up = self.store.clone();
            let store_down = self.store.clone();
            let store_toggle = self.store.clone();
            let pid_toggle = pid.clone();
            let status_text = if mw.requests_processed > 0 {
                format!("已处理 {} 次", mw.requests_processed)
            } else if mw.active {
                "运行中".to_string()
            } else {
                "未启用".to_string()
            };

            root = root.child(
                h_flex()
                    .id(SharedString::from(format!("plugins-mw-{pid}")))
                    .w_full()
                    .h(tokens.height.dense_row)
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
                            .items_baseline()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("中间件"),
                            )
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(pid.clone()),
                            )
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .zp_tabular_nums()
                                    .child(status_text),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                ZpButton::new(SharedString::from(format!("plugins-mw-up-{pid}")))
                                    .ghost()
                                    .small()
                                    .disabled(ix == 0)
                                    .label("上移")
                                    .on_click(move |_, _, cx| {
                                        store_up.update(cx, |s, cx| {
                                            s.mutate_pipeline_flow(
                                                |cfg| {
                                                    if ix > 0 && ix < cfg.middlewares.len() {
                                                        cfg.middlewares.swap(ix - 1, ix);
                                                    }
                                                },
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                ZpButton::new(SharedString::from(format!("plugins-mw-down-{pid}")))
                                    .ghost()
                                    .small()
                                    .disabled(ix + 1 >= mw_len)
                                    .label("下移")
                                    .on_click(move |_, _, cx| {
                                        store_down.update(cx, |s, cx| {
                                            s.mutate_pipeline_flow(
                                                |cfg| {
                                                    if ix + 1 < cfg.middlewares.len() {
                                                        cfg.middlewares.swap(ix, ix + 1);
                                                    }
                                                },
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Switch::new(SharedString::from(format!("plugins-mw-toggle-{pid}")))
                                    .small()
                                    .checked(enabled)
                                    .accessibility_label(format!("切换中间件 {pid}"))
                                    .on_change(move |&next, _, cx| {
                                        store_toggle.update(cx, |s, cx| {
                                            s.mutate_pipeline_flow(
                                                |cfg| {
                                                    if let Some(m) = cfg
                                                        .middlewares
                                                        .iter_mut()
                                                        .find(|m| m.plugin_id == pid_toggle)
                                                    {
                                                        m.enabled = next;
                                                    }
                                                },
                                                cx,
                                            );
                                        });
                                    }),
                            ),
                    ),
            );
        }

        // 观察者行与立即刷盘
        for obs in pipeline.observers.iter() {
            let pid = obs.plugin_id.clone();
            let enabled = obs.enabled;
            let store_flush = self.store.clone();
            let pid_flush = pid.clone();
            let store_toggle = self.store.clone();
            let pid_toggle = pid.clone();
            let status_text = if enabled {
                format!("待刷盘 {} · 已投递 {}", obs.queued, obs.delivered_events)
            } else {
                "未启用".to_string()
            };

            root = root.child(
                h_flex()
                    .id(SharedString::from(format!("plugins-obs-{pid}")))
                    .w_full()
                    .h(tokens.height.dense_row)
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
                            .items_baseline()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("观察者"),
                            )
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(pid.clone()),
                            )
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .zp_tabular_nums()
                                    .child(status_text),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                ZpButton::new(SharedString::from(format!(
                                    "plugins-obs-flush-{pid}"
                                )))
                                .ghost()
                                .small()
                                .disabled(!enabled)
                                .label("立即刷盘")
                                .on_click(move |_, _, cx| {
                                    store_flush.update(cx, |s, cx| {
                                        s.flush_observer_flow(pid_flush.clone(), cx);
                                    });
                                }),
                            )
                            .child(
                                Switch::new(SharedString::from(format!(
                                    "plugins-obs-toggle-{pid}"
                                )))
                                .small()
                                .checked(enabled)
                                .accessibility_label(format!("切换观察者 {pid}"))
                                .on_change(
                                    move |&next, _, cx| {
                                        store_toggle.update(cx, |s, cx| {
                                            s.mutate_pipeline_flow(
                                                |cfg| {
                                                    if let Some(o) = cfg
                                                        .observers
                                                        .iter_mut()
                                                        .find(|o| o.plugin_id == pid_toggle)
                                                    {
                                                        o.enabled = next;
                                                    }
                                                },
                                                cx,
                                            );
                                        });
                                    },
                                ),
                            ),
                    ),
            );
        }

        // 协议转换策略行
        let cur_proto = protocol.config.clone();
        let store_lossy = self.store.clone();
        let cfg_lossy = cur_proto.clone();
        let store_hdr = self.store.clone();
        let cfg_hdr = cur_proto.clone();
        let protocol_engine_is_builtin = protocol
            .active_plugin
            .as_deref()
            .is_none_or(|id| id.is_empty() || id == "builtin");
        let protocol_engine_label = match protocol.active_plugin.as_deref() {
            Some(id) if !id.is_empty() && id != "builtin" => id.to_string(),
            _ => "内置四协议转换".to_string(),
        };
        root.child(
            h_flex()
                .id("plugins-protocol-row")
                .w_full()
                .h(tokens.height.dense_row)
                .px(tokens.spacing.xl)
                .bg(c.bench)
                .border_b_1()
                .border_color(c.line)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.md)
                .child(
                    h_flex()
                        .items_baseline()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("协议转换"),
                        )
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(
                                    if protocol_engine_is_builtin {
                                        tokens.typography.name
                                    } else {
                                        tokens.typography.mono
                                    },
                                    &fonts,
                                )
                                .child(protocol_engine_label),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.lg)
                        .child(
                            SegmentedUnderline::new(
                                "plugins-protocol-lossy",
                                vec![
                                    SegmentItem::new("best_effort", "尽力兼容"),
                                    SegmentItem::new("strict", "严格校验"),
                                ],
                                cur_proto.lossy_mode.as_str(),
                            )
                            .on_select(
                                move |val: &SharedString, _, cx| {
                                    let mut next = cfg_lossy.clone();
                                    next.lossy_mode = ProtocolLossyMode::parse(val.as_ref())
                                        .unwrap_or(ProtocolLossyMode::BestEffort);
                                    store_lossy.update(cx, |s, cx| s.save_protocol_flow(next, cx));
                                },
                            ),
                        )
                        .child(
                            h_flex()
                                .id("plugins-protocol-warn-header-group")
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .tooltip(|window, cx| {
                                    Tooltip::new(
                                        "开启后，跨协议有损降级转换时将在 HTTP 响应头返回降级告警字段，便于排查参数差异",
                                    )
                                    .build(window, cx)
                                })
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child("降级告警头"),
                                )
                                .child(
                                    Switch::new("plugins-protocol-warn-header")
                                        .small()
                                        .checked(cur_proto.expose_warning_header)
                                        .accessibility_label("响应头暴露降级告警")
                                        .on_change(move |&next, _, cx| {
                                            let mut cfg: ProtocolConfig = cfg_hdr.clone();
                                            cfg.expose_warning_header = next;
                                            store_hdr
                                                .update(cx, |s, cx| s.save_protocol_flow(cfg, cx));
                                        }),
                                ),
                        ),
                ),
        )
    }
}
