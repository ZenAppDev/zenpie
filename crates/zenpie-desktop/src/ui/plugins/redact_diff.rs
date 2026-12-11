//! `middleware-redact` `test_redact` 脱敏前后对比预览面板与解析辅助。

use gpui_kit::*;
use serde_json::Value;

use crate::pages::Status;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, mono, mono_chip, status_pill, subtle_pill, text, tonal_section, weight,
};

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

fn render_code_compare_block(
    p: &Palette,
    title: &str,
    accent: u32,
    content: &str,
    cx: &App,
) -> Div {
    let body = if content.trim().is_empty() {
        "（空）".to_string()
    } else {
        content.to_string()
    };
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(text(type_scale::CAPTION, accent, title.to_string()).font_weight(weight(600)))
        .child(
            div()
                .w_full()
                .min_w_0()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(size::CONTROL_RADIUS))
                .bg(c(p.canvas))
                .border_1()
                .border_color(c(p.hairline))
                .child(mono(p.text_primary, body, cx)),
        )
}

const REDACT_PLACEHOLDER_COL_W: f32 = 180.0;
const REDACT_KIND_COL_W: f32 = 88.0;

/// 渲染「脱敏前后对比预览」卡片（置于 `PluginInspectorView` 操作区正下方）。
#[inline(never)]
pub(super) fn render_redact_diff_section(
    p: &Palette,
    model: &RedactDiffModel,
    cx: &App,
) -> AnyElement {
    let (restore_status, restore_label) = if model.unrestored_count == 0 {
        (Status::Ok, "还原校验通过".to_string())
    } else {
        (
            Status::Warn,
            format!("{} 处占位符未还原", model.unrestored_count),
        )
    };

    let mut chips = div().flex().flex_wrap().items_center().gap(px(6.));
    if model.placeholder_count == 0 && model.replaced_counts.is_empty() {
        chips = chips.child(subtle_pill(p, "未命中敏感信息"));
    } else {
        chips = chips.child(subtle_pill(
            p,
            format!("共替换 {} 处", model.placeholder_count),
        ));
        for (kind, count) in &model.replaced_counts {
            chips = chips.child(subtle_pill(p, format!("{kind} ×{count}")));
        }
    }

    let mut card = tonal_section(p)
        .debug_selector(|| "inspector-redact-diff-panel".to_string())
        .flex_shrink_0()
        .p(px(14.))
        .gap(px(10.))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(text(type_scale::GROUP, p.text_primary, "脱敏前后对比预览"))
                .child(status_pill(p, restore_status, restore_label)),
        );

    if !model.message.trim().is_empty() {
        card = card.child(text(
            type_scale::SUB,
            p.text_secondary,
            model.message.clone(),
        ));
    }

    card = card
        .child(chips)
        .child(render_code_compare_block(
            p,
            "原始文本",
            p.text_secondary,
            &model.original_text,
            cx,
        ))
        .child(render_code_compare_block(
            p,
            "发送给模型的脱敏文本",
            p.accent_text(),
            &model.redacted_text,
            cx,
        ))
        .child(render_code_compare_block(
            p,
            "响应还原文本",
            p.ok,
            &model.restored_text,
            cx,
        ));

    if !model.replacements.is_empty() {
        let mut table = div()
            .debug_selector(|| "inspector-redact-diff-table".to_string())
            .w_full()
            .min_w_0()
            .rounded(px(size::CONTROL_RADIUS))
            .bg(c(p.canvas))
            .border_1()
            .border_color(c(p.hairline))
            .overflow_hidden()
            .flex()
            .flex_col();

        table = table.child(
            div()
                .w_full()
                .min_w_0()
                .px(px(10.))
                .py(px(7.))
                .bg(c(p.surface_container_high))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .debug_selector(|| "redact-diff-hdr-placeholder".to_string())
                        .w(px(REDACT_PLACEHOLDER_COL_W))
                        .flex_none()
                        .child(text(type_scale::CAPTION, p.text_secondary, "占位符")),
                )
                .child(
                    div()
                        .debug_selector(|| "redact-diff-hdr-kind".to_string())
                        .w(px(REDACT_KIND_COL_W))
                        .flex_none()
                        .child(text(type_scale::CAPTION, p.text_secondary, "类型")),
                )
                .child(
                    div()
                        .debug_selector(|| "redact-diff-hdr-original".to_string())
                        .flex_1()
                        .min_w_0()
                        .child(text(type_scale::CAPTION, p.text_secondary, "原始内容")),
                ),
        );

        for (idx, row) in model.replacements.iter().enumerate() {
            table = table.child(
                div()
                    .debug_selector(move || format!("redact-diff-row-{idx}"))
                    .w_full()
                    .min_w_0()
                    .px(px(10.))
                    .py(px(7.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .debug_selector(move || format!("redact-diff-row-{idx}-placeholder"))
                            .w(px(REDACT_PLACEHOLDER_COL_W))
                            .flex_none()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .child(mono_chip(p, row.placeholder.clone(), cx)),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("redact-diff-row-{idx}-kind"))
                            .w(px(REDACT_KIND_COL_W))
                            .flex_none()
                            .child(
                                text(type_scale::CAPTION, p.text_secondary, row.kind.clone())
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("redact-diff-row-{idx}-original"))
                            .flex_1()
                            .min_w_0()
                            .child(mono(p.text_primary, row.original.clone(), cx)),
                    ),
            );
        }

        card = card.child(table);
    }

    card.into_any_element()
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
