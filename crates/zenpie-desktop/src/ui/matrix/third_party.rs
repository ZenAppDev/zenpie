//! `zenpie-decl 1.1` 第三方扩展能力通用视图（含 `StatusView.notices`、`StatusItem.mono` 与 `ActionSpec` 确认表单）。

use std::collections::BTreeMap;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_decl::{ActionSpec, ActionStyle, FieldKind, StatusTone};

use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, empty_state_card, hairline_h, label, mask_account, mono_text, padded_page,
    page_header_bar, pointer_on_hover, scroll_column, section_divider, state_layer_hover,
    status_color, tonal_section, weight,
};

/// 第三方扩展能力页待确认操作表单状态。
pub(super) struct ThirdPartyPendingAction {
    plugin_id: String,
    action: ActionSpec,
    text_inputs: BTreeMap<String, String>,
    bool_inputs: BTreeMap<String, bool>,
    select_inputs: BTreeMap<String, String>,
}

fn build_third_party_pending_action(
    plugin_id: String,
    action: ActionSpec,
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
                text_inputs.insert(f.key.clone(), def);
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
    pub(super) fn live_third_party_capability(&mut self, ui: &mut Ui<'_>, plugin: &str) {
        let p = *self.palette();
        let hide_accounts = self.hide_accounts();
        let title = self
            .capabilities
            .iter()
            .find(|c| c.plugin_id == plugin)
            .map(|c| c.label.clone())
            .unwrap_or_else(|| plugin.to_string());

        let Some(live) = self.live.as_ref() else {
            return;
        };

        let describe = live.plugin_ui_cache.get(plugin).cloned();
        let status_view = live
            .plugin_status_views
            .get(plugin)
            .cloned()
            .or_else(|| describe.as_ref().and_then(|d| d.status.clone()));
        let loading = live.plugin_ui_loading.contains(plugin);
        let err = live.plugin_ui_errors.get(plugin).cloned();

        let mut all_actions: Vec<ActionSpec> = Vec::new();
        if let Some(desc) = &describe {
            all_actions.extend(desc.actions.iter().cloned());
            if let Some(schema) = &desc.config_schema {
                for act in &schema.actions {
                    if !all_actions.iter().any(|a| a.id == act.id) {
                        all_actions.push(act.clone());
                    }
                }
            }
        }

        let mut refresh_clicked = false;
        let mut invoke_direct: Option<String> = None;
        let mut start_pending: Option<ActionSpec> = None;
        let mut cancel_pending = false;
        let mut confirm_pending = false;

        padded_page(ui).gap(16.0).children(|ui| {
            page_header_bar(ui, &p, &title, None, |ui| {
                if ui.button("刷新").outline().small().clicked() {
                    refresh_clicked = true;
                }
            });

            scroll_column(ui).gap(16.0).children(|ui| {
                if loading {
                    tonal_section(ui, &p).p(20.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在加载扩展界面…");
                    });
                } else if let Some(err_msg) = &err {
                    tonal_section(ui, &p).p(20.0).gap(8.0).children(|ui| {
                        label(ui, type_scale::GROUP, p.error, "无法加载扩展信息");
                        label(ui, type_scale::SUB, p.text_secondary, err_msg);
                    });
                } else if let Some(view) = &status_view {
                    let overall = match view.tone {
                        StatusTone::Ok => Status::Ok,
                        StatusTone::Warn => Status::Warn,
                        StatusTone::Error => Status::Error,
                        _ => Status::Idle,
                    };
                    tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
                        if let Some(summary) =
                            view.summary.as_deref().filter(|s| !s.trim().is_empty())
                        {
                            ui.row().items_center().gap(8.0).children(|ui| {
                                dot(ui, &p, overall);
                                label(ui, type_scale::BODY, p.text_primary, summary)
                                    .font_weight(weight(600));
                            });
                        }
                        for (idx, item) in view.items.iter().enumerate() {
                            let st = match item.tone {
                                StatusTone::Ok => Status::Ok,
                                StatusTone::Warn => Status::Warn,
                                StatusTone::Error => Status::Error,
                                _ => Status::Idle,
                            };
                            let show_dot =
                                !matches!(item.tone, StatusTone::Neutral | StatusTone::Unknown);
                            let val_text = mask_account(&item.value, hide_accounts);
                            let val_color = if show_dot {
                                status_color(&p, st)
                            } else {
                                p.text_primary
                            };
                            if idx > 0 || view.summary.is_some() {
                                hairline_h(ui, &p);
                            }
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .children(|ui| {
                                    label(ui, type_scale::SUB, p.text_secondary, &item.label);
                                    ui.row().items_center().gap(6.0).children(|ui| {
                                        if show_dot {
                                            dot(ui, &p, st);
                                        }
                                        if item.mono {
                                            mono_text(ui, val_color, &val_text);
                                        } else {
                                            label(ui, type_scale::BODY, val_color, &val_text);
                                        }
                                    });
                                });
                        }
                        for notice in &view.notices {
                            if !notice.trim().is_empty() {
                                label(ui, type_scale::SUB, p.warn, notice);
                            }
                        }
                    });
                } else {
                    empty_state_card(
                        ui,
                        &p,
                        IconName::Modules,
                        "暂无扩展内容",
                        "点击右上角刷新以读取该扩展的最新状态。",
                        |_| {},
                    );
                }

                if !all_actions.is_empty() {
                    section_divider(ui, &p);
                    tonal_section(ui, &p).p(18.0).gap(10.0).children(|ui| {
                        label(ui, type_scale::GROUP, p.text_primary, "可用操作");
                        ui.row().w_fill().flex_wrap().gap(8.0).children(|ui| {
                            for act in &all_actions {
                                let act_label = if act.label.trim().is_empty() {
                                    act.id.as_str()
                                } else {
                                    act.label.as_str()
                                };
                                let btn = ui.button(act_label).small();
                                let clicked = match act.style {
                                    ActionStyle::Primary => btn.primary().clicked(),
                                    ActionStyle::Danger => btn.danger().clicked(),
                                    ActionStyle::Default | ActionStyle::Unknown | _ => {
                                        btn.outline().clicked()
                                    }
                                };
                                if clicked {
                                    if act.confirm.is_some() || !act.inputs.is_empty() {
                                        start_pending = Some(act.clone());
                                    } else {
                                        invoke_direct = Some(act.id.clone());
                                    }
                                }
                            }
                        });

                        if let Some(pending) = self
                            .matrix_search
                            .third_party_action
                            .as_mut()
                            .filter(|pa| pa.plugin_id == plugin)
                        {
                            let (cancel, confirm) =
                                render_third_party_confirm_panel(ui, &p, pending);
                            cancel_pending = cancel;
                            confirm_pending = confirm;
                        }
                    });
                }
            });
        });

        if refresh_clicked && let Some(live) = &self.live {
            let _ = live.tx.send(Command::LoadPluginUi(plugin.to_string()));
        }
        if let Some(act) = start_pending {
            self.matrix_search.third_party_action =
                Some(build_third_party_pending_action(plugin.to_string(), act));
        } else if let Some(act_id) = invoke_direct {
            self.matrix_search.third_party_action = None;
            if let Some(live) = &self.live {
                let _ = live.tx.send(Command::InvokePluginAction {
                    plugin_id: plugin.to_string(),
                    action_id: act_id,
                    payload: serde_json::json!({}),
                });
            }
        }
        if cancel_pending {
            self.matrix_search.third_party_action = None;
        }
        if confirm_pending && let Some(pa) = self.matrix_search.third_party_action.take() {
            let mut map = serde_json::Map::new();
            for (k, v) in &pa.text_inputs {
                map.insert(k.clone(), serde_json::Value::String(v.trim().to_string()));
            }
            for (k, &b) in &pa.bool_inputs {
                map.insert(k.clone(), serde_json::Value::Bool(b));
            }
            for (k, s) in &pa.select_inputs {
                map.insert(k.clone(), serde_json::Value::String(s.clone()));
            }
            if let Some(live) = &self.live {
                let _ = live.tx.send(Command::InvokePluginAction {
                    plugin_id: pa.plugin_id,
                    action_id: pa.action.id,
                    payload: serde_json::Value::Object(map),
                });
            }
        }
    }
}

