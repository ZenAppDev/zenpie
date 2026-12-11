//! `middleware-redact` `test_redact` 脱敏前后对比预览面板与解析辅助（CPUI 即时模式）。

use cpui::Ui;
use serde_json::Value;

use crate::pages::Status;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{label, mono_chip, mono_text, status_pill, subtle_pill, tonal_section};

/// 单条占位符替换映射记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RedactReplacementRow {
    pub(super) placeholder: String,
    pub(super) kind: String,
    pub(super) original: String,
}

/// `test_redact` 返回的结构化脱敏对比预览数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RedactDiffModel {
    pub(super) message: String,
    pub(super) original_text: String,
    pub(super) redacted_text: String,
    pub(super) restored_text: String,
    pub(super) placeholder_count: u64,
    pub(super) unrestored_count: u64,
    pub(super) replaced_counts: Vec<(String, u64)>,
    pub(super) replacements: Vec<RedactReplacementRow>,
}

/// 从 `InvokePluginAction` 的 JSON 载荷解析脱敏对比数据；若不含脱敏结果字段则返回 `None`。
pub(super) fn parse_redact_diff_model(value: &Value) -> Option<RedactDiffModel> {
    let obj = value.as_object()?;
    let has_redact_fields = obj.contains_key("redacted_text")
        || obj.contains_key("restored_text")
        || obj.contains_key("replacements");
    if !has_redact_fields {
        return None;
    }

    let str_field = |key: &str| -> String {
        obj.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };

    let mut replaced_counts: Vec<(String, u64)> = obj
        .get("replaced_counts")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_u64().filter(|&n| n > 0).map(|n| (k.clone(), n)))
                .collect()
        })
        .unwrap_or_default();
    replaced_counts.sort_by(|a, b| a.0.cmp(&b.0));

    let replacements: Vec<RedactReplacementRow> = obj
        .get("replacements")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let row = item.as_object()?;
                    let placeholder = row.get("placeholder")?.as_str()?.to_string();
                    let kind = row
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("敏感项")
                        .to_string();
                    let original = row
                        .get("original")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    Some(RedactReplacementRow {
                        placeholder,
                        kind,
                        original,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let placeholder_count = obj
        .get("placeholder_count")
        .and_then(Value::as_u64)
        .unwrap_or(replacements.len() as u64);
    let unrestored_count = obj
        .get("unrestored_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    Some(RedactDiffModel {
        message: str_field("message"),
        original_text: str_field("original_text"),
        redacted_text: str_field("redacted_text"),
        restored_text: str_field("restored_text"),
        placeholder_count,
        unrestored_count,
        replaced_counts,
        replacements,
    })
}

/// 渲染「脱敏前后对比预览」卡片。
pub(super) fn render_redact_diff_section(ui: &mut Ui<'_>, p: &Palette, model: &RedactDiffModel) {
    let (restore_status, restore_label) = if model.unrestored_count == 0 {
        (Status::Ok, "还原校验通过".to_string())
    } else {
        (
            Status::Warn,
            format!("{} 处占位符未还原", model.unrestored_count),
        )
    };

    tonal_section(ui, p).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "脱敏前后对比预览");
            ui.spacer();
            status_pill(ui, p, restore_status, restore_label);
        });
        if !model.message.trim().is_empty() {
            label(ui, type_scale::SUB, p.text_secondary, &model.message);
        }
        ui.row().gap(6.0).flex_wrap().children(|ui| {
            if model.placeholder_count == 0 && model.replaced_counts.is_empty() {
                subtle_pill(ui, p, "未命中敏感信息");
            } else {
                subtle_pill(ui, p, format!("共替换 {} 处", model.placeholder_count));
                for (kind, count) in &model.replaced_counts {
                    subtle_pill(ui, p, format!("{kind} ×{count}"));
                }
            }
        });
        mono_text(ui, p.text_secondary, format!("原始：{}", model.original_text));
        mono_text(ui, p.accent_text(), format!("脱敏：{}", model.redacted_text));
        mono_text(ui, p.ok, format!("还原：{}", model.restored_text));
        for row in &model.replacements {
            ui.row().gap(8.0).items_center().children(|ui| {
                mono_chip(ui, p, &row.placeholder);
                label(ui, type_scale::CAPTION, p.text_secondary, &row.kind);
                mono_text(ui, p.text_primary, &row.original);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::parse_redact_diff_model;

    #[core::prelude::v1::test]
    fn parses_redact_diff_payload_and_ignores_unrelated_action_results() {
        assert!(parse_redact_diff_model(&json!({ "ok": true, "message": "ok" })).is_none());

        let payload = json!({
            "ok": true,
            "message": "命中 2 处敏感信息，还原校验通过",
            "original_text": "key sk-abc123456789, email alice@example.com",
            "redacted_text": "key {{API_KEY_11112222}}, email {{EMAIL_33334444}}",
            "restored_text": "key sk-abc123456789, email alice@example.com",
            "placeholder_count": 2,
            "unrestored_count": 0,
            "replaced_counts": {
                "邮箱": 1,
                "API 密钥": 1
            },
            "replacements": [
                {
                    "placeholder": "{{API_KEY_11112222}}",
                    "kind": "API 密钥",
                    "original": "sk-abc123456789"
                },
                {
                    "placeholder": "{{EMAIL_33334444}}",
                    "kind": "邮箱",
                    "original": "alice@example.com"
                }
            ]
        });

        let model = parse_redact_diff_model(&payload).expect("redact diff model");
        assert_eq!(model.placeholder_count, 2);
        assert_eq!(model.unrestored_count, 0);
        assert_eq!(
            model.replaced_counts,
            vec![("API 密钥".into(), 1), ("邮箱".into(), 1)]
        );
        assert_eq!(model.replacements.len(), 2);
        assert_eq!(model.replacements[0].placeholder, "{{API_KEY_11112222}}");
        assert_eq!(model.replacements[1].original, "alice@example.com");
    }
}
