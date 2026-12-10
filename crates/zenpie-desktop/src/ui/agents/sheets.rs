//! Modal sheets for editing global `AGENTS.md` rules and picking an AI tool's default model.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme, Icon, IconName, WindowExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::ModelPolicyDto;

use super::model_picker::{ModelPickerEntry, apply_agent_model_choice, resolve_model_entry};
use super::{AGENTS_MD_TEMPLATE, format_context_tokens};
use crate::agent_sync::AgentSyncPolicy;
use crate::session::Command;
use crate::ui::components::{bounded_scroll_box, weight};
use crate::ui::motion::animate_sheet_enter;

struct AgentsMdEditorSheet {
    tx: UnboundedSender<Command>,
    path_display: String,
    editor: Entity<TextareaState>,
    reduce_motion: bool,
}

pub(super) fn open_agents_md_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    path_display: String,
    initial_content: String,
    reduce_motion: bool,
) {
    let editor = cx.new(|cx| {
        TextareaState::new(window, cx)
            .rows(18)
            .default_value(initial_content)
            .placeholder(
                "# Global Agent Instructions\n\n在这里输入所有 AI 工具通用的协作习惯与规则…",
            )
    });
    let focus_target = editor.clone();
    let view = cx.new(|_| AgentsMdEditorSheet {
        tx,
        path_display,
        editor,
        reduce_motion,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(640.))
            .overlay_closable(false)
            .title("编辑全局规则 (AGENTS.md)")
            .child(view.clone())
    });
}

impl Render for AgentsMdEditorSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let is_empty = self.editor.read(cx).value().trim().is_empty();

        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .child(div().text_sm().text_color(muted).child(format!(
                "保存路径：{}（保存后可在工具列表中一键同步，或随多设备同步到其他电脑）",
                self.path_display
            )))
            .child(Textarea::new(&self.editor).h(px(380.)))
            .child(
                div()
                    .pt(px(6.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(div().when(is_empty, |d| {
                        d.child(
                            Button::new("agents-md-insert-template")
                                .label("填入常用模板")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.editor.update(cx, |state, cx| {
                                        state.set_value(AGENTS_MD_TEMPLATE, window, cx);
                                    });
                                    cx.notify();
                                })),
                        )
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("agents-md-cancel")
                                    .label("取消")
                                    .ghost()
                                    .on_click(|_, window, cx| {
                                        window.close_sheet(cx);
                                    }),
                            )
                            .child(
                                Button::new("agents-md-save")
                                    .label("保存规则")
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let content = this.editor.read(cx).value().to_string();
                                        let _ = this.tx.send(Command::SaveGlobalRules { content });
                                        window.close_sheet(cx);
                                    })),
                            ),
                    ),
            );

        animate_sheet_enter(body, "agents-md-sheet-body", self.reduce_motion)
    }
}

/// Initialization payload for [`open_agent_model_sheet`].
pub(super) struct AgentModelSheetInit {
    pub(super) tx: UnboundedSender<Command>,
    pub(super) plugin_id: String,
    pub(super) agent_name: String,
    pub(super) policy: AgentSyncPolicy,
    pub(super) model_policy: ModelPolicyDto,
    pub(super) gateway_default: Option<String>,
    pub(super) entries: Vec<ModelPickerEntry>,
    pub(super) reduce_motion: bool,
}

pub(super) struct AgentDefaultModelSheet {
    pub(super) tx: UnboundedSender<Command>,
    pub(super) plugin_id: String,
    pub(super) agent_name: String,
    pub(super) policy: AgentSyncPolicy,
    pub(super) model_policy: ModelPolicyDto,
    pub(super) gateway_default: Option<String>,
    pub(super) entries: Vec<ModelPickerEntry>,
    pub(super) selected_provider: Option<String>,
    pub(super) filter: Entity<InputState>,
    pub(super) custom_model: Entity<InputState>,
    pub(super) reduce_motion: bool,
    pub(super) _filter_sub: Subscription,
}

pub(super) fn open_agent_model_sheet(window: &mut Window, cx: &mut App, init: AgentModelSheetInit) {
    let filter = cx.new(|cx| {
        InputState::new(window, cx).placeholder("搜索模型名称或供应商（如 claude / ZenMux）…")
    });
    let custom_model = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(init.policy.default_model.clone().unwrap_or_default())
            .placeholder("手动填写模型 ID，或用 供应商/模型 指定来源")
    });
    let focus_target = filter.clone();
    let title = format!("选择 {} 默认模型", init.agent_name);
    let view = cx.new(|cx: &mut Context<AgentDefaultModelSheet>| {
        let filter_sub = cx.subscribe_in(&filter, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        AgentDefaultModelSheet {
            tx: init.tx,
            plugin_id: init.plugin_id,
            agent_name: init.agent_name,
            policy: init.policy,
            model_policy: init.model_policy,
            gateway_default: init.gateway_default,
            entries: init.entries,
            selected_provider: None,
            filter,
            custom_model,
            reduce_motion: init.reduce_motion,
            _filter_sub: filter_sub,
        }
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(540.))
            .overlay_closable(true)
            .title(title.clone())
            .child(view.clone())
    });
}