fn render_third_party_confirm_panel(
    ui: &mut Ui<'_>,
    p: &Palette,
    pending: &mut ThirdPartyPendingAction,
) -> (bool, bool) {
    let confirm_msg = pending
        .action
        .confirm
        .clone()
        .unwrap_or_else(|| format!("确认执行「{}」？", pending.action.label));
    let mut cancelled = false;
    let mut confirmed = false;

    ui.column()
        .w_fill()
        .p(12.0)
        .rounded(10.0)
        .bg(c(p.surface_container_high))
        .gap(8.0)
        .children(|ui| {
            label(ui, type_scale::BODY, p.text_primary, &confirm_msg);

            for field in &pending.action.inputs {
                let flabel = if field.label.trim().is_empty() {
                    field.key.as_str()
                } else {
                    field.label.as_str()
                };
                if let Some(val) = pending.text_inputs.get_mut(&field.key) {
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, flabel);
                        let ph = field.placeholder.as_deref().unwrap_or("");
                        ui.text_input(val).placeholder(ph);
                    });
                } else if let Some(checked) = pending.bool_inputs.get_mut(&field.key) {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, flabel);
                            ui.switch(checked, "");
                        });
                } else if let (FieldKind::Select { options }, Some(cur_val)) =
                    (&field.kind, pending.select_inputs.get_mut(&field.key))
                {
                    let hover_bg = state_layer_hover(p, false);
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, flabel);
                        ui.row().w_fill().flex_wrap().gap(6.0).children(|ui| {
                            for opt in options {
                                let active = *cur_val == opt.value;
                                let opt_label = if opt.label.trim().is_empty() {
                                    opt.value.as_str()
                                } else {
                                    opt.label.as_str()
                                };
                                let (_, resp) = ui
                                    .row()
                                    .h(28.0)
                                    .px(10.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .bg(c(if active {
                                        p.primary_container
                                    } else {
                                        p.surface_container
                                    }))
                                    .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
                                    .items_center()
                                    .children_with_response(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            if active {
                                                p.on_primary_container
                                            } else {
                                                p.text_primary
                                            },
                                            opt_label,
                                        )
                                        .font_weight(weight(if active { 600 } else { 400 }));
                                    });
                                pointer_on_hover(ui, &resp);
                                if resp.clicked() {
                                    *cur_val = opt.value.clone();
                                }
                            }
                        });
                    });
                }
            }

            ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                if ui.button("取消").ghost().small().clicked() {
                    cancelled = true;
                }
                if ui.button("确认执行").primary().small().clicked() {
                    confirmed = true;
                }
            });
        });

    (cancelled, confirmed)
}
