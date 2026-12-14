//! 通用 `zenpie-decl 1.1` `ActionSpec` 表单状态与渲染组件（供 MCPs / 技能库 / 路由等工作台复用）。
//!
//! 完全按插件 `ui-decl#describe` 返回的 `ActionSpec::inputs` 动态渲染 `Text`、`MultilineText`、
//! `StringList`、`Select`、`Bool`、`Integer`、`Number`、`JsonObject` 字段，并实时求值 `VisibleWhen`
//! 与 `advanced` 折叠组，桌面端零硬编码业务字段布局。

use std::collections::BTreeMap;

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::{Map, Value};
use zenpie_decl::{ActionSpec, FieldKind, FieldSpec, PluginUiDescribe, SelectOption};

use super::decl_form::{DeclChipStyle, decl_option_chip};
use super::decl_merge::is_field_visible;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{c, label, pointer_on_hover, weight};

/// Look up a declared action by `id` inside a cached `PluginUiDescribe`.
pub(in crate::ui) fn find_action<'a>(
    describe: &'a PluginUiDescribe,
    action_id: &str,
) -> Option<&'a ActionSpec> {
    describe.actions.iter().find(|a| a.id == action_id)
}

/// Look up a declared input field by `key` inside an `ActionSpec`.
pub(in crate::ui) fn find_input<'a>(action: &'a ActionSpec, key: &str) -> Option<&'a FieldSpec> {
    action.inputs.iter().find(|f| f.key == key)
}

/// Effective display label for a `FieldSpec` (falls back to `field.key`).
pub(in crate::ui) fn field_display_label(field: &FieldSpec) -> &str {
    let trimmed = field.label.trim();
    if trimmed.is_empty() {
        field.key.as_str()
    } else {
        trimmed
    }
}

/// Effective placeholder text for a `FieldSpec`.
pub(in crate::ui) fn field_placeholder(field: &FieldSpec) -> &str {
    field.placeholder.as_deref().unwrap_or("")
}