impl AgentDefaultModelSheet {
    fn save_choice(&self, choice: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let (next_policy, next_mp) = apply_agent_model_choice(
            &self.plugin_id,
            &self.policy,
            &self.model_policy,
            self.gateway_default.as_deref(),
            &self.entries,
            choice,
        );
        if next_mp != self.model_policy {
            let _ = self.tx.send(Command::SaveModelPolicy(next_mp));
        }
        let _ = self.tx.send(Command::SaveAgentSyncPolicy {
            plugin_id: self.plugin_id.clone(),
            policy: next_policy,
        });
        window.close_sheet(cx);
    }

    fn provider_filters(&self) -> Vec<(String, String)> {
        let mut map = BTreeMap::new();
        for entry in &self.entries {
            if !entry.provider_id.is_empty() {
                let lbl = if entry.provider_label.is_empty() {
                    entry.provider_id.clone()
                } else {
                    entry.provider_label.clone()
                };
                map.entry(entry.provider_id.clone()).or_insert(lbl);
            }
        }
        map.into_iter().collect()
    }
}

impl Render for AgentDefaultModelSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let active_bg = cx.theme().sidebar_accent;
        let active_fg = cx.theme().sidebar_accent_foreground;
        let subtle_bg = cx.theme().muted;
        let hover_bg = cx.theme().list_hover;
        let border = cx.theme().border;
        let mono_family = cx.theme().mono_font_family.clone();

        let query_terms: Vec<String> = self
            .filter
            .read(cx)
            .value()
            .split_whitespace()
            .map(str::to_lowercase)
            .filter(|s| !s.is_empty())
            .collect();
        let current = self
            .policy
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let provider_filters = self.provider_filters();
        let filtered: Vec<&ModelPickerEntry> = self
            .entries
            .iter()
            .filter(|entry| {
                if let Some(pid) = self.selected_provider.as_deref()
                    && entry.provider_id != pid
                {
                    return false;
                }
                if query_terms.is_empty() {
                    return true;
                }
                let hay = format!(
                    "{} {} {} {}",
                    entry.id.to_lowercase(),
                    entry.display_model.to_lowercase(),
                    entry.provider_id.to_lowercase(),
                    entry.provider_label.to_lowercase(),
                );
                query_terms.iter().all(|t| hay.contains(t))
            })
            .collect();

        let mut filter_pills = div().flex().flex_wrap().items_center().gap(px(6.)).child({
            let active = self.selected_provider.is_none();
            div()
                .id("model-sheet-prov-all")
                .h(px(28.))
                .px(px(12.))
                .rounded_full()
                .cursor_pointer()
                .bg(if active { active_bg } else { subtle_bg })
                .hover(move |d| d.bg(if active { active_bg } else { hover_bg }))
                .flex()
                .items_center()
                .child(
                    div()
                        .text_sm()
                        .text_color(if active { active_fg } else { fg })
                        .font_weight(weight(if active { 600 } else { 500 }))
                        .child("全部来源"),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.selected_provider = None;
                    cx.notify();
                }))
        });

        for (idx, (pid, lbl)) in provider_filters.iter().enumerate() {
            let active = self.selected_provider.as_deref() == Some(pid.as_str());
            let pid_click = pid.clone();
            filter_pills = filter_pills.child(
                div()
                    .id(SharedString::from(format!("model-sheet-prov-{idx}")))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if active { active_bg } else { subtle_bg })
                    .hover(move |d| d.bg(if active { active_bg } else { hover_bg }))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .text_color(if active { active_fg } else { fg })
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .child(lbl.clone()),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.selected_provider = Some(pid_click.clone());
                        cx.notify();
                    })),
            );
        }

        let follow_label = match &self.gateway_default {
            Some(gw) => {
                if let Some(found) = resolve_model_entry(gw, &self.entries) {
                    format!("跟随默认模型（{}）", found.inline_label())
                } else {
                    format!("跟随默认模型（{gw}）")
                }
            }
            None => "跟随默认模型".to_string(),
        };

        let follow_selected = current.is_none();
        let mut list_items = div().w_full().flex().flex_col().child(
            div()
                .id("agent-model-sheet-follow")
                .flex_shrink_0()
                .px(px(14.))
                .py(px(11.))
                .cursor_pointer()
                .bg(if follow_selected {
                    active_bg
                } else {
                    Hsla::transparent_black()
                })
                .hover(move |d| d.bg(if follow_selected { active_bg } else { hover_bg }))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .text_sm()
                        .font_weight(weight(if follow_selected { 600 } else { 500 }))
                        .text_color(if follow_selected { active_fg } else { fg })
                        .child(follow_label),
                )
                .when(follow_selected, |d| {
                    d.child(
                        Icon::new(IconName::Check)
                            .size(px(14.))
                            .text_color(active_fg),
                    )
                })
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.save_choice(None, window, cx);
                })),
        );

        if filtered.is_empty() {
            list_items = list_items
                .child(div().flex_shrink_0().h(px(1.)).bg(border))
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(14.))
                        .py(px(16.))
                        .text_sm()
                        .text_color(muted)
                        .child("没有找到匹配的模型，可更换关键词或在下方手动填写模型 ID。"),
                );
        } else {
            for (idx, entry) in filtered.into_iter().enumerate() {
                let is_selected = current.is_some_and(|cur| entry.matches_model_id(cur));
                let is_gw = self
                    .gateway_default
                    .as_deref()
                    .is_some_and(|gw| entry.matches_model_id(gw));
                let picked = entry.id.clone();

                let mut meta_parts = Vec::new();
                if !entry.provider_label.is_empty() {
                    meta_parts.push(entry.provider_label.clone());
                }
                if let Some(ctx) = entry.effective_context {
                    if entry.context_capped {
                        meta_parts.push(format!("{} 上下文（已限额）", format_context_tokens(ctx)));
                    } else {
                        meta_parts.push(format!("{} 上下文", format_context_tokens(ctx)));
                    }
                }
                if !entry.reasoning_efforts.is_empty() {
                    meta_parts.push(format!("{} 档思考强度", entry.reasoning_efforts.len()));
                }
                if is_gw {
                    meta_parts.push("当前默认".to_string());
                }
                let meta_line = meta_parts.join(" · ");

                list_items = list_items
                    .child(div().flex_shrink_0().h(px(1.)).bg(border))
                    .child(
                        div()
                            .id(SharedString::from(format!("agent-model-opt-{idx}")))
                            .debug_selector(move || format!("agent-model-opt-{idx}"))
                            .flex_shrink_0()
                            .px(px(14.))
                            .py(px(10.))
                            .cursor_pointer()
                            .bg(if is_selected {
                                active_bg
                            } else {
                                Hsla::transparent_black()
                            })
                            .hover(move |d| d.bg(if is_selected { active_bg } else { hover_bg }))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_family(mono_family.clone())
                                            .font_weight(weight(if is_selected {
                                                600
                                            } else {
                                                500
                                            }))
                                            .text_color(if is_selected { active_fg } else { fg })
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(entry.id.clone()),
                                    )
                                    .when(!meta_line.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .text_sm()
                                                .text_color(if is_selected {
                                                    active_fg
                                                } else {
                                                    muted
                                                })
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .child(meta_line),
                                        )
                                    }),
                            )
                            .when(is_selected, |d| {
                                d.child(
                                    Icon::new(IconName::Check)
                                        .size(px(14.))
                                        .text_color(active_fg),
                                )
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.save_choice(Some(picked.clone()), window, cx);
                            })),
                    );
            }
        }

        let list = div()
            .w_full()
            .max_h(px(330.))
            .rounded(px(12.))
            .bg(subtle_bg)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(bounded_scroll_box("agent-model-sheet-list", 330.).child(list_items));

        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .child(div().text_sm().text_color(muted).child(format!(
                "仅调整 {} 的默认模型，不影响其他工具或全局默认模型。",
                self.agent_name
            )))
            .child(Input::new(&self.filter))
            .when(!provider_filters.is_empty(), |d| d.child(filter_pills))
            .child(list)
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(border)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().text_sm().text_color(fg).child("或手动指定模型 ID"))
                    .child(Input::new(&self.custom_model))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("agent-model-sheet-cancel")
                                    .label("取消")
                                    .ghost()
                                    .on_click(|_, window, cx| window.close_sheet(cx)),
                            )
                            .child(
                                Button::new("agent-model-sheet-apply-custom")
                                    .label("使用此模型")
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let val = this.custom_model.read(cx).value().to_string();
                                        this.save_choice(Some(val), window, cx);
                                    })),
                            ),
                    ),
            );

        animate_sheet_enter(body, "agent-model-sheet-body", self.reduce_motion)
    }
}
