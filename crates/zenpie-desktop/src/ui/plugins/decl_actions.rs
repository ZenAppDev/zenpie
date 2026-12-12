//! `zenpie-decl 1.1` `ActionSpec` 动作面板、强类型参数构建与通用结果面板渲染层（CPUI 即时模式）。

use std::collections::BTreeMap;
use std::time::Duration;

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::{Map, Value};
use zenpie_decl::{ActionSpec, ActionStyle, FieldKind, FieldSpec};

use super::decl_merge::{is_field_visible, parse_string_list};
use super::decl_nodes::render_decl_key_value_row;
use super::inspector::PluginInspectorState;
use super::search::record_debug_bounds;
use crate::pages::Status;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, hairline_h, label, mask_account, mono_text, pointer_on_hover, state_layer_hover,
    status_pill, tonal_section, weight,
};

const ACTION_RESULT_ARRAY_LIMIT: usize = 12;
const ACTION_RESULT_JSON_MAX_CHARS: usize = 1600;

fn build_action_inputs_preview(
    inputs: &[FieldSpec],
    text_inputs: &BTreeMap<String, String>,
    bool_inputs: &BTreeMap<String, bool>,
    select_inputs: &BTreeMap<String, String>,
) -> Map<String, Value> {
    let mut preview = Map::new();
    for field in inputs {
        match &field.kind {
            FieldKind::Bool => {
                if let Some(&v) = bool_inputs.get(&field.key) {
                    preview.insert(field.key.clone(), Value::Bool(v));
                }
            }
            FieldKind::Select { .. } => {
                if let Some(v) = select_inputs.get(&field.key) {
                    preview.insert(field.key.clone(), Value::String(v.trim().to_string()));
                }
            }
            FieldKind::Integer { .. } => {
                if let Some(v) = text_inputs.get(&field.key) {
                    let trimmed = v.trim();
                    if let Ok(n) = trimmed.parse::<i64>() {
                        preview.insert(field.key.clone(), Value::from(n));
                    } else {
                        preview.insert(field.key.clone(), Value::String(trimmed.to_string()));
                    }
                }
            }
            FieldKind::Number { .. } => {
                if let Some(v) = text_inputs.get(&field.key) {
                    let trimmed = v.trim();
                    if let Ok(n) = trimmed.parse::<f64>()
                        && n.is_finite()
                    {
                        preview.insert(field.key.clone(), Value::from(n));
                    } else {
                        preview.insert(field.key.clone(), Value::String(trimmed.to_string()));
                    }
                }
            }
            FieldKind::StringList => {
                if let Some(v) = text_inputs.get(&field.key) {
                    let items = parse_string_list(v);
                    preview.insert(
                        field.key.clone(),
                        Value::Array(items.into_iter().map(Value::String).collect()),
                    );
                }
            }
            FieldKind::JsonObject => {
                if let Some(v) = text_inputs.get(&field.key)
                    && let Ok(parsed) = serde_json::from_str::<Value>(v.trim())
                    && parsed.is_object()
                {
                    preview.insert(field.key.clone(), parsed);
                }
            }
            _ => {
                if let Some(v) = text_inputs.get(&field.key) {
                    preview.insert(field.key.clone(), Value::String(v.trim().to_string()));
                }
            }
        }
    }
    preview
}

