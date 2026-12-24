use super::decl_form::{
    DeclChipStyle, field_required_label, render_advanced_toggle, render_decl_field_header,
    render_decl_select_chips,
};
pub use super::decl_form::{field_description, field_display_label, field_placeholder};
use super::decl_merge::{
    is_field_visible, parse_integer_field, parse_json_object_field, parse_number_field,
};
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{ContainerDynExt, label};
use cpui::Ui;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use zenpie_decl::{ActionSpec, FieldKind, FieldSpec, PluginUiDescribe, SelectOption};

pub fn find_action<'a>(describe: &'a PluginUiDescribe, action_id: &str) -> Option<&'a ActionSpec> {
    describe.actions.iter().find(|a| a.id == action_id)
}

pub fn find_input<'a>(action: &'a ActionSpec, key: &str) -> Option<&'a FieldSpec> {
    action.inputs.iter().find(|f| f.key == key)
}

pub fn select_options(field: &FieldSpec) -> &[SelectOption] {
    match &field.kind {
        FieldKind::Select { options } | FieldKind::MultiSelect { options } => options.as_slice(),
        _ => &[],
    }
}

pub fn value_to_string(value: &Value, kind: &FieldKind) -> String {
    match (kind, value) {
        (FieldKind::StringList, Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n"),
        (FieldKind::JsonObject, Value::Object(_)) => {
            zenpie_x::json::to_string_pretty(value).unwrap_or_default()
        }
        (_, Value::String(s)) => s.clone(),
        (_, Value::Number(n)) => n.to_string(),
        (_, Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

#[derive(Debug, Clone, Default)]
pub struct DeclActionFormState {
    pub text: BTreeMap<String, String>,
    pub select: BTreeMap<String, String>,
    pub bools: BTreeMap<String, bool>,
    pub context: Map<String, Value>,
    pub show_advanced: bool,
}

impl DeclActionFormState {
    fn seed_missing(&mut self, inputs: &[FieldSpec], initial: Option<&Map<String, Value>>) {
        for field in inputs {
            let seed = initial
                .and_then(|m| m.get(&field.key))
                .or(field.default.as_ref());
            match &field.kind {
                FieldKind::Bool => {
                    self.bools
                        .entry(field.key.clone())
                        .or_insert_with(|| seed.and_then(Value::as_bool).unwrap_or(false));
                }
                FieldKind::Select { options } => {
                    self.select.entry(field.key.clone()).or_insert_with(|| {
                        seed.and_then(Value::as_str)
                            .map(str::to_string)
                            .filter(|s| !s.is_empty())
                            .or_else(|| options.first().map(|o| o.value.clone()))
                            .unwrap_or_default()
                    });
                }
                _ => {
                    self.text.entry(field.key.clone()).or_insert_with(|| {
                        seed.map(|v| value_to_string(v, &field.kind))
                            .unwrap_or_default()
                    });
                }
            }
        }
    }

    pub fn from_inputs(
        inputs: &[FieldSpec],
        initial: &Map<String, Value>,
        context: Map<String, Value>,
    ) -> Self {
        let mut state = Self {
            context,
            ..Self::default()
        };
        state.seed_missing(inputs, Some(initial));
        state
    }

    pub fn sync_defaults(&mut self, inputs: &[FieldSpec]) {
        self.seed_missing(inputs, None);
    }

    pub fn preview_values(&self, inputs: &[FieldSpec]) -> Map<String, Value> {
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
                        let t = v.trim();
                        let val = t
                            .parse::<i64>()
                            .map(Value::from)
                            .unwrap_or_else(|_| Value::String(t.to_string()));
                        preview.insert(field.key.clone(), val);
                    }
                }
                FieldKind::Number { .. } => {
                    if let Some(v) = self.text.get(&field.key) {
                        let t = v.trim();
                        let val = t
                            .parse::<f64>()
                            .ok()
                            .filter(|n| n.is_finite())
                            .map(Value::from)
                            .unwrap_or_else(|| Value::String(t.to_string()));
                        preview.insert(field.key.clone(), val);
                    }
                }
                FieldKind::StringList => {
                    if let Some(v) = self.text.get(&field.key) {
                        let items = v
                            .lines()
                            .filter(|l| !l.is_empty())
                            .map(|l| Value::String(l.to_string()))
                            .collect();
                        preview.insert(field.key.clone(), Value::Array(items));
                    }
                }
                FieldKind::JsonObject => {
                    if let Some(v) = self.text.get(&field.key)
                        && let Ok(parsed) = zenpie_x::json::from_str::<Value>(v.trim())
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

    pub fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        key_prefix: &str,
        inputs: &[FieldSpec],
        disabled: bool,
    ) {
        self.sync_defaults(inputs);
        let preview = self.preview_values(inputs);
        let (mut normal, mut advanced) = (Vec::new(), Vec::new());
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
            ui.column().w_fill().pt(4.0).gap(8.0).show(|ui| {
                render_advanced_toggle(ui, p, &mut self.show_advanced, advanced.len());
                if self.show_advanced {
                    for field in advanced {
                        self.render_single_field(ui, p, key_prefix, field, disabled);
                    }
                }
            });
        }
    }

    pub fn render_single_field(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        key_prefix: &str,
        field: &FieldSpec,
        disabled: bool,
    ) {
        let label_display = field_required_label(field);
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
                        .show(|ui| {
                            render_input_header(ui, p, &label_display, desc);
                            ui.switch(checked, "").disabled(disabled);
                        });
                }
                FieldKind::Select { options } => {
                    let current = self.select.get(&field.key).cloned().unwrap_or_default();
                    let mut picked = None;
                    ui.column().w_fill().gap(6.0).show(|ui| {
                        render_input_header(ui, p, &label_display, desc);
                        picked = render_decl_select_chips(
                            ui,
                            p,
                            (&format!("{key_prefix}-sel"), &field.key),
                            options,
                            DeclChipStyle {
                                height: 30.0,
                                px: 12.0,
                                inactive_bg: p.surface_container_high,
                                show_check: false,
                            },
                            disabled,
                            |v| v == current,
                        );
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
                    ui.column().w_fill().gap(6.0).show(|ui| {
                        render_input_header(ui, p, &label_display, desc);
                        ui.textarea(val).multiline(rows).mono().placeholder(ph);
                    });
                }
                _ => {
                    let val = self.text.entry(field.key.clone()).or_default();
                    ui.column().w_fill().gap(6.0).show(|ui| {
                        render_input_header(ui, p, &label_display, desc);
                        ui.text_input(val).placeholder(placeholder).w_fill();
                    });
                }
            },
        );
    }

    pub fn build_values(&self, inputs: &[FieldSpec]) -> Result<Map<String, Value>, String> {
        let preview = self.preview_values(inputs);
        let mut map = self.context.clone();
        for field in inputs {
            if !is_field_visible(field, &preview) {
                continue;
            }
            let flabel = field_display_label(field);
            let raw_trim = self
                .text
                .get(&field.key)
                .map(|s| s.trim())
                .unwrap_or_default();
            match &field.kind {
                FieldKind::Bool => {
                    map.insert(
                        field.key.clone(),
                        Value::Bool(self.bools.get(&field.key).copied().unwrap_or(false)),
                    );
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
                    if raw_trim.is_empty() {
                        if field.required {
                            return Err(format!("请填写「{flabel}」"));
                        }
                        continue;
                    }
                    map.insert(
                        field.key.clone(),
                        Value::from(parse_integer_field(raw_trim, flabel, min, max)?),
                    );
                }
                FieldKind::Number { min, max } => {
                    if raw_trim.is_empty() {
                        if field.required {
                            return Err(format!("请填写「{flabel}」"));
                        }
                        continue;
                    }
                    map.insert(
                        field.key.clone(),
                        Value::from(parse_number_field(raw_trim, flabel, min, max)?),
                    );
                }
                FieldKind::StringList => {
                    let items: Vec<Value> = self
                        .text
                        .get(&field.key)
                        .map(String::as_str)
                        .unwrap_or("")
                        .lines()
                        .filter(|l| !l.is_empty())
                        .map(|l| Value::String(l.to_string()))
                        .collect();
                    if field.required && items.is_empty() {
                        return Err(format!("请至少填写一项「{flabel}」"));
                    }
                    map.insert(field.key.clone(), Value::Array(items));
                }
                FieldKind::JsonObject => {
                    if raw_trim.is_empty() {
                        if field.required {
                            return Err(format!("请填写「{flabel}」"));
                        }
                        continue;
                    }
                    map.insert(
                        field.key.clone(),
                        parse_json_object_field(raw_trim, flabel)?,
                    );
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
                    if field.required && raw_trim.is_empty() {
                        return Err(format!("请填写「{flabel}」"));
                    }
                    if !raw_trim.is_empty() || field.required {
                        map.insert(field.key.clone(), Value::String(raw_trim.to_string()));
                    }
                }
            }
        }
        Ok(map)
    }
}

pub fn render_input_header(ui: &mut Ui<'_>, p: &Palette, label_display: &str, desc: Option<&str>) {
    render_decl_field_header(
        ui,
        p,
        type_scale::SUB,
        type_scale::CAPTION,
        label_display,
        desc,
    );
}
