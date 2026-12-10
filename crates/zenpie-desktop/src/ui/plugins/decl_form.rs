//! `zenpie-decl 1.1` `StatusView` 与 `ConfigSchema` 声明式表单渲染及字段校验合并。

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::*;
use zenpie_decl::{ConfigSchema, FieldKind, FieldSpec, StatusTone, StatusView};

use super::decl_merge::{is_field_visible, status_tone_to_status};
use super::inspector::{PluginInspectorView, SAVE_BLOCKED_NOT_LOADED};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{c, dot, hairline_h, mask_account, mono, text, tonal_section, weight};
use crate::ui::key_sheet::{open_add_key_sheet, open_edit_key_sheet};
use crate::ui::motion::state_layer_hover;

/// 底部保存操作栏：`blocked` 非空时在按钮左侧平实说明当前暂不可保存的原因。
pub(super) fn save_row(
    p: &Palette,
    blocked: Option<&'static str>,
    button: impl IntoElement,
) -> Div {
    let mut row = div()
        .pt(px(4.))
        .flex()
        .items_center()
        .justify_end()
        .gap(px(10.));
    if let Some(msg) = blocked {
        row = row.child(
            div()
                .debug_selector(|| "inspector-save-blocked".to_string())
                .flex_1()
                .min_w_0()
                .child(text(type_scale::SUB, p.text_secondary, msg)),
        );
    }
    row.child(div().flex_none().child(button))
}