pub(super) fn build_typed_action_payload(
    inputs: &[FieldSpec],
    text_inputs: &BTreeMap<String, String>,
    bool_inputs: &BTreeMap<String, bool>,
    select_inputs: &BTreeMap<String, String>,
) -> Result<Value, String> {
    let preview = build_action_inputs_preview(inputs, text_inputs, bool_inputs, select_inputs);
    let mut map = Map::new();
    for field in inputs {
        if !is_field_visible(field, &preview) {
            continue;
        }
        let flabel = if field.label.trim().is_empty() {
            field.key.as_str()
        } else {
            field.label.as_str()
        };
        match &field.kind {
            FieldKind::Bool => {
                let v = bool_inputs.get(&field.key).copied().unwrap_or(false);
                map.insert(field.key.clone(), Value::Bool(v));
            }
            FieldKind::Select { .. } => {
                let v = select_inputs
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if field.required && v.is_empty() {
                    return Err(format!("请选择「{flabel}」"));
                }
                if !v.is_empty() {
                    map.insert(field.key.clone(), Value::String(v));
                }
            }
            FieldKind::Integer { min, max } => {
                let raw = text_inputs
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if raw.is_empty() {
                    if field.required {
                        return Err(format!("请填写「{flabel}」"));
                    }
                    continue;
                }
                let n = raw
                    .parse::<i64>()
                    .map_err(|_| format!("「{flabel}」需要填写整数"))?;
                if let Some(lo) = min
                    && n < *lo
                {
                    return Err(format!("「{flabel}」不能小于 {lo}"));
                }
                if let Some(hi) = max
                    && n > *hi
                {
                    return Err(format!("「{flabel}」不能大于 {hi}"));
                }
                map.insert(field.key.clone(), Value::from(n));
            }
            FieldKind::Number { min, max } => {
                let raw = text_inputs
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if raw.is_empty() {
                    if field.required {
                        return Err(format!("请填写「{flabel}」"));
                    }
                    continue;
                }
                let n = raw
                    .parse::<f64>()
                    .map_err(|_| format!("「{flabel}」需要填写数字"))?;
                if !n.is_finite() {
                    return Err(format!("「{flabel}」必须是有效数字"));
                }
                if let Some(lo) = min
                    && n < *lo
                {
                    return Err(format!("「{flabel}」不能小于 {lo}"));
                }
                if let Some(hi) = max
                    && n > *hi
                {
                    return Err(format!("「{flabel}」不能大于 {hi}"));
                }
                map.insert(field.key.clone(), Value::from(n));
            }
            FieldKind::StringList => {
                let raw = text_inputs
                    .get(&field.key)
                    .map(String::as_str)
                    .unwrap_or_default();
                let items = parse_string_list(raw);
                if field.required && items.is_empty() {
                    return Err(format!("请至少填写一项「{flabel}」"));
                }
                map.insert(
                    field.key.clone(),
                    Value::Array(items.into_iter().map(Value::String).collect()),
                );
            }
            FieldKind::JsonObject => {
                let raw = text_inputs
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if raw.is_empty() {
                    if field.required {
                        return Err(format!("请填写「{flabel}」"));
                    }
                    continue;
                }
                let parsed: Value = serde_json::from_str(&raw)
                    .map_err(|e| format!("「{flabel}」JSON 格式有误：{e}"))?;
                if !parsed.is_object() {
                    return Err(format!("「{flabel}」需要填写 JSON 对象（{{ ... }}）"));
                }
                map.insert(field.key.clone(), parsed);
            }
            _ => {
                let raw = text_inputs
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if field.required && raw.is_empty() {
                    return Err(format!("请填写「{flabel}」"));
                }
                if !raw.is_empty() || field.required {
                    map.insert(field.key.clone(), Value::String(raw));
                }
            }
        }
    }
    Ok(Value::Object(map))
}

fn action_result_is_ok(value: &Value) -> bool {
    if let Some(obj) = value.as_object() {
        if let Some(ok) = obj.get("ok").and_then(Value::as_bool) {
            return ok;
        }
        if let Some(ok) = obj.get("success").and_then(Value::as_bool) {
            return ok;
        }
        if obj
            .get("error")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        {
            return false;
        }
    }
    true
}

fn action_result_headline(value: &Value, is_ok: bool) -> Option<String> {
    if let Some(obj) = value.as_object() {
        for key in if is_ok {
            ["message", "summary", "status", "error"]
        } else {
            ["error", "message", "summary", "status"]
        } {
            if let Some(s) = obj
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_string());
            }
        }
    } else if let Some(s) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    None
}

fn format_scalar_value(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Bool(b) => Some(if *b { "是".into() } else { "否".into() }),
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        _ => None,
    }
}

