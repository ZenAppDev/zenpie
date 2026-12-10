//! `zenpie-decl 1.1` 第三方扩展能力通用视图（含 `StatusView.notices`、`StatusItem.mono` 与 `ActionSpec` 确认表单）。

use std::collections::BTreeMap;

use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_decl::{ActionSpec, ActionStyle, FieldKind, StatusTone};

use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, empty_state_card, hairline_h, mask_account, mono, page_header_bar, scroll_column,
    section_divider, status_color, text, tonal_section, weight,
};
use crate::ui::motion::state_layer_hover;
use crate::ui::state::LiveMatrix;

/// 第三方扩展能力页待确认操作表单状态。
pub(in crate::ui) struct ThirdPartyPendingAction {
    plugin_id: String,
    action: ActionSpec,
    text_inputs: BTreeMap<String, Entity<InputState>>,
    bool_inputs: BTreeMap<String, bool>,
    select_inputs: BTreeMap<String, String>,
}

fn build_third_party_pending_action(
    plugin_id: String,
    action: ActionSpec,
    window: &mut Window,
    cx: &mut App,
) -> ThirdPartyPendingAction {
    let mut text_inputs = BTreeMap::new();
    let mut bool_inputs = BTreeMap::new();
    let mut select_inputs = BTreeMap::new();
    for f in &action.inputs {
        match &f.kind {
            FieldKind::Bool => {
                let def = f
                    .default
                    .as_ref()
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                bool_inputs.insert(f.key.clone(), def);
            }
            FieldKind::Select { options } => {
                let def = f
                    .default
                    .as_ref()
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
                    .or_else(|| options.first().map(|o| o.value.clone()))
                    .unwrap_or_default();
                select_inputs.insert(f.key.clone(), def);
            }
            _ => {
                let def = match f.default.as_ref() {
                    Some(serde_json::Value::String(s)) => s.clone(),
                    Some(serde_json::Value::Number(n)) => n.to_string(),
                    _ => String::new(),
                };
                let ph = f.placeholder.clone().unwrap_or_default();
                let ent = cx.new(|cx| {
                    InputState::new(window, cx)
                        .default_value(def)
                        .placeholder(ph)
                });
                text_inputs.insert(f.key.clone(), ent);
            }
        }
    }
    ThirdPartyPendingAction {
        plugin_id,
        action,
        text_inputs,
        bool_inputs,
        select_inputs,
    }
}