impl PluginInspectorView {
    #[inline(never)]
    pub(super) fn render_status_view(&self, sv: &StatusView, cx: &App) -> AnyElement {
        let p = &self.palette;
        let overall = status_tone_to_status(sv.tone);
        let mut box_el = tonal_section(p)
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .p(px(14.))
            .gap(px(8.));

        if let Some(summary) = sv.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            box_el = box_el.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(p, overall))
                    .child(
                        div().flex_1().min_w_0().child(
                            text(type_scale::BODY, p.text_primary, summary.to_string())
                                .font_weight(weight(600)),
                        ),
                    ),
            );
        }

        for (idx, item) in sv.items.iter().enumerate() {
            let st = status_tone_to_status(item.tone);
            let show_dot = !matches!(item.tone, StatusTone::Neutral | StatusTone::Unknown);
            let val_text = mask_account(&item.value, self.hide_accounts);
            let mut right = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_start()
                .justify_end()
                .gap(px(6.));
            if show_dot {
                right = right.child(div().pt(px(5.)).child(dot(p, st)));
            }
            right = right.child(div().flex_1().min_w_0().child(if item.mono {
                mono(p.text_primary, val_text, cx)
            } else {
                text(type_scale::SUB, p.text_primary, val_text)
            }));

            let mut row = div()
                .w_full()
                .min_w_0()
                .flex()
                .items_start()
                .gap(px(12.))
                .child(div().max_w(px(136.)).flex_none().child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    item.label.clone(),
                )))
                .child(right);
            if idx > 0 || sv.summary.is_some() {
                row = row.pt(px(6.)).border_t_1().border_color(c(p.hairline));
            }
            box_el = box_el.child(row);
        }

        for notice in &sv.notices {
            if !notice.trim().is_empty() {
                box_el = box_el.child(text(type_scale::SUB, p.warn, notice.clone()));
            }
        }

        box_el.into_any_element()
    }

    #[inline(never)]
    pub(super) fn render_schema_form_section(
        &self,
        schema: &ConfigSchema,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        let preview_map = self.current_draft_preview_map(cx);
        let mut normal_groups: Vec<(String, Vec<FieldSpec>)> = Vec::new();
        let mut advanced_fields: Vec<FieldSpec> = Vec::new();

        for field in &schema.fields {
            if !is_field_visible(field, &preview_map) {
                continue;
            }
            if field.advanced {
                advanced_fields.push(field.clone());
            } else {
                let gname = field
                    .group
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("配置选项")
                    .to_string();
                if let Some((_, list)) = normal_groups.iter_mut().find(|(g, _)| g == &gname) {
                    list.push(field.clone());
                } else {
                    normal_groups.push((gname, vec![field.clone()]));
                }
            }
        }

        let mut form_box = tonal_section(&p).flex_shrink_0().p(px(16.)).gap(px(14.));
        if let Some(title) = schema.title.as_deref().filter(|s| !s.trim().is_empty()) {
            form_box = form_box.child(text(type_scale::GROUP, p.text_primary, title.to_string()));
        }
        if let Some(desc) = schema
            .description
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            form_box = form_box.child(text(type_scale::SUB, p.text_secondary, desc.to_string()));
        }

        for (g_idx, (g_name, fields)) in normal_groups.iter().enumerate() {
            if g_idx > 0 {
                form_box = form_box.child(hairline_h(&p));
            }
            if normal_groups.len() > 1 {
                form_box = form_box.child(text(type_scale::SUB, p.text_secondary, g_name.clone()));
            }
            for field in fields {
                form_box = form_box.child(self.render_field(field, cx));
            }
        }

        if !advanced_fields.is_empty() {
            let mut adv = div().pt(px(4.)).flex().flex_col().gap(px(10.)).child(
                div()
                    .id("inspector-toggle-advanced-fields")
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Icon::new(if self.show_advanced_fields {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(px(13.))
                        .text_color(c(p.text_secondary)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!("更多选项（{}）", advanced_fields.len()),
                    ))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.show_advanced_fields = !this.show_advanced_fields;
                        cx.notify();
                    })),
            );
            if self.show_advanced_fields {
                adv = adv.children(advanced_fields.iter().map(|f| self.render_field(f, cx)));
            }
            form_box = form_box.child(adv);
        }

        let schema_for_save = schema.clone();
        let blocked = (!self.busy && !self.detail_loaded).then_some(SAVE_BLOCKED_NOT_LOADED);
        form_box = form_box.child(save_row(
            &p,
            blocked,
            Button::new("inspector-save-schema")
                .label(if self.busy && self.busy_saving {
                    "保存中…"
                } else if self.busy {
                    "读取中…"
                } else {
                    "保存配置"
                })
                .primary()
                .compact()
                .disabled(self.busy || !self.detail_loaded)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.save_schema_form(&schema_for_save, window, cx);
                })),
        ));
        form_box.into_any_element()
    }

    #[inline(never)]
    pub(super) fn render_field(&self, field: &FieldSpec, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let label = if field.label.trim().is_empty() {
            field.key.clone()
        } else {
            field.label.clone()
        };
        let label_display = if field.required {
            format!("{label} *")
        } else {
            label.clone()
        };

        let mut header =
            div().flex().flex_col().gap(px(2.)).child(
                text(type_scale::BODY, p.text_primary, label_display).font_weight(weight(500)),
            );
        if let Some(desc) = field
            .description
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            header = header.child(text(type_scale::SUB, p.text_secondary, desc.to_string()));
        }

        match &field.kind {
            FieldKind::Bool => {
                let checked = self.bool_fields.get(&field.key).copied().unwrap_or(false);
                let key = field.key.clone();
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().child(header))
                    .child(
                        Switch::new(SharedString::from(format!("decl-bool-{}", field.key)))
                            .checked(checked)
                            .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                this.bool_fields.insert(key.clone(), *v);
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }
            FieldKind::Text => {
                let mut col = div().flex().flex_col().gap(px(6.)).child(header);
                if let Some(ent) = self.text_fields.get(&field.key) {
                    col = col.child(Input::new(ent));
                }
                col.into_any_element()
            }
            FieldKind::Integer { min, max } => {
                let range_hint = match (min, max) {
                    (Some(lo), Some(hi)) => Some(format!("范围 {lo} ~ {hi}")),
                    (Some(lo), None) => Some(format!("最小 {lo}")),
                    (None, Some(hi)) => Some(format!("最大 {hi}")),
                    (None, None) => None,
                };
                let mut top = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(header);
                if let Some(r) = range_hint {
                    top = top.child(text(type_scale::SUB, p.text_tertiary, r));
                }
                let mut col = div().flex().flex_col().gap(px(6.)).child(top);
                if let Some(ent) = self.text_fields.get(&field.key) {
                    col = col.child(Input::new(ent));
                }
                col.into_any_element()
            }
            FieldKind::Number { min, max } => {
                let range_hint = match (min, max) {
                    (Some(lo), Some(hi)) => Some(format!("范围 {lo} ~ {hi}")),
                    (Some(lo), None) => Some(format!("最小 {lo}")),
                    (None, Some(hi)) => Some(format!("最大 {hi}")),
                    (None, None) => None,
                };
                let mut top = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(header);
                if let Some(r) = range_hint {
                    top = top.child(text(type_scale::SUB, p.text_tertiary, r));
                }
                let mut col = div().flex().flex_col().gap(px(6.)).child(top);
                if let Some(ent) = self.text_fields.get(&field.key) {
                    col = col.child(Input::new(ent));
                }
                col.into_any_element()
            }
            FieldKind::MultilineText | FieldKind::StringList | FieldKind::JsonObject => {
                let mut col = div().flex().flex_col().gap(px(6.)).child(header);
                if let Some(ent) = self.multiline_fields.get(&field.key) {
                    col = col.child(Textarea::new(ent).h(px(96.)));
                }
                col.into_any_element()
            }
            FieldKind::Select { options } => {
                let current = self
                    .select_fields
                    .get(&field.key)
                    .map(String::as_str)
                    .unwrap_or("");
                let hover_bg = state_layer_hover(p, false);
                let mut pills = div().flex().flex_wrap().gap(px(6.));
                for opt in options {
                    let active = current == opt.value;
                    let key = field.key.clone();
                    let val = opt.value.clone();
                    let opt_label = if opt.label.trim().is_empty() {
                        opt.value.clone()
                    } else {
                        opt.label.clone()
                    };
                    let mut pill = div()
                        .id(SharedString::from(format!(
                            "decl-sel-{}-{}",
                            field.key, opt.value
                        )))
                        .h(px(30.))
                        .px(px(12.))
                        .rounded(px(size::COMPACT_TRACK_RADIUS))
                        .cursor_pointer()
                        .bg(if active {
                            c(p.primary_container)
                        } else {
                            c(p.surface_container_high)
                        })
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
                            .font_weight(weight(if active {
                                600
                            } else {
                                400
                            })),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.select_fields.insert(key.clone(), val.clone());
                            cx.notify();
                        }));
                    if !active {
                        pill = pill.hover(move |h| h.bg(hover_bg));
                    }
                    pills = pills.child(pill);
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(header)
                    .child(pills)
                    .into_any_element()
            }
            FieldKind::MultiSelect { options } => {
                let selected_set = self.multi_fields.get(&field.key);
                let hover_bg = state_layer_hover(p, false);
                let mut pills = div().flex().flex_wrap().gap(px(6.));
                for opt in options {
                    let active = selected_set.is_some_and(|s| s.contains(&opt.value));
                    let key = field.key.clone();
                    let val = opt.value.clone();
                    let opt_label = if opt.label.trim().is_empty() {
                        opt.value.clone()
                    } else {
                        opt.label.clone()
                    };
                    let mut pill = div()
                        .id(SharedString::from(format!(
                            "decl-msel-{}-{}",
                            field.key, opt.value
                        )))
                        .h(px(30.))
                        .px(px(11.))
                        .rounded(px(size::COMPACT_TRACK_RADIUS))
                        .cursor_pointer()
                        .bg(if active {
                            c(p.primary_container)
                        } else {
                            c(p.surface_container_high)
                        })
                        .flex()
                        .items_center()
                        .gap(px(5.));
                    if active {
                        pill = pill.child(
                            Icon::new(IconName::Check)
                                .size(px(12.))
                                .text_color(c(p.on_primary_container)),
                        );
                    } else {
                        pill = pill.hover(move |h| h.bg(hover_bg));
                    }
                    pill = pill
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
                            .font_weight(weight(if active {
                                600
                            } else {
                                400
                            })),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let set = this.multi_fields.entry(key.clone()).or_default();
                            if set.contains(&val) {
                                set.remove(&val);
                            } else {
                                set.insert(val.clone());
                            }
                            cx.notify();
                        }));
                    pills = pills.child(pill);
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(header)
                    .child(pills)
                    .into_any_element()
            }
            FieldKind::Secret { pool } => self.render_secret_field(&label, header, pool, cx),
            FieldKind::AllowHosts => {
                let mut col = div().flex().flex_col().gap(px(6.)).child(header);
                if let Some(ent) = self.hosts_input.as_ref() {
                    col = col.child(Textarea::new(ent).h(px(88.)));
                }
                col.into_any_element()
            }
            FieldKind::Unknown | _ => div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(header)
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "当前版本暂不支持该图形配置项，可在页面底部「原始设置」中修改。",
                ))
                .into_any_element(),
        }
    }

    fn render_secret_field(
        &self,
        label: &str,
        header: Div,
        pool: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let pool_name = if pool.trim().is_empty() {
            "default".to_string()
        } else {
            pool.to_string()
        };
        let matched_pool = self
            .keypools
            .iter()
            .find(|kp| kp.plugin == self.row.id && kp.pool == pool_name);
        let tx_add = self.tx.clone();
        let plugin_id = self.row.id.clone();
        let add_pool = pool_name.clone();
        let add_title = format!("添加密钥 · {label}");

        let mut secret_box = div()
            .p(px(12.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.surface_container_high))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(header))
                    .child(
                        Button::new(SharedString::from(format!(
                            "decl-secret-add-{}-{}",
                            self.row.id, pool_name
                        )))
                        .label("添加密钥")
                        .icon(IconName::Plus)
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_add_key_sheet(
                                window,
                                cx,
                                tx_add.clone(),
                                plugin_id.clone(),
                                add_pool.clone(),
                                add_title.clone(),
                            );
                        }),
                    ),
            );

        match matched_pool {
            Some(kp) if !kp.keys.is_empty() => {
                for k in &kp.keys {
                    let tx_edit = self.tx.clone();
                    let p_edit = self.row.id.clone();
                    let pool_edit = pool_name.clone();
                    let key_clone = k.clone();
                    let p_rm = self.row.id.clone();
                    let pool_rm = pool_name.clone();
                    let key_id_rm = k.id;
                    let k_label = mask_account(
                        if k.label.trim().is_empty() {
                            "默认密钥"
                        } else {
                            k.label.as_str()
                        },
                        self.hide_accounts,
                    );
                    let k_st = if k.cooldown_secs.unwrap_or(0) > 0 {
                        Status::Warn
                    } else {
                        Status::Ok
                    };

                    secret_box =
                        secret_box.child(
                            div()
                                .pt(px(8.))
                                .border_t_1()
                                .border_color(c(p.hairline))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(dot(p, k_st))
                                        .child(text(type_scale::SUB, p.text_primary, k_label))
                                        .child(mono(p.text_secondary, k.masked.clone(), cx)),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "decl-secret-edit-{}-{}",
                                                pool_name, k.id
                                            )))
                                            .label("修改")
                                            .ghost()
                                            .compact()
                                            .on_click(move |_, window, cx| {
                                                open_edit_key_sheet(
                                                    window,
                                                    cx,
                                                    tx_edit.clone(),
                                                    p_edit.clone(),
                                                    pool_edit.clone(),
                                                    key_clone.clone(),
                                                );
                                            }),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "decl-secret-rm-{}-{}",
                                                pool_name, k.id
                                            )))
                                            .label("删除")
                                            .danger()
                                            .ghost()
                                            .compact()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let _ = this.tx.send(Command::RemovePoolKey {
                                                    plugin: p_rm.clone(),
                                                    pool: pool_rm.clone(),
                                                    key_id: key_id_rm,
                                                });
                                                cx.notify();
                                            })),
                                        ),
                                ),
                        );
                }
            }
            _ => {
                secret_box = secret_box.child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "尚未添加密钥（保存后在本地自动加密存储）",
                ));
            }
        }
        secret_box.into_any_element()
    }
}