fn format_array_item_summary(item: &Value) -> String {
    if let Some(s) = format_scalar_value(item) {
        return s;
    }
    if let Some(obj) = item.as_object() {
        let title = [
            "title", "name", "label", "provider", "source", "model", "id",
        ]
        .iter()
        .find_map(|k| {
            obj.get(*k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
        let detail = [
            "snippet",
            "description",
            "url",
            "message",
            "error",
            "status",
        ]
        .iter()
        .find_map(|k| {
            obj.get(*k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
        return match (title, detail) {
            (Some(t), Some(d)) if t != d => format!("{t} — {d}"),
            (Some(t), _) => t.to_string(),
            (None, Some(d)) => d.to_string(),
            (None, None) => serde_json::to_string(item).unwrap_or_default(),
        };
    }
    serde_json::to_string(item).unwrap_or_default()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars).collect();
    format!("{prefix}\n…（共 {count} 字符，已截断）")
}

impl PluginInspectorState {
    pub(super) fn render_actions_section(
        &mut self,
        shell: &ShellView,
        ui: &mut Ui<'_>,
        all_actions: &[ActionSpec],
        clock_offset: Duration,
    ) {
        if all_actions.is_empty() {
            return;
        }
        let p = self.palette;
        let running_info = self.running_action_display();
        let any_running = running_info.is_some();
        let mut clicked_action: Option<ActionSpec> = None;
        let mut cancel_pending = false;
        let mut confirm_pending = false;

        tonal_section(ui, &p).p(14.0).gap(10.0).children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "快捷操作");

            ui.flow().w_fill().gap(8.0).children(|ui| {
                for act in all_actions {
                    let act_label = if act.label.trim().is_empty() {
                        act.id.as_str()
                    } else {
                        act.label.as_str()
                    };
                    let is_this_running =
                        running_info.as_ref().is_some_and(|(aid, _)| aid == &act.id);
                    let btn_text = if is_this_running {
                        format!("{act_label}…")
                    } else {
                        act_label.to_string()
                    };
                    let btn_resp = ui.key(format!("decl-act-{}", act.id), |ui| {
                        let btn = ui
                            .button(&btn_text)
                            .small()
                            .disabled(self.busy_saving || any_running);
                        let styled = match act.style {
                            ActionStyle::Primary => btn.primary(),
                            ActionStyle::Danger => btn.danger(),
                            ActionStyle::Default | ActionStyle::Unknown | _ => btn.outline(),
                        };
                        styled.response()
                    });
                    record_debug_bounds(
                        shell,
                        format!("decl-action-btn-{}", act.id),
                        btn_resp.rect(),
                    );
                    if btn_resp.clicked() && !self.busy_saving && !any_running {
                        clicked_action = Some(act.clone());
                    }
                }
            });

            if let Some((_, running_msg)) = &running_info {
                let (_, run_resp) = ui
                    .row()
                    .w_fill()
                    .px(10.0)
                    .py(8.0)
                    .rounded(8.0)
                    .bg(c(p.info_soft))
                    .items_center()
                    .gap(8.0)
                    .children_with_response(|ui| {
                        ui.icon(IconName::Refresh).size(13.0).text_color(c(p.info));
                        label(ui, type_scale::SUB, p.text_primary, running_msg).w_fill();
                    });
                record_debug_bounds(shell, "inspector-action-running", run_resp.rect());
            }

            if let Some(pending) = self.pending_action.as_mut() {
                let confirm_msg = pending
                    .action
                    .confirm
                    .clone()
                    .unwrap_or_else(|| format!("确认执行「{}」？", pending.action.label));
                let hover_bg = state_layer_hover(&p, false);
                let preview = build_action_inputs_preview(
                    &pending.action.inputs,
                    &pending.text_inputs,
                    &pending.bool_inputs,
                    &pending.select_inputs,
                );

                let (_, panel_resp) = ui
                    .column()
                    .w_fill()
                    .p(12.0)
                    .rounded(size::CARD_RADIUS)
                    .bg(c(p.surface_container_high))
                    .gap(8.0)
                    .children_with_response(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, &confirm_msg).w_fill();

                        for field in &pending.action.inputs {
                            if !is_field_visible(field, &preview) {
                                continue;
                            }
                            let flabel = if field.label.trim().is_empty() {
                                field.key.as_str()
                            } else {
                                field.label.as_str()
                            };
                            let ph = field.placeholder.as_deref().unwrap_or("");
                            ui.key(format!("act-in-{}", field.key), |ui| {
                                if let Some(val) = pending.text_inputs.get_mut(&field.key) {
                                    ui.column().w_fill().gap(4.0).children(|ui| {
                                        label(ui, type_scale::SUB, p.text_secondary, flabel)
                                            .w_fill();
                                        if matches!(
                                            field.kind,
                                            FieldKind::MultilineText
                                                | FieldKind::StringList
                                                | FieldKind::JsonObject
                                        ) {
                                            ui.textarea(val).h(72.0).placeholder(ph).w_fill();
                                        } else {
                                            ui.text_input(val).placeholder(ph).w_fill();
                                        }
                                    });
                                } else if let Some(checked) =
                                    pending.bool_inputs.get_mut(&field.key)
                                {
                                    ui.row()
                                        .w_fill()
                                        .items_center()
                                        .justify_between()
                                        .gap(8.0)
                                        .children(|ui| {
                                            label(ui, type_scale::SUB, p.text_secondary, flabel)
                                                .w_fill();
                                            ui.switch(checked, "");
                                        });
                                } else if let (FieldKind::Select { options }, Some(cur_val)) =
                                    (&field.kind, pending.select_inputs.get_mut(&field.key))
                                {
                                    ui.column().w_fill().gap(4.0).children(|ui| {
                                        label(ui, type_scale::SUB, p.text_secondary, flabel)
                                            .w_fill();
                                        ui.flow().w_fill().gap(6.0).children(|ui| {
                                            for opt in options {
                                                let active = cur_val.as_str() == opt.value.as_str();
                                                let opt_label = if opt.label.trim().is_empty() {
                                                    opt.value.as_str()
                                                } else {
                                                    opt.label.as_str()
                                                };
                                                let (_, resp) = ui.key(
                                                    format!("act-sel-{}-{}", field.key, opt.value),
                                                    |ui| {
                                                        ui.row()
                                                            .h(28.0)
                                                            .px(10.0)
                                                            .rounded(size::COMPACT_TRACK_RADIUS)
                                                            .bg(c(if active {
                                                                p.primary_container
                                                            } else {
                                                                p.surface_container
                                                            }))
                                                            .when(!active, |r| {
                                                                r.hover(|s| s.bg(hover_bg))
                                                            })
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
                                                                .font_weight(weight(if active {
                                                                    600
                                                                } else {
                                                                    400
                                                                }));
                                                            })
                                                    },
                                                );
                                                pointer_on_hover(ui, &resp);
                                                if resp.clicked() {
                                                    *cur_val = opt.value.clone();
                                                }
                                            }
                                        });
                                    });
                                }
                            });
                        }

                        ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                            if ui.button("取消").ghost().small().clicked() {
                                cancel_pending = true;
                            }
                            let conf_resp = ui
                                .button("确认执行")
                                .primary()
                                .small()
                                .disabled(self.busy_saving || any_running)
                                .response();
                            record_debug_bounds(shell, "decl-act-confirm", conf_resp.rect());
                            if conf_resp.clicked() && !self.busy_saving && !any_running {
                                confirm_pending = true;
                            }
                        });
                    });
                record_debug_bounds(shell, "inspector-pending-action-panel", panel_resp.rect());
            }
        });

        if let Some(act) = clicked_action {
            self.start_action_or_invoke(act, clock_offset);
        } else if cancel_pending {
            self.pending_action = None;
        } else if confirm_pending && let Some(pa) = self.pending_action.as_ref() {
            match build_typed_action_payload(
                &pa.action.inputs,
                &pa.text_inputs,
                &pa.bool_inputs,
                &pa.select_inputs,
            ) {
                Ok(payload) => {
                    let pa = self.pending_action.take().expect("checked");
                    let action_label = if pa.action.label.trim().is_empty() {
                        pa.action.id.clone()
                    } else {
                        pa.action.label.clone()
                    };
                    self.trigger_action_with_autosave(
                        pa.action.id,
                        action_label,
                        payload,
                        clock_offset,
                    );
                }
                Err(err) => {
                    self.error = Some(err.clone());
                    self.pending_toast = Some((err, true));
                }
            }
        }
    }

    pub(super) fn render_generic_action_result_section(
        &mut self,
        shell: &ShellView,
        ui: &mut Ui<'_>,
        all_actions: &[ActionSpec],
    ) {
        let Some((action_id, value)) = self.latest_action_result.clone() else {
            return;
        };
        if self.dismissed_action_result.as_ref() == Some(&(action_id.clone(), value.clone())) {
            return;
        }
        let p = self.palette;
        let is_ok = action_result_is_ok(&value);
        let headline = action_result_headline(&value, is_ok);
        let action_label = all_actions
            .iter()
            .find(|a| a.id == action_id)
            .map(|a| {
                if a.label.trim().is_empty() {
                    a.id.as_str()
                } else {
                    a.label.as_str()
                }
            })
            .unwrap_or(action_id.as_str());

        let mut dismiss_clicked = false;
        let (_, panel_resp) = tonal_section(ui, &p)
            .p(14.0)
            .gap(10.0)
            .children_with_response(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                            dot(ui, &p, if is_ok { Status::Ok } else { Status::Error });
                            label(
                                ui,
                                type_scale::GROUP,
                                p.text_primary,
                                format!("「{action_label}」执行结果"),
                            )
                            .truncate();
                            status_pill(
                                ui,
                                &p,
                                if is_ok { Status::Ok } else { Status::Error },
                                if is_ok {
                                    "执行成功"
                                } else {
                                    "执行失败"
                                },
                            );
                        });
                        if ui.button("收起").ghost().small().clicked() {
                            dismiss_clicked = true;
                        }
                    });

                if let Some(msg) = &headline {
                    ui.column()
                        .w_fill()
                        .p(10.0)
                        .rounded(8.0)
                        .bg(c(if is_ok { p.ok_soft } else { p.error_soft }))
                        .children(|ui| {
                            label(ui, type_scale::SUB, if is_ok { p.ok } else { p.error }, msg)
                                .w_fill();
                        });
                }

                if let Some(obj) = value.as_object() {
                    let mut scalar_rows: Vec<(&str, String)> = Vec::new();
                    let mut array_sections: Vec<(&str, &Vec<Value>)> = Vec::new();
                    let mut nested_objects: Vec<(&str, &Value)> = Vec::new();

                    for (k, v) in obj {
                        if matches!(
                            k.as_str(),
                            "ok" | "success" | "message" | "summary" | "error" | "status"
                        ) {
                            continue;
                        }
                        if let Some(s) = format_scalar_value(v) {
                            scalar_rows.push((k.as_str(), s));
                        } else if let Some(arr) = v.as_array()
                            && !arr.is_empty()
                        {
                            array_sections.push((k.as_str(), arr));
                        } else if v.is_object() {
                            nested_objects.push((k.as_str(), v));
                        }
                    }

                    for (k, v) in &scalar_rows {
                        let masked = mask_account(v, self.hide_accounts);
                        render_decl_key_value_row(shell, ui, &p, k, &masked);
                    }

                    for (k, arr) in &array_sections {
                        ui.column()
                            .w_fill()
                            .p(10.0)
                            .rounded(8.0)
                            .bg(c(p.surface_container_high))
                            .gap(6.0)
                            .children(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!("{k}（共 {} 项）", arr.len()),
                                )
                                .font_weight(weight(600));
                                for (idx, item) in
                                    arr.iter().take(ACTION_RESULT_ARRAY_LIMIT).enumerate()
                                {
                                    if idx > 0 {
                                        hairline_h(ui, &p);
                                    }
                                    let text = mask_account(
                                        &format_array_item_summary(item),
                                        self.hide_accounts,
                                    );
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_primary,
                                        format!("{}. {text}", idx + 1),
                                    )
                                    .w_fill();
                                }
                                let hidden = arr.len().saturating_sub(ACTION_RESULT_ARRAY_LIMIT);
                                if hidden > 0 {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!("其余 {hidden} 项已省略"),
                                    );
                                }
                            });
                    }

                    for (k, v) in &nested_objects {
                        if let Ok(pretty) = serde_json::to_string_pretty(v) {
                            let clipped = truncate_chars(
                                &mask_account(&pretty, self.hide_accounts),
                                ACTION_RESULT_JSON_MAX_CHARS,
                            );
                            ui.column()
                                .w_fill()
                                .p(10.0)
                                .rounded(8.0)
                                .bg(c(p.surface_container_high))
                                .gap(4.0)
                                .children(|ui| {
                                    label(ui, type_scale::SUB, p.text_secondary, *k)
                                        .font_weight(weight(600));
                                    mono_text(ui, p.text_primary, &clipped).w_fill();
                                });
                        }
                    }
                } else if headline.is_none()
                    && !value.is_null()
                    && let Ok(pretty) = serde_json::to_string_pretty(&value)
                {
                    let clipped = truncate_chars(
                        &mask_account(&pretty, self.hide_accounts),
                        ACTION_RESULT_JSON_MAX_CHARS,
                    );
                    mono_text(ui, p.text_primary, &clipped).w_fill();
                }
            });
        record_debug_bounds(shell, "inspector-action-result-panel", panel_resp.rect());

        if dismiss_clicked {
            self.dismissed_action_result = Some((action_id, value));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use zenpie_decl::{FieldKind, FieldSpec, VisibleWhen};

    use super::build_typed_action_payload;

    #[core::prelude::v1::test]
    fn build_typed_action_payload_preserves_json_types_and_obeys_visible_when() {
        let inputs = vec![
            FieldSpec {
                key: "query".into(),
                label: "关键词".into(),
                kind: FieldKind::Text,
                required: true,
                ..Default::default()
            },
            FieldSpec {
                key: "limit".into(),
                label: "条数".into(),
                kind: FieldKind::Integer {
                    min: Some(1),
                    max: Some(10),
                },
                ..Default::default()
            },
            FieldSpec {
                key: "strict".into(),
                label: "严格模式".into(),
                kind: FieldKind::Bool,
                ..Default::default()
            },
            FieldSpec {
                key: "strict_domain".into(),
                label: "限定域名".into(),
                kind: FieldKind::Text,
                required: true,
                visible_when: Some(VisibleWhen {
                    field: "strict".into(),
                    equals: serde_json::json!(true),
                }),
                ..Default::default()
            },
        ];

        let mut text = BTreeMap::new();
        text.insert("query".into(), "rust wasm".into());
        text.insert("limit".into(), "5".into());
        text.insert("strict_domain".into(), "".into());
        let mut bools = BTreeMap::new();
        bools.insert("strict".into(), false);

        let payload = build_typed_action_payload(&inputs, &text, &bools, &BTreeMap::new())
            .expect("hidden required field should not block submit");
        assert_eq!(payload["query"], "rust wasm");
        assert_eq!(payload["limit"], serde_json::json!(5));
        assert_eq!(payload["strict"], serde_json::json!(false));
        assert!(payload.get("strict_domain").is_none());

        bools.insert("strict".into(), true);
        let err = build_typed_action_payload(&inputs, &text, &bools, &BTreeMap::new())
            .expect_err("visible required field must fail when empty");
        assert!(err.contains("限定域名"));
    }
}
