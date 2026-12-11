//! `middleware-redact` `test_redact` 脱敏前后对比预览面板与解析辅助（CPUI 即时模式）。

use cpui::Ui;
use serde_json::Value;

use super::search::record_debug_bounds;
use crate::pages::Status;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, hairline_h, label, mono_chip, mono_text, status_pill, subtle_pill, tonal_section, weight,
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
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    accent: u32,
    content: &str,
) {
    let body = if content.trim().is_empty() {
        "（空）"
    } else {
        content
    };
    ui.column().w_fill().gap(4.0).children(|ui| {
        label(ui, type_scale::CAPTION, accent, title).font_weight(weight(600));
        ui.column()
            .w_fill()
            .px(10.0)
            .py(8.0)
            .rounded(size::CONTROL_RADIUS)
            .bg(c(p.canvas))
            .border(1.0, c(p.hairline))
            .children(|ui| {
                mono_text(ui, p.text_primary, body).w_fill();
            });
    });
}

/// 占位符明细表首列固定宽度（180px）。
pub(super) const REDACT_PLACEHOLDER_COL_W: f32 = 180.0;
/// 占位符明细表类型列固定宽度（88px）。
const REDACT_KIND_COL_W: f32 = 88.0;

/// 渲染「脱敏前后对比预览」卡片（置于插件详情抽屉操作区正下方）。
pub(super) fn render_redact_diff_section(
    shell: &ShellView,
    ui: &mut Ui<'_>,
    p: &Palette,
    model: &RedactDiffModel,
) {
    let (restore_status, restore_label) = if model.unrestored_count == 0 {
        (Status::Ok, "还原校验通过".to_string())
    } else {
        (
            Status::Warn,
            format!("{} 处占位符未还原", model.unrestored_count),
        )
    };

    let (_, card_resp) = tonal_section(ui, p)
        .p(14.0)
        .gap(10.0)
        .children_with_response(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "脱敏前后对比预览");
                    status_pill(ui, p, restore_status, &restore_label);
                });

            if !model.message.trim().is_empty() {
                label(ui, type_scale::SUB, p.text_secondary, &model.message);
            }

            ui.flow().w_fill().gap(6.0).children(|ui| {
                if model.placeholder_count == 0 && model.replaced_counts.is_empty() {
                    subtle_pill(ui, p, "未命中敏感信息");
                } else {
                    subtle_pill(ui, p, format!("共替换 {} 处", model.placeholder_count));
                    for (kind, count) in &model.replaced_counts {
                        subtle_pill(ui, p, format!("{kind} ×{count}"));
                    }
                }
            });

            render_code_compare_block(ui, p, "原始文本", p.text_secondary, &model.original_text);
            render_code_compare_block(
                ui,
                p,
                "发送给模型的脱敏文本",
                p.accent_text(),
                &model.redacted_text,
            );
            render_code_compare_block(ui, p, "响应还原文本", p.ok, &model.restored_text);

            if !model.replacements.is_empty() {
                let (_, table_resp) = ui
                    .column()
                    .w_fill()
                    .rounded(size::CONTROL_RADIUS)
                    .bg(c(p.canvas))
                    .border(1.0, c(p.hairline))
                    .children_with_response(|ui| {
                        ui.row()
                            .w_fill()
                            .px(10.0)
                            .py(7.0)
                            .bg(c(p.surface_container_high))
                            .items_center()
                            .gap(8.0)
                            .children(|ui| {
                                let (_, h0) = ui
                                    .row()
                                    .w(REDACT_PLACEHOLDER_COL_W)
                                    .children_with_response(|ui| {
                                        label(ui, type_scale::CAPTION, p.text_secondary, "占位符");
                                    });
                                record_debug_bounds(
                                    shell,
                                    "redact-diff-hdr-placeholder",
                                    h0.rect(),
                                );

                                let (_, h1) =
                                    ui.row().w(REDACT_KIND_COL_W).children_with_response(|ui| {
                                        label(ui, type_scale::CAPTION, p.text_secondary, "类型");
                                    });
                                record_debug_bounds(shell, "redact-diff-hdr-kind", h1.rect());

                                let (_, h2) = ui.row().w_fill().children_with_response(|ui| {
                                    label(ui, type_scale::CAPTION, p.text_secondary, "原始内容");
                                });
                                record_debug_bounds(shell, "redact-diff-hdr-original", h2.rect());
                            });

                        for (idx, row) in model.replacements.iter().enumerate() {
                            hairline_h(ui, p);
                            let (_, row_resp) = ui
                                .row()
                                .w_fill()
                                .px(10.0)
                                .py(7.0)
                                .items_center()
                                .gap(8.0)
                                .children_with_response(|ui| {
                                    let (_, c0) = ui
                                        .row()
                                        .w(REDACT_PLACEHOLDER_COL_W)
                                        .overflow_hidden()
                                        .items_center()
                                        .children_with_response(|ui| {
                                            mono_chip(ui, p, &row.placeholder);
                                        });
                                    record_debug_bounds(
                                        shell,
                                        format!("redact-diff-row-{idx}-placeholder"),
                                        c0.rect(),
                                    );

                                    let (_, c1) = ui
                                        .row()
                                        .w(REDACT_KIND_COL_W)
                                        .children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_secondary,
                                                &row.kind,
                                            )
                                            .truncate();
                                        });
                                    record_debug_bounds(
                                        shell,
                                        format!("redact-diff-row-{idx}-kind"),
                                        c1.rect(),
                                    );

                                    let (_, c2) = ui.row().w_fill().children_with_response(|ui| {
                                        mono_text(ui, p.text_primary, &row.original).w_fill();
                                    });
                                    record_debug_bounds(
                                        shell,
                                        format!("redact-diff-row-{idx}-original"),
                                        c2.rect(),
                                    );
                                });
                            record_debug_bounds(
                                shell,
                                format!("redact-diff-row-{idx}"),
                                row_resp.rect(),
                            );
                        }
                    });
                record_debug_bounds(shell, "inspector-redact-diff-table", table_resp.rect());
            }
        });

    record_debug_bounds(shell, "inspector-redact-diff-panel", card_resp.rect());
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{REDACT_PLACEHOLDER_COL_W, parse_redact_diff_model};

    #[core::prelude::v1::test]
    fn parses_redact_diff_payload_and_ignores_unrelated_action_results() {
        assert_eq!(REDACT_PLACEHOLDER_COL_W, 180.0);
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
