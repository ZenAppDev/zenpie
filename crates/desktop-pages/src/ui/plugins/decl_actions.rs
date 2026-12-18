use std::collections::BTreeSet;
use std::time::Duration;

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::Value;
use zenpie_decl::{ActionSpec, ActionStyle, DeclNode, PluginUiDescribe};

use super::decl_nodes::render_decl_key_value_row;
use super::inspector::PluginInspectorState;
use super::search::record_debug_bounds;
use crate::pages::Status;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, hairline_h, label, mask_account, mono_text, status_pill, tonal_section, weight,
};

const ACTION_RESULT_ARRAY_LIMIT: usize = 12;
const ACTION_RESULT_JSON_MAX_CHARS: usize = 1600;

fn parse_action_decl_nodes(value: &Value) -> Vec<DeclNode> {
    let Some(decl) = value.get("decl") else {
        return Vec::new();
    };
    if decl.is_null() {
        return Vec::new();
    }
    if let Ok(single) = serde_json::from_value::<DeclNode>(decl.clone()) {
        return vec![single];
    }
    serde_json::from_value::<Vec<DeclNode>>(decl.clone()).unwrap_or_default()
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

pub(in crate::ui) fn merged_actions(desc: Option<&PluginUiDescribe>) -> Vec<ActionSpec> {
    let Some(desc) = desc else {
        return Vec::new();
    };
    let mut all_actions = desc.actions.clone();
    if let Some(schema) = &desc.config_schema {
        let mut seen: BTreeSet<&str> = desc.actions.iter().map(|a| a.id.as_str()).collect();
        for act in &schema.actions {
            if seen.insert(act.id.as_str()) {
                all_actions.push(act.clone());
            }
        }
    }
    all_actions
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

                let (_, panel_resp) = ui
                    .column()
                    .w_fill()
                    .p(12.0)
                    .rounded(size::CARD_RADIUS)
                    .bg(c(p.surface_container_high))
                    .gap(8.0)
                    .children_with_response(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, &confirm_msg).w_fill();

                        pending.form.render(
                            ui,
                            &p,
                            "act-in",
                            &pending.action.inputs,
                            self.busy_saving || any_running,
                        );

                        ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                            if ui.button("取消").ghost().clicked() {
                                cancel_pending = true;
                            }
                            let conf_resp = ui
                                .button("确认执行")
                                .primary()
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
        } else if confirm_pending && let Some(pa) = self.pending_action.take() {
            match pa.form.build_values(&pa.action.inputs).map(Value::Object) {
                Ok(payload) => {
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
                    self.pending_action = Some(pa);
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
        if self.latest_action_result.is_none()
            || self.dismissed_action_result == self.latest_action_result
        {
            return;
        }
        let Some((action_id, value)) = self.latest_action_result.take() else {
            return;
        };
        let p = self.palette;
        let is_ok = action_result_is_ok(&value);
        let headline = action_result_headline(&value, is_ok);
        let decl_nodes = parse_action_decl_nodes(&value);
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
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .flex_wrap()
                            .items_center()
                            .gap(8.0)
                            .children(|ui| {
                                dot(ui, &p, if is_ok { Status::Ok } else { Status::Error });
                                label(
                                    ui,
                                    type_scale::GROUP,
                                    p.text_primary,
                                    format!("「{action_label}」执行结果"),
                                );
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
                        if ui.button("收起").ghost().clicked() {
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

                if !decl_nodes.is_empty() {
                    self.render_decl_nodes_inline(shell, ui, &decl_nodes, "act-decl-node");
                } else if let Some(obj) = value.as_object() {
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
            self.dismissed_action_result = Some((action_id.clone(), value.clone()));
        }
        self.latest_action_result = Some((action_id, value));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, json};
    use zenpie_decl::{DeclNode, FieldKind, FieldSpec, VisibleWhen};

    use super::super::decl_action_form::DeclActionFormState;
    use super::parse_action_decl_nodes;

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
                    equals: json!(true),
                }),
                ..Default::default()
            },
        ];

        let mut form = DeclActionFormState::from_inputs(&inputs, &Map::new(), Map::new());
        form.text.insert("query".into(), "rust wasm".into());
        form.text.insert("limit".into(), "5".into());
        form.text.insert("strict_domain".into(), String::new());
        form.bools.insert("strict".into(), false);

        let payload = form
            .build_values(&inputs)
            .expect("hidden required field should not block submit");
        assert_eq!(payload["query"], "rust wasm");
        assert_eq!(payload["limit"], json!(5));
        assert_eq!(payload["strict"], json!(false));
        assert!(payload.get("strict_domain").is_none());

        form.bools.insert("strict".into(), true);
        let err = form
            .build_values(&inputs)
            .expect_err("visible required field must fail when empty");
        assert!(err.contains("限定域名"));
    }

    #[core::prelude::v1::test]
    fn parses_optional_decl_node_from_action_result_and_ignores_plain_json() {
        assert!(parse_action_decl_nodes(&json!({ "ok": true, "message": "ok" })).is_empty());

        let with_decl = json!({
            "ok": true,
            "message": "命中 2 处敏感信息",
            "decl": {
                "type": "section",
                "title": "脱敏试跑结果",
                "children": [
                    { "type": "key_value", "label": "原文", "value": "sk-123" },
                    { "type": "table", "columns": ["类型", "原文", "占位符"], "rows": [["密钥", "sk-123", "{{K_1}}"]] }
                ]
            }
        });
        let nodes = parse_action_decl_nodes(&with_decl);
        assert_eq!(nodes.len(), 1);
        assert!(
            matches!(nodes[0], DeclNode::Section { ref title, ref children } if title == "脱敏试跑结果" && children.len() == 2)
        );

        let with_arr = json!({
            "ok": true,
            "decl": [
                { "type": "key_value", "label": "状态", "value": "正常" }
            ]
        });
        assert_eq!(parse_action_decl_nodes(&with_arr).len(), 1);
    }
}