/// Effective non-empty description text for a `FieldSpec`.
pub(in crate::ui) fn field_description(field: &FieldSpec) -> Option<&str> {
    field
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Slice of `SelectOption` entries when `field.kind` is `Select` or `MultiSelect`.
pub(in crate::ui) fn select_options(field: &FieldSpec) -> &[SelectOption] {
    match &field.kind {
        FieldKind::Select { options } | FieldKind::MultiSelect { options } => options.as_slice(),
        _ => &[],
    }
}

fn value_to_string(value: &Value, kind: &FieldKind) -> String {
    match (kind, value) {
        (FieldKind::StringList, Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n"),
        (FieldKind::JsonObject, Value::Object(_)) => {
            serde_json::to_string_pretty(value).unwrap_or_default()
        }
        (_, Value::String(s)) => s.clone(),
        (_, Value::Number(n)) => n.to_string(),
        (_, Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// Generic mutable state for rendering and collecting an `ActionSpec`'s `inputs`.
#[derive(Debug, Clone, Default)]
pub(in crate::ui) struct DeclActionFormState {
    pub(in crate::ui) text: BTreeMap<String, String>,
    pub(in crate::ui) select: BTreeMap<String, String>,
    pub(in crate::ui) bools: BTreeMap<String, bool>,
    /// Fixed contextual values (e.g. `{"transport": "stdio"}` on an edit form) used for
    /// `VisibleWhen` evaluation and merged into the output map.
    pub(in crate::ui) context: Map<String, Value>,
    pub(in crate::ui) show_advanced: bool,
}

impl DeclActionFormState {
    /// Initialize generic form state from `inputs`, optional initial field values, and fixed context.
    pub(in crate::ui) fn from_inputs(
        inputs: &[FieldSpec],
        initial: &Map<String, Value>,
        context: Map<String, Value>,
    ) -> Self {
        let mut state = Self {
            text: BTreeMap::new(),
            select: BTreeMap::new(),
            bools: BTreeMap::new(),
            context,
            show_advanced: false,
        };
        for field in inputs {
            let seed = initial.get(&field.key).or(field.default.as_ref());
            match &field.kind {
                FieldKind::Bool => {
                    let val = seed.and_then(Value::as_bool).unwrap_or(false);
                    state.bools.insert(field.key.clone(), val);
                }
                FieldKind::Select { options } => {
                    let val = seed
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .filter(|s| !s.is_empty())
                        .or_else(|| options.first().map(|o| o.value.clone()))
                        .unwrap_or_default();
                    state.select.insert(field.key.clone(), val);
                }
                _ => {
                    let val = seed
                        .map(|v| value_to_string(v, &field.kind))
                        .unwrap_or_default();
                    state.text.insert(field.key.clone(), val);
                }
            }
        }
        state
    }

    /// Populate defaults for any keys not yet present (safe to call when `PluginUiDescribe` loads
    /// asynchronously after initial user input).
    pub(in crate::ui) fn sync_defaults(&mut self, inputs: &[FieldSpec]) {
        for field in inputs {
            match &field.kind {
                FieldKind::Bool => {
                    self.bools.entry(field.key.clone()).or_insert_with(|| {
                        field
                            .default
                            .as_ref()
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                    });
                }
                FieldKind::Select { options } => {
                    self.select.entry(field.key.clone()).or_insert_with(|| {
                        field
                            .default
                            .as_ref()
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .filter(|s| !s.is_empty())
                            .or_else(|| options.first().map(|o| o.value.clone()))
                            .unwrap_or_default()
                    });
                }
                _ => {
                    self.text.entry(field.key.clone()).or_insert_with(|| {
                        field
                            .default
                            .as_ref()
                            .map(|v| value_to_string(v, &field.kind))
                            .unwrap_or_default()
                    });
                }
            }
        }
    }

    /// Snapshot current values + fixed context for `VisibleWhen` evaluation.
    pub(in crate::ui) fn preview_values(&self, inputs: &[FieldSpec]) -> Map<String, Value> {
        let mut preview = self.context.clone();
        for field in inputs {
            match &field.kind {
                FieldKind::Bool => {
                    if let Some(&v) = self.bools.get(&field.key) {
                        preview.insert(field.key.clone(), Value::Bool(v));
                    }
                }
                FieldKind::Select { .. } => {
                    if let Some(v) = self.select.get(&field.key) {
                        preview.insert(field.key.clone(), Value::String(v.trim().to_string()));
                    }
                }
                FieldKind::Integer { .. } => {
                    if let Some(v) = self.text.get(&field.key) {
                        let trimmed = v.trim();
                        if let Ok(n) = trimmed.parse::<i64>() {
                            preview.insert(field.key.clone(), Value::from(n));
                        } else {
                            preview.insert(field.key.clone(), Value::String(trimmed.to_string()));
                        }
                    }
                }
                FieldKind::Number { .. } => {
                    if let Some(v) = self.text.get(&field.key) {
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
                    if let Some(v) = self.text.get(&field.key) {
                        let items: Vec<Value> = v
                            .lines()
                            .filter(|line| !line.is_empty())
                            .map(|line| Value::String(line.to_string()))
                            .collect();
                        preview.insert(field.key.clone(), Value::Array(items));
                    }
                }
                FieldKind::JsonObject => {
                    if let Some(v) = self.text.get(&field.key)
                        && let Ok(parsed) = serde_json::from_str::<Value>(v.trim())
                        && parsed.is_object()
                    {
                        preview.insert(field.key.clone(), parsed);
                    }
                }
                _ => {
                    if let Some(v) = self.text.get(&field.key) {
                        preview.insert(field.key.clone(), Value::String(v.trim().to_string()));
                    }
                }
            }
        }
        preview
    }

    /// Whether `field` is currently visible under `VisibleWhen` rules.
    #[cfg(test)]
    pub(in crate::ui) fn is_visible(&self, field: &FieldSpec, inputs: &[FieldSpec]) -> bool {
        let preview = self.preview_values(inputs);
        is_field_visible(field, &preview)
    }

    /// Render all visible fields in `inputs` generically (reusing `decl_option_chip` for `Select`).
    pub(in crate::ui) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        key_prefix: &str,
        inputs: &[FieldSpec],
        disabled: bool,
    ) {
        self.sync_defaults(inputs);
        let preview = self.preview_values(inputs);
        let mut normal: Vec<&FieldSpec> = Vec::new();
        let mut advanced: Vec<&FieldSpec> = Vec::new();
        for field in inputs {
            if !is_field_visible(field, &preview) {
                continue;
            }
            if field.advanced {
                advanced.push(field);
            } else {
                normal.push(field);
            }
        }

        for field in normal {
            self.render_single_field(ui, p, key_prefix, field, disabled);
        }

        if !advanced.is_empty() {
            ui.column().w_fill().pt(4.0).gap(8.0).children(|ui| {
                let (_, adv_resp) = ui
                    .row()
                    .items_center()
                    .gap(6.0)
                    .children_with_response(|ui| {
                        ui.icon(if self.show_advanced {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(13.0)
                        .text_color(c(p.text_secondary));
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            format!("更多选项（{}）", advanced.len()),
                        );
                    });
                pointer_on_hover(ui, &adv_resp);
                if adv_resp.clicked() {
                    self.show_advanced = !self.show_advanced;
                }
                if self.show_advanced {
                    for field in advanced {
                        self.render_single_field(ui, p, key_prefix, field, disabled);
                    }
                }
            });
        }
    }

    fn render_single_field(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        key_prefix: &str,
        field: &FieldSpec,
        disabled: bool,
    ) {
        let base_label = field_display_label(field);
        let label_display = if field.required {
            format!("{base_label} *")
        } else {
            base_label.to_string()
        };
        let desc = field_description(field);
        let placeholder = field_placeholder(field);

        ui.key(
            format!("{key_prefix}-field-{}", field.key),
            |ui| match &field.kind {
                FieldKind::Bool => {
                    let checked = self.bools.entry(field.key.clone()).or_insert(false);
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, &label_display)
                                    .font_weight(weight(500))
                                    .w_fill();
                                if let Some(d) = desc {
                                    label(ui, type_scale::CAPTION, p.text_secondary, d).w_fill();
                                }
                            });
                            ui.switch(checked, "").disabled(disabled);
                        });
                }
                FieldKind::Select { options } => {
                    let current = self.select.get(&field.key).cloned().unwrap_or_default();
                    let mut picked = None;
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        render_input_header(ui, p, &label_display, desc);
                        ui.flow().w_fill().gap(6.0).children(|ui| {
                            for opt in options {
                                let active = current == opt.value;
                                let opt_label = if opt.label.trim().is_empty() {
                                    opt.value.as_str()
                                } else {
                                    opt.label.as_str()
                                };
                                if decl_option_chip(
                                    ui,
                                    p,
                                    format!("{key_prefix}-sel-{}-{}", field.key, opt.value),
                                    opt_label,
                                    active,
                                    DeclChipStyle {
                                        height: 30.0,
                                        px: 12.0,
                                        inactive_bg: p.surface_container_high,
                                        show_check: false,
                                    },
                                ) && !disabled
                                {
                                    picked = Some(opt.value.clone());
                                }
                            }
                        });
                        if let Some(opt_desc) = options
                            .iter()
                            .find(|o| o.value == current)
                            .and_then(|o| o.description.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            label(ui, type_scale::CAPTION, p.text_secondary, opt_desc).w_fill();
                        }
                    });
                    if let Some(val) = picked {
                        self.select.insert(field.key.clone(), val);
                    }
                }
                FieldKind::MultilineText | FieldKind::StringList | FieldKind::JsonObject => {
                    let ph =
                        if matches!(field.kind, FieldKind::StringList) && placeholder.is_empty() {
                            "每行填写一项"
                        } else {
                            placeholder
                        };
                    let rows = if matches!(field.kind, FieldKind::MultilineText) {
                        6
                    } else {
                        4
                    };
                    let val = self.text.entry(field.key.clone()).or_default();
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        render_input_header(ui, p, &label_display, desc);
                        ui.textarea(val).multiline(rows).mono().placeholder(ph);
                    });
                }
                FieldKind::Integer { .. } | FieldKind::Number { .. } | FieldKind::Text => {
                    let val = self.text.entry(field.key.clone()).or_default();
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        render_input_header(ui, p, &label_display, desc);
                        ui.text_input(val).placeholder(placeholder).w_fill();
                    });
                }
                _ => {
                    let val = self.text.entry(field.key.clone()).or_default();
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        render_input_header(ui, p, &label_display, desc);
                        ui.text_input(val).placeholder(placeholder).w_fill();
                    });
                }
            },
        );
    }

    /// Validate required visible fields and build a typed JSON map (merged with `context`).
    pub(in crate::ui) fn build_values(
        &self,
        inputs: &[FieldSpec],
    ) -> Result<Map<String, Value>, String> {
        let preview = self.preview_values(inputs);
        let mut map = self.context.clone();
        for field in inputs {
            if !is_field_visible(field, &preview) {
                continue;
            }
            let flabel = field_display_label(field);
            match &field.kind {
                FieldKind::Bool => {
                    let v = self.bools.get(&field.key).copied().unwrap_or(false);
                    map.insert(field.key.clone(), Value::Bool(v));
                }
                FieldKind::Select { .. } => {
                    let v = self
                        .select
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
                    let raw = self
                        .text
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
                    let raw = self
                        .text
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
                    let raw = self.text.get(&field.key).map(String::as_str).unwrap_or("");
                    let items: Vec<Value> = raw
                        .lines()
                        .filter(|line| !line.is_empty())
                        .map(|line| Value::String(line.to_string()))
                        .collect();
                    if field.required && items.is_empty() {
                        return Err(format!("请至少填写一项「{flabel}」"));
                    }
                    map.insert(field.key.clone(), Value::Array(items));
                }
                FieldKind::JsonObject => {
                    let raw = self
                        .text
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
                FieldKind::MultilineText => {
                    let raw = self.text.get(&field.key).cloned().unwrap_or_default();
                    if field.required && raw.trim().is_empty() {
                        return Err(format!("请填写「{flabel}」"));
                    }
                    if !raw.trim().is_empty() || field.required {
                        map.insert(field.key.clone(), Value::String(raw));
                    }
                }
                _ => {
                    let raw = self
                        .text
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
        Ok(map)
    }
}

fn render_input_header(ui: &mut Ui<'_>, p: &Palette, label_display: &str, desc: Option<&str>) {
    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
        label(ui, type_scale::SUB, p.text_primary, label_display)
            .font_weight(weight(500))
            .w_fill();
        if let Some(d) = desc {
            label(ui, type_scale::CAPTION, p.text_secondary, d).w_fill();
        }
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use zenpie_decl::{SelectOption, VisibleWhen};

    use super::*;

    fn sample_dynamic_inputs() -> Vec<FieldSpec> {
        vec![
            FieldSpec {
                key: "mode".into(),
                label: "模式".into(),
                description: None,
                kind: FieldKind::Select {
                    options: vec![
                        SelectOption {
                            value: "alpha".into(),
                            label: "Alpha".into(),
                            description: Some("Alpha desc".into()),
                        },
                        SelectOption {
                            value: "beta".into(),
                            label: "Beta".into(),
                            description: None,
                        },
                    ],
                },
                required: true,
                default: Some(json!("alpha")),
                placeholder: None,
                group: None,
                visible_when: None,
                advanced: false,
            },
            FieldSpec {
                key: "alpha_target".into(),
                label: "Alpha 目标".into(),
                description: None,
                kind: FieldKind::Text,
                required: true,
                default: None,
                placeholder: None,
                group: None,
                visible_when: Some(VisibleWhen {
                    field: "mode".into(),
                    equals: json!("alpha"),
                }),
                advanced: false,
            },
            FieldSpec {
                key: "beta_items".into(),
                label: "Beta 列表".into(),
                description: None,
                kind: FieldKind::StringList,
                required: true,
                default: None,
                placeholder: None,
                group: None,
                visible_when: Some(VisibleWhen {
                    field: "mode".into(),
                    equals: json!("beta"),
                }),
                advanced: false,
            },
        ]
    }

    #[test]
    fn visible_when_switches_active_fields_and_skips_hidden_required_validation() {
        let inputs = sample_dynamic_inputs();
        let mut form = DeclActionFormState::from_inputs(&inputs, &Map::new(), Map::new());

        assert!(form.is_visible(&inputs[1], &inputs));
        assert!(!form.is_visible(&inputs[2], &inputs));
        assert!(
            form.build_values(&inputs).is_err(),
            "visible required field must fail when empty"
        );

        form.text.insert("alpha_target".into(), "  hello  ".into());
        let alpha_vals = form
            .build_values(&inputs)
            .expect("hidden beta_items must not block submit");
        assert_eq!(alpha_vals["mode"], json!("alpha"));
        assert_eq!(alpha_vals["alpha_target"], json!("hello"));
        assert!(!alpha_vals.contains_key("beta_items"));

        // Switch mode to beta -> alpha_target becomes hidden, beta_items becomes required
        form.select.insert("mode".into(), "beta".into());
        assert!(!form.is_visible(&inputs[1], &inputs));
        assert!(form.is_visible(&inputs[2], &inputs));
        assert!(form.build_values(&inputs).is_err());

        form.text
            .insert("beta_items".into(), "one\ntwo with spaces\n".into());
        let beta_vals = form.build_values(&inputs).expect("beta values");
        assert_eq!(beta_vals["beta_items"], json!(["one", "two with spaces"]));
        assert!(!beta_vals.contains_key("alpha_target"));
    }

    #[test]
    fn fixed_context_drives_visible_when_for_edit_forms() {
        let inputs = vec![
            FieldSpec {
                key: "a".into(),
                label: "A".into(),
                description: None,
                kind: FieldKind::Text,
                required: true,
                default: None,
                placeholder: None,
                group: None,
                visible_when: Some(VisibleWhen {
                    field: "transport".into(),
                    equals: json!("http"),
                }),
                advanced: false,
            },
            FieldSpec {
                key: "b".into(),
                label: "B".into(),
                description: None,
                kind: FieldKind::Text,
                required: true,
                default: None,
                placeholder: None,
                group: None,
                visible_when: Some(VisibleWhen {
                    field: "transport".into(),
                    equals: json!("stdio"),
                }),
                advanced: false,
            },
        ];
        let mut ctx = Map::new();
        ctx.insert("transport".into(), json!("stdio"));
        let mut init = Map::new();
        init.insert("b".into(), json!("uvx"));
        let form = DeclActionFormState::from_inputs(&inputs, &init, ctx);
        assert!(!form.is_visible(&inputs[0], &inputs));
        assert!(form.is_visible(&inputs[1], &inputs));
        let vals = form.build_values(&inputs).expect("stdio edit vals");
        assert_eq!(vals["transport"], json!("stdio"));
        assert_eq!(vals["b"], json!("uvx"));
        assert!(!vals.contains_key("a"));
    }
}
