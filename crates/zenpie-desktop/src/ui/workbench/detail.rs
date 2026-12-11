//! 工作台右侧详情主面板与 56px 详情标题栏。

use std::time::Duration;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AsyncApp, ClipboardItem, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window,
    div, px, svg,
};

use super::WorkbenchView;
use super::helpers::{
    build_updated_policy, takeover_mode_from_segment_id, takeover_mode_label, takeover_segment_id,
};
use super::snapshot::{DetailHeaderData, WorkbenchRenderSnapshot};
use super::tools_section::ToolsSectionParams;
use crate::agent_sync::AgentOwnershipMode;
use crate::icons::agent_icon_path;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    OverflowTooltipText, SegmentItem, SegmentedUnderline, ZpButton, ZpButtonVariant,
    smart_truncate_path, zp_tooltip_delay, zp_tooltip_mark_left, zp_tooltip_mark_shown,
};
use crate::ui::shell::NavTab;

impl WorkbenchView {
    pub(super) fn render_detail_header(
        &self,
        header: &DetailHeaderData,
        is_narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let rem_size = window.rem_size();
        let rollback_armed_state =
            window.use_keyed_state("wb-rollback-armed-plugin", cx, |_, _| None::<String>);
        let rollback_armed =
            rollback_armed_state.read(cx).as_deref() == Some(header.plugin_id.as_str());

        let mode_items = vec![
            SegmentItem::new(
                takeover_segment_id(AgentOwnershipMode::Merge),
                takeover_mode_label(AgentOwnershipMode::Merge),
            ),
            SegmentItem::new(
                takeover_segment_id(AgentOwnershipMode::FullTakeover),
                takeover_mode_label(AgentOwnershipMode::FullTakeover),
            ),
            SegmentItem::new(
                takeover_segment_id(AgentOwnershipMode::Private),
                takeover_mode_label(AgentOwnershipMode::Private),
            ),
        ];
        let active_mode_id = takeover_segment_id(header.mode);
        let takeover_tip = header.preserved_summary.as_ref().map(|items| {
            SharedString::from(format!(
                "合并接管：保留本机既有配置（{items}）；完全接管：由 ZenPie 独占覆盖并自动备份快照"
            ))
        });
        let takeover_tip_delay = zp_tooltip_delay(cx);

        let store_for_mode = self.store.clone();
        let plugin_id_for_mode = header.plugin_id.clone();
        let store_for_back = self.store.clone();
        let plugin_id_for_rollback = header.plugin_id.clone();

        let icon_color = if header.is_managed { c.ink } else { c.ink_3 };

        h_flex()
            .id("workbench-detail-header")
            .w_full()
            .h(tokens.height.list_row)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.slab)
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
                    .gap(tokens.spacing.sm)
                    .when_some(header.nav_return_label.clone(), |this, src| {
                        let st_back = store_for_back.clone();
                        this.child(
                            div()
                                .id("wb-nav-back-slot")
                                .test_support()
                                .flex_shrink_0()
                                .child(
                                    ZpButton::new("wb-nav-back")
                                        .ghost()
                                        .small()
                                        .icon(IconName::ArrowLeft)
                                        .label(format!("返回{src}"))
                                        .tooltip("返回来源页面（⌘[）")
                                        .on_click(move |_, _, cx| {
                                            st_back.update(cx, |s, cx| {
                                                let _ = s.navigate_back(cx);
                                            });
                                        }),
                                ),
                        )
                    })
                    .child(
                        svg()
                            .path(agent_icon_path(&header.plugin_id))
                            .size(px_to_rems(15.0))
                            .text_color(icon_color)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .id("wb-agent-title")
                            .test_support()
                            .min_w_0()
                            .max_w(px_to_rems(320.0))
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!(
                                        "wb-agent-title-text:{}",
                                        header.plugin_id
                                    )),
                                    header.name.clone(),
                                )
                                .role(tokens.typography.title)
                                .color(c.ink),
                            ),
                    )
                    .when_some(header.config_path.clone(), |this, config_path| {
                        let copy_path = config_path.clone();
                        let display_path = smart_truncate_path(&config_path, 44);
                        let compact_config_path =
                            is_narrow || window.viewport_size().width < px(1100.0);
                        if compact_config_path {
                            let tip_text = format!("复制配置路径：{}", display_path);
                            this.child(
                                div()
                                    .id("wb-agent-config-path-copy-slot")
                                    .test_support()
                                    .flex_shrink_0()
                                    .child(
                                        ZpButton::new("wb-agent-config-path")
                                            .icon_only()
                                            .icon(IconName::Copy)
                                            .tooltip(tip_text)
                                            .on_click(move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    copy_path.clone(),
                                                ));
                                            }),
                                    ),
                            )
                        } else {
                            let path_el_id = SharedString::from(format!(
                                "wb-agent-config-path-text:{}",
                                header.plugin_id
                            ));
                            this.child(
                                div()
                                    .id("wb-agent-config-path")
                                    .test_support()
                                    .flex_1()
                                    .min_w_0()
                                    .px(tokens.spacing.xs)
                                    .py(tokens.spacing.xxs)
                                    .rounded(tokens.radius.sm)
                                    .hover(move |s| s.bg(c.hover))
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_path.clone(),
                                        ));
                                    })
                                    .child(
                                        OverflowTooltipText::new(path_el_id, display_path)
                                            .full_text(config_path)
                                            .role(tokens.typography.mono)
                                            .color(c.ink_3),
                                    ),
                            )
                        }
                    }),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .id("wb-takeover-mode-slot")
                            .test_support()
                            .flex_shrink_0()
                            .when_some(takeover_tip, |this, tip| {
                                this.on_hover(|hovered, _, cx| {
                                    if !*hovered {
                                        zp_tooltip_mark_left(cx);
                                    }
                                })
                                .tooltip_show_delay(takeover_tip_delay)
                                .tooltip(move |window, cx| {
                                    zp_tooltip_mark_shown(cx);
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                            })
                            .child(
                                SegmentedUnderline::new(
                                    SharedString::from(format!(
                                        "wb-takeover-mode:{}",
                                        header.plugin_id
                                    )),
                                    mode_items,
                                    active_mode_id,
                                )
                                .on_select(
                                    move |seg_id: &SharedString, _, cx| {
                                        let Some(next_mode) =
                                            takeover_mode_from_segment_id(seg_id.as_ref())
                                        else {
                                            return;
                                        };
                                        store_for_mode.update(cx, |s, cx| {
                                            let Some(current_agent) =
                                                s.model().find_agent(&plugin_id_for_mode).cloned()
                                            else {
                                                return;
                                            };
                                            if current_agent.policy.mode == next_mode {
                                                return;
                                            }
                                            let next_policy = build_updated_policy(
                                                s.model(),
                                                &current_agent,
                                                next_mode,
                                            );
                                            s.save_agent_sync_policy(
                                                &plugin_id_for_mode,
                                                next_policy,
                                                cx,
                                            );
                                        });
                                    },
                                ),
                            ),
                    )
                    .when(header.has_snapshot, |this| {
                        let armed_state = rollback_armed_state.clone();
                        this.child(
                            div()
                                .w(px(1.0))
                                .h(px_to_rems(14.0))
                                .bg(c.line)
                                .flex_shrink_0(),
                        )
                        .child(
                            div().id("wb-rollback-snapshot-slot").test_support().child(
                                ZpButton::new("wb-rollback-snapshot")
                                    .with_variant(if rollback_armed {
                                        ZpButtonVariant::Danger
                                    } else {
                                        ZpButtonVariant::Ghost
                                    })
                                    .confirm_pending(rollback_armed)
                                    .small()
                                    .fixed_width(px_to_rems(88.0).to_pixels(rem_size))
                                    .icon(IconName::Undo2)
                                    .label(if rollback_armed {
                                        "确认还原"
                                    } else {
                                        "还原快照"
                                    })
                                    .tooltip(if rollback_armed {
                                        "再次点击确认还原该 Agent 接入前的配置快照"
                                    } else {
                                        "还原该 Agent 接入前的配置快照"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let is_armed = armed_state.read(cx).as_deref()
                                            == Some(plugin_id_for_rollback.as_str());
                                        if is_armed {
                                            this.rollback_arm_task = None;
                                            armed_state.update(cx, |s, cx| {
                                                *s = None;
                                                cx.notify();
                                            });
                                            this.store.update(cx, |s, cx| {
                                                let _ = s.rollback_agent_sync(
                                                    &plugin_id_for_rollback,
                                                    None,
                                                    cx,
                                                );
                                            });
                                        } else {
                                            let armed_plugin = plugin_id_for_rollback.clone();
                                            armed_state.update(cx, |s, cx| {
                                                *s = Some(armed_plugin.clone());
                                                cx.notify();
                                            });
                                            let armed_weak = armed_state.downgrade();
                                            // 托管任务句柄：重新武装、确认执行或视图销毁时自动取消旧计时器，避免陈旧定时器误解除新武装
                                            this.rollback_arm_task = Some(cx.spawn(
                                                async move |view, cx: &mut AsyncApp| {
                                                    cx.background_executor()
                                                        .timer(Duration::from_millis(4_000))
                                                        .await;
                                                    let mut disarmed = false;
                                                    let _ = armed_weak.update(cx, |s, cx| {
                                                        if s.as_deref()
                                                            == Some(armed_plugin.as_str())
                                                        {
                                                            *s = None;
                                                            disarmed = true;
                                                            cx.notify();
                                                        }
                                                    });
                                                    if disarmed {
                                                        let _ = view.update(cx, |this, cx| {
                                                            this.rollback_arm_task = None;
                                                            cx.notify();
                                                        });
                                                    }
                                                },
                                            ));
                                        }
                                        cx.notify();
                                    })),
                            ),
                        )
                    }),
            )
    }

    pub(super) fn render_detail(
        &mut self,
        snapshot: &WorkbenchRenderSnapshot,
        is_narrow: bool,
        detail_effective_w: Pixels,
        filter_query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let Some(selected) = &snapshot.selected else {
            let store_for_probe = self.store.clone();
            let store_for_models = self.store.clone();
            let (headline, detail) = if !snapshot.agents_probed {
                (
                    "尚未检测本机 Agent",
                    "ZenPie 首次启动不会自动扫描本机目录或读取钥匙串。点击「检测本机 Agent」执行只读检测，检出后按需切换接管方式并预览 Diff。",
                )
            } else if snapshot.total_key_count == 0 {
                (
                    "尚未接入本机 Agent 与模型密钥",
                    "请先前往模型页添加至少一把模型供应商密钥，并在安装受支持 CLI / IDE Agent 后重新检测。",
                )
            } else {
                (
                    "未检测到本机 Agent",
                    "安装受支持的本机 CLI / IDE Agent 后点击重新检测，即可按需切换接管方式并预览 Diff。",
                )
            };

            return v_flex()
                .id("workbench-detail")
                .test_support()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .bg(c.bench)
                .child(
                    h_flex()
                        .id("workbench-coldstart-header")
                        .w_full()
                        .h(tokens.height.list_row)
                        .flex_shrink_0()
                        .px(tokens.spacing.xl)
                        .bg(c.slab)
                        .border_b_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.title, &fonts)
                                .child("工作台"),
                        ),
                )
                .child(
                    v_flex()
                        .id("workbench-cold-start-state")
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
                        .child(
                            h_flex()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(
                                    div().id("wb-coldstart-probe-slot").test_support().child(
                                        ZpButton::new("wb-coldstart-probe")
                                            .with_variant(if !snapshot.agents_probed {
                                                ZpButtonVariant::Primary
                                            } else {
                                                ZpButtonVariant::Default
                                            })
                                            .label(if !snapshot.agents_probed {
                                                "检测本机 Agent"
                                            } else {
                                                "重新检测本机 Agent"
                                            })
                                            .on_click(move |_, _, cx| {
                                                store_for_probe.update(cx, |s, cx| {
                                                    s.probe_local_agents(cx);
                                                });
                                            }),
                                    ),
                                )
                                .child(
                                    div()
                                        .id("wb-coldstart-goto-models-slot")
                                        .test_support()
                                        .child(
                                            ZpButton::new("wb-coldstart-goto-models")
                                                .with_variant(
                                                    if snapshot.agents_probed
                                                        && snapshot.total_key_count == 0
                                                    {
                                                        ZpButtonVariant::Primary
                                                    } else {
                                                        ZpButtonVariant::Default
                                                    },
                                                )
                                                .label("前往模型页添加密钥")
                                                .on_click(move |_, _, cx| {
                                                    store_for_models.update(cx, |s, cx| {
                                                        s.jump_to_intake_for_agent(
                                                            "",
                                                            NavTab::Models,
                                                            cx,
                                                        );
                                                    });
                                                }),
                                        ),
                                ),
                        ),
                )
                .into_any_element();
        };

        let store_for_no_keys = self.store.clone();
        let agent_id_for_no_keys = selected.header.agent_id.clone();
        v_flex()
            .id("workbench-detail")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(c.bench)
            // 1. 固定 56px 详情标题栏（接管方式 + 可选返回按钮 / 还原快照）
            .child(self.render_detail_header(&selected.header, is_narrow, window, cx))
            // 2. 固定 48px 单行路由条（仅在受管态展示，含一体化二维主/备模型选择器、邻接密钥池计量条与策略 Popover）
            .when(selected.header.is_managed, |this| {
                this.child(self.render_routing_strip(selected, window, cx))
            })
            // 2b. 冷启动零密钥提示条（仅受管态且全库 0 把密钥时显示，引导前往模型页添加密钥）
            .when(
                selected.header.is_managed && snapshot.total_key_count == 0,
                |this| {
                    let agent_id_for_banner = agent_id_for_no_keys.clone();
                    this.child(
                        h_flex()
                            .id("wb-no-keys-banner")
                            .test_support()
                            .w_full()
                            .flex_shrink_0()
                            .px(tokens.spacing.xl)
                            .py(tokens.spacing.sm)
                            .bg(c.warn_soft)
                            .border_b_1()
                            .border_color(c.warn_line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.md)
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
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
                                            .child("尚未配置模型供应商密钥，Agent 暂时无法经 ZenPie 路由推理。"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("wb-coldstart-goto-models-slot")
                                    .test_support()
                                    .flex_shrink_0()
                                    .child(
                                        ZpButton::new("wb-coldstart-goto-models")
                                            .small()
                                            .label("前往模型页")
                                            .on_click(move |_, _, cx| {
                                                store_for_no_keys.update(cx, |s, cx| {
                                                    s.jump_to_intake_for_agent(
                                                        &agent_id_for_banner,
                                                        NavTab::Models,
                                                        cx,
                                                    );
                                                });
                                            }),
                                    ),
                            ),
                    )
                },
            )
            // 3. 虚拟化工具三视图区（双列网格 / 单列详情列表 / 紧凑平铺，或未接管状态）
            .child(self.render_tools_section(
                ToolsSectionParams {
                    selected,
                    tools_view_mode: snapshot.tools_view_mode,
                    total_key_count: snapshot.total_key_count,
                    is_demo: snapshot.is_demo,
                    is_narrow,
                    detail_effective_w,
                    filter_query,
                },
                cx,
            ))
            .into_any_element()
    }
}