impl ShellView {
    /// Clean generic view for third-party community capability plugins (`zenpie-decl 1.1`).
    pub(super) fn live_third_party_capability(
        &self,
        live: &LiveMatrix,
        plugin: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let title = self
            .capabilities
            .iter()
            .find(|c| c.plugin_id == plugin)
            .map(|c| c.label.clone())
            .unwrap_or_else(|| plugin.to_string());

        let describe = live.plugin_ui_cache.get(plugin);
        let status_view = live
            .plugin_status_views
            .get(plugin)
            .or_else(|| describe.and_then(|d| d.status.as_ref()));
        let loading = live.plugin_ui_loading.contains(plugin);
        let err = live.plugin_ui_errors.get(plugin);

        let pid_refresh = plugin.to_string();
        let mut body = scroll_column("third-party-cap-scroll").gap(px(16.));

        if loading {
            body = body.child(tonal_section(p).p(px(20.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "正在加载扩展界面…",
            )));
        } else if let Some(err_msg) = err {
            body = body.child(
                tonal_section(p)
                    .p(px(20.))
                    .gap(px(8.))
                    .child(text(type_scale::GROUP, p.error, "无法加载扩展信息"))
                    .child(text(type_scale::SUB, p.text_secondary, err_msg.clone())),
            );
        } else if let Some(view) = status_view {
            let overall = match view.tone {
                StatusTone::Ok => Status::Ok,
                StatusTone::Warn => Status::Warn,
                StatusTone::Error => Status::Error,
                _ => Status::Idle,
            };
            let mut card = tonal_section(p).p(px(20.)).gap(px(12.));
            if let Some(summary) = view.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(dot(p, overall))
                        .child(
                            text(type_scale::BODY, p.text_primary, summary.to_string())
                                .font_weight(weight(600)),
                        ),
                );
            }
            for (idx, item) in view.items.iter().enumerate() {
                let st = match item.tone {
                    StatusTone::Ok => Status::Ok,
                    StatusTone::Warn => Status::Warn,
                    StatusTone::Error => Status::Error,
                    _ => Status::Idle,
                };
                let show_dot = !matches!(item.tone, StatusTone::Neutral | StatusTone::Unknown);
                let val_text = mask_account(&item.value, self.hide_accounts());
                let val_color = if show_dot {
                    status_color(p, st)
                } else {
                    p.text_primary
                };
                if idx > 0 || view.summary.is_some() {
                    card = card.child(hairline_h(p));
                }
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(text(type_scale::SUB, p.text_secondary, item.label.clone()))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when(show_dot, |d| d.child(dot(p, st)))
                                .child(if item.mono {
                                    mono(val_color, val_text, cx)
                                } else {
                                    text(type_scale::BODY, val_color, val_text)
                                }),
                        ),
                );
            }
            for notice in &view.notices {
                if !notice.trim().is_empty() {
                    card = card.child(text(type_scale::SUB, p.warn, notice.clone()));
                }
            }
            body = body.child(card);
        } else {
            body = body.child(empty_state_card(
                p,
                IconName::Frame,
                "暂无扩展内容",
                "点击右上角刷新以读取该扩展的最新状态。",
                None,
            ));
        }

        let mut all_actions: Vec<ActionSpec> = Vec::new();
        if let Some(desc) = describe {
            all_actions.extend(desc.actions.iter().cloned());
            if let Some(schema) = &desc.config_schema {
                for act in &schema.actions {
                    if !all_actions.iter().any(|a| a.id == act.id) {
                        all_actions.push(act.clone());
                    }
                }
            }
        }

        if !all_actions.is_empty() {
            let mut action_row = div().flex().flex_wrap().gap(px(8.));
            for act in all_actions {
                let pid_act = plugin.to_string();
                let act_clone = act.clone();
                let label = if act.label.trim().is_empty() {
                    act.id.clone()
                } else {
                    act.label.clone()
                };
                let btn = Button::new(SharedString::from(format!("cap-act-{plugin}-{}", act.id)))
                    .label(label)
                    .compact();
                let styled = match act.style {
                    ActionStyle::Primary => btn.primary(),
                    ActionStyle::Danger => btn.danger().outline(),
                    ActionStyle::Default | ActionStyle::Unknown | _ => btn.outline(),
                };
                action_row =
                    action_row.child(styled.on_click(cx.listener(move |this, _, window, cx| {
                        if act_clone.confirm.is_some() || !act_clone.inputs.is_empty() {
                            let pending = build_third_party_pending_action(
                                pid_act.clone(),
                                act_clone.clone(),
                                window,
                                cx,
                            );
                            *this.third_party_action.borrow_mut() = Some(pending);
                        } else {
                            *this.third_party_action.borrow_mut() = None;
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::InvokePluginAction {
                                    plugin_id: pid_act.clone(),
                                    action_id: act_clone.id.clone(),
                                    payload: serde_json::json!({}),
                                });
                            }
                        }
                        cx.notify();
                    })));
            }

            let mut actions_box = tonal_section(p)
                .p(px(18.))
                .gap(px(10.))
                .child(text(type_scale::GROUP, p.text_primary, "可用操作"))
                .child(action_row);

            if let Some(pending) = self
                .third_party_action
                .borrow()
                .as_ref()
                .filter(|pa| pa.plugin_id == plugin)
            {
                actions_box =
                    actions_box.child(self.render_third_party_confirm_panel(plugin, pending, cx));
            }
            body = body.child(section_divider(p)).child(actions_box);
        }

        self.padded()
            .gap(px(16.))
            .child(page_header_bar(
                p,
                title,
                None,
                Some(
                    Button::new("cap-refresh")
                        .label("刷新")
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::LoadPluginUi(pid_refresh.clone()));
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            ))
            .child(body)
            .into_any_element()
    }

    fn render_third_party_confirm_panel(
        &self,
        plugin: &str,
        pending: &ThirdPartyPendingAction,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let confirm_msg = pending
            .action
            .confirm
            .clone()
            .unwrap_or_else(|| format!("确认执行「{}」？", pending.action.label));
        let mut confirm_panel = div()
            .p(px(12.))
            .rounded(px(10.))
            .bg(c(p.surface_container_high))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(text(type_scale::BODY, p.text_primary, confirm_msg));

        for field in &pending.action.inputs {
            let flabel = if field.label.trim().is_empty() {
                field.key.clone()
            } else {
                field.label.clone()
            };
            if let Some(ent) = pending.text_inputs.get(&field.key) {
                confirm_panel = confirm_panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(text(type_scale::SUB, p.text_secondary, flabel))
                        .child(Input::new(ent)),
                );
            } else if let Some(&checked) = pending.bool_inputs.get(&field.key) {
                let k = field.key.clone();
                confirm_panel = confirm_panel.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(text(type_scale::SUB, p.text_secondary, flabel))
                        .child(
                            Switch::new(SharedString::from(format!("cap-act-bool-{plugin}-{k}")))
                                .checked(checked)
                                .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                    if let Some(pa) = this.third_party_action.borrow_mut().as_mut()
                                    {
                                        pa.bool_inputs.insert(k.clone(), *v);
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            } else if let (FieldKind::Select { options }, Some(cur_val)) =
                (&field.kind, pending.select_inputs.get(&field.key))
            {
                let hover_bg = state_layer_hover(p, false);
                let mut pills = div().flex().flex_wrap().gap(px(6.));
                for opt in options {
                    let active = cur_val == &opt.value;
                    let k = field.key.clone();
                    let val = opt.value.clone();
                    let opt_label = if opt.label.trim().is_empty() {
                        opt.value.clone()
                    } else {
                        opt.label.clone()
                    };
                    pills =
                        pills.child(
                            div()
                                .id(SharedString::from(format!(
                                    "cap-act-sel-{plugin}-{}-{}",
                                    field.key, opt.value
                                )))
                                .h(px(28.))
                                .px(px(10.))
                                .rounded(px(size::COMPACT_TRACK_RADIUS))
                                .cursor_pointer()
                                .bg(if active {
                                    c(p.primary_container)
                                } else {
                                    c(p.surface_container_high)
                                })
                                .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                                .flex()
                                .items_center()
                                .child(
                                    text(
                                        type_scale::SUB,
                                        if active {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        },
                                        opt_label,
                                    )
                                    .font_weight(weight(if active { 600 } else { 400 })),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    if let Some(pa) = this.third_party_action.borrow_mut().as_mut()
                                    {
                                        pa.select_inputs.insert(k.clone(), val.clone());
                                    }
                                    cx.notify();
                                })),
                        );
                }
                confirm_panel = confirm_panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(text(type_scale::SUB, p.text_secondary, flabel))
                        .child(pills),
                );
            }
        }

        confirm_panel.child(
            div()
                .flex()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("cap-act-cancel")
                        .label("取消")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            *this.third_party_action.borrow_mut() = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("cap-act-confirm")
                        .label("确认执行")
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let Some(pa) = this.third_party_action.borrow_mut().take() else {
                                return;
                            };
                            let mut map = serde_json::Map::new();
                            for (k, ent) in &pa.text_inputs {
                                map.insert(
                                    k.clone(),
                                    serde_json::Value::String(
                                        ent.read(cx).value().trim().to_string(),
                                    ),
                                );
                            }
                            for (k, &b) in &pa.bool_inputs {
                                map.insert(k.clone(), serde_json::Value::Bool(b));
                            }
                            for (k, s) in &pa.select_inputs {
                                map.insert(k.clone(), serde_json::Value::String(s.clone()));
                            }
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::InvokePluginAction {
                                    plugin_id: pa.plugin_id,
                                    action_id: pa.action.id,
                                    payload: serde_json::Value::Object(map),
                                });
                            }
                            cx.notify();
                        })),
                ),
        )
    }
}
