//! `AI 工具` tab and inline context-cap preset bar inside [`TrayPopoverView`].

use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::shell::PageId;
use crate::tray::{
    TRAY_CONTEXT_PRESETS, TrayAgentItem, TrayEvent, TraySnapshot, format_tray_context_cap,
};
use crate::ui::motion::state_layer_hover;

use super::{
    AGENTS_PER_PAGE, TABULAR_NUMS, TrayPopoverView, c, paginate_slice, scaled_rem, weight,
};

impl TrayPopoverView {
    pub(super) fn render_agents_tab(
        &self,
        snap: &TraySnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let primary_hover = state_layer_hover(&p, true);

        if snap.agents.is_empty() {
            return self
                .tonal_panel()
                .px(px(16.))
                .py(px(20.))
                .items_center()
                .justify_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(36.))
                        .rounded_full()
                        .bg(c(p.surface_container_high).opacity(if p.is_dark() {
                            0.72
                        } else {
                            0.90
                        }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Bot)
                                .size(px(18.))
                                .text_color(c(p.text_secondary)),
                        ),
                )
                .child(
                    div()
                        .text_size(scaled_rem(13.5))
                        .font_weight(weight(600))
                        .line_height(scaled_rem(18.))
                        .text_color(c(p.text_primary))
                        .child("暂未检测到已接入的 AI 工具"),
                )
                .child(
                    div()
                        .text_size(scaled_rem(12.))
                        .line_height(scaled_rem(16.))
                        .text_color(c(p.text_secondary))
                        .child("打开主窗口可扫描本机 Claude、Codex、OpenCode 等工具"),
                )
                .child(
                    div()
                        .id("tray-agents-empty-open")
                        .mt(px(4.))
                        .h(px(30.))
                        .px(px(14.))
                        .rounded_full()
                        .bg(c(p.primary_container))
                        .hover(move |d| d.bg(primary_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(scaled_rem(12.5))
                        .font_weight(weight(500))
                        .text_color(c(p.on_primary_container))
                        .child("前往配置 AI 工具")
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::OpenMainWindow(Some(PageId::Agents)));
                            this.dismiss(window);
                        })),
                )
                .into_any_element();
        }

        let (page_agents, page, total_pages) =
            paginate_slice(&snap.agents, self.agents_page, AGENTS_PER_PAGE);
        let base_idx = page * AGENTS_PER_PAGE;
        let mut list = self.tonal_panel();
        for (offset, agent) in page_agents.iter().enumerate() {
            let global_idx = base_idx + offset;
            let ctx_open = self.context_picker_agent.as_deref() == Some(agent.id.as_str());
            list = list.child(self.render_agent_row(global_idx, offset, agent, ctx_open, cx));
            if ctx_open {
                list = list.child(self.render_agent_context_bar(global_idx, agent, cx));
            }
        }

        let pager = self.render_pager(
            "tray-agents-pager",
            page,
            total_pages,
            move |this, _, _, cx| {
                if this.agents_page > 0 {
                    this.agents_page -= 1;
                    this.context_picker_agent = None;
                    cx.notify();
                }
            },
            move |this, _, _, cx| {
                if this.agents_page + 1 < total_pages {
                    this.agents_page += 1;
                    this.context_picker_agent = None;
                    cx.notify();
                }
            },
            cx,
        );

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(list)
            .child(
                div()
                    .w_full()
                    .h(px(22.))
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .line_height(scaled_rem(16.))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(p.text_tertiary))
                            .child(format!("已发现 {} 个 AI 工具", snap.agents.len())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when_some(pager, |d, pg| d.child(pg))
                            .child(
                                div()
                                    .id("tray-agents-manage-link")
                                    .cursor_pointer()
                                    .text_size(scaled_rem(12.))
                                    .font_weight(weight(500))
                                    .line_height(scaled_rem(16.))
                                    .text_color(c(p.accent_text))
                                    .child("在主窗口管理 →")
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                                        this.emit(TrayEvent::OpenMainWindow(Some(PageId::Agents)));
                                        this.dismiss(window);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_agent_row(
        &self,
        global_idx: usize,
        row_offset: usize,
        agent: &TrayAgentItem,
        ctx_open: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let dot_color = if agent.synced { p.ok } else { p.text_tertiary };
        let badge_bg = c(p.surface_container_high).opacity(if p.is_dark() { 0.82 } else { 0.92 });
        let ctx_active = ctx_open || agent.context_cap.is_some();
        let ctx_hover = state_layer_hover(&p, ctx_active);
        let ctx_label = match (agent.context_cap, agent.global_context_cap) {
            (Some(cap), _) => format_tray_context_cap(cap),
            (None, Some(gcap)) => format_tray_context_cap(gcap),
            (None, None) => "默认".to_string(),
        };
        let pid_open = agent.id.clone();
        let pid_ctx = agent.id.clone();

        div()
            .id(SharedString::from(format!("tray-agent-row-{global_idx}")))
            .debug_selector(move || format!("tray-agent-row-{global_idx}"))
            .w_full()
            .h(px(44.))
            .flex_shrink_0()
            .px(px(14.))
            .when(row_offset > 0, |d| {
                d.border_t_1().border_color(c(p.hairline).opacity(0.65))
            })
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .id(SharedString::from(format!("tray-agent-open-{global_idx}")))
                    .debug_selector(move || format!("tray-agent-open-{global_idx}"))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(self.status_dot(dot_color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(scaled_rem(13.))
                                            .font_weight(weight(500))
                                            .line_height(scaled_rem(18.))
                                            .text_color(c(p.text_primary))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(agent.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(scaled_rem(11.5))
                                            .line_height(scaled_rem(15.))
                                            .text_color(c(p.text_tertiary))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(if agent.synced {
                                                agent.mode_label.clone()
                                            } else {
                                                "尚未接入".to_string()
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(122.))
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .line_height(scaled_rem(16.))
                            .text_color(c(p.text_secondary))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(agent.active_model.clone()),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, _| {
                        this.emit(TrayEvent::OpenAgentInMainWindow(pid_open.clone()));
                        this.dismiss(window);
                    })),
            )
            .child(
                div()
                    .id(SharedString::from(format!(
                        "tray-agent-ctx-pill-{global_idx}"
                    )))
                    .debug_selector(move || format!("tray-agent-ctx-pill-{global_idx}"))
                    .flex_none()
                    .h(px(22.))
                    .px(px(8.))
                    .rounded_full()
                    .bg(if ctx_active {
                        c(p.primary_container)
                    } else {
                        badge_bg
                    })
                    .hover(move |d| d.bg(ctx_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(scaled_rem(11.))
                            .font_weight(weight(if ctx_active { 600 } else { 500 }))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(if ctx_active {
                                p.on_primary_container
                            } else {
                                p.text_secondary
                            }))
                            .whitespace_nowrap()
                            .child(ctx_label),
                    )
                    .child(
                        Icon::new(if ctx_open {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px(10.))
                        .text_color(c(if ctx_active {
                            p.on_primary_container
                        } else {
                            p.text_tertiary
                        })),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if this.context_picker_agent.as_deref() == Some(pid_ctx.as_str()) {
                            this.context_picker_agent = None;
                        } else {
                            this.context_picker_agent = Some(pid_ctx.clone());
                        }
                        cx.notify();
                    })),
            )
    }

    /// Compact single-row (`34px`) inline context preset bar that fits inside the fixed `392px`
    /// popover headroom with zero scrollbars and zero window height change.
    fn render_agent_context_bar(
        &self,
        global_idx: usize,
        agent: &TrayAgentItem,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let bar_bg = c(p.surface_container_high).opacity(if p.is_dark() { 0.62 } else { 0.78 });
        let chip_idle_bg = c(p.canvas).opacity(if p.is_dark() { 0.76 } else { 0.92 });
        let is_default = agent.context_cap.is_none();
        let aid_def = agent.agent_id.clone();

        let mut chips = div().flex_1().min_w_0().flex().items_center().gap(px(4.));
        chips = chips.child(
            div()
                .id(SharedString::from(format!(
                    "tray-agent-ctx-opt-{global_idx}-default"
                )))
                .debug_selector(move || format!("tray-agent-ctx-opt-{global_idx}-default"))
                .h(px(22.))
                .px(px(8.))
                .rounded_full()
                .cursor_pointer()
                .bg(if is_default {
                    c(p.primary_container)
                } else {
                    chip_idle_bg
                })
                .hover(move |d| d.bg(state_layer_hover(&p, is_default)))
                .flex()
                .items_center()
                .child(
                    div()
                        .text_size(scaled_rem(11.))
                        .font_weight(weight(if is_default { 600 } else { 500 }))
                        .text_color(c(if is_default {
                            p.on_primary_container
                        } else {
                            p.text_primary
                        }))
                        .whitespace_nowrap()
                        .child("默认"),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.apply_agent_context_cap(aid_def.clone(), None, cx);
                })),
        );

        for (opt_idx, &(label, tokens)) in TRAY_CONTEXT_PRESETS.iter().enumerate() {
            let selected = agent.context_cap == Some(tokens);
            let aid_p = agent.agent_id.clone();
            chips = chips.child(
                div()
                    .id(SharedString::from(format!(
                        "tray-agent-ctx-opt-{global_idx}-{opt_idx}"
                    )))
                    .debug_selector(move || format!("tray-agent-ctx-opt-{global_idx}-{opt_idx}"))
                    .h(px(22.))
                    .px(px(8.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if selected {
                        c(p.primary_container)
                    } else {
                        chip_idle_bg
                    })
                    .hover(move |d| d.bg(state_layer_hover(&p, selected)))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .text_size(scaled_rem(11.))
                            .font_weight(weight(if selected { 600 } else { 500 }))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(if selected {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            }))
                            .whitespace_nowrap()
                            .child(label),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.apply_agent_context_cap(aid_p.clone(), Some(tokens), cx);
                    })),
            );
        }

        div()
            .id(SharedString::from(format!(
                "tray-agent-ctx-bar-{global_idx}"
            )))
            .debug_selector(move || format!("tray-agent-ctx-bar-{global_idx}"))
            .w_full()
            .h(px(34.))
            .flex_shrink_0()
            .px(px(14.))
            .bg(bar_bg)
            .border_t_1()
            .border_color(c(p.hairline).opacity(0.65))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .text_size(scaled_rem(11.))
                    .text_color(c(p.text_tertiary))
                    .whitespace_nowrap()
                    .child("上下文"),
            )
            .child(chips)
    }

    fn apply_agent_context_cap(
        &mut self,
        agent_id: String,
        cap: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.store.update(|s| {
            for agent in &mut s.agents {
                if agent.agent_id == agent_id {
                    agent.context_cap = cap;
                }
            }
        });
        self.context_picker_agent = None;
        self.emit(TrayEvent::SetAgentContextCap { agent_id, cap });
        cx.notify();
    }
}
