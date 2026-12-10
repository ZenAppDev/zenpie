//! `zenpie-decl 1.1` `ActionSpec` 动作面板与只读 `DeclNode`（键值对、表格、进度条、图表、链接）渲染层。

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::*;
use serde_json::{Map, Value};
use zenpie_decl::{ActionSpec, ActionStyle, DeclNode, FieldKind};

use super::inspector::PluginInspectorView;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{c, mask_account, mono, text, tonal_section, weight};
use crate::ui::motion::state_layer_hover;

/// 只读 `DeclNode::Table` 最大直接展示行数，超出部分在底部汇总提示。
pub(super) const DECL_TABLE_ROW_LIMIT: usize = 40;
/// 只读表格首列固定宽度，其余列平分剩余宽度并支持两行换行。
const DECL_TABLE_FIRST_COL_W: f32 = 96.0;

/// 只读 `DeclNode::KeyValue` 行：严格约束在 `520px` 抽屉宽度内自动多行折行，绝不横向溢出。
pub(super) fn decl_key_value_row(p: &Palette, label: String, value: String) -> Div {
    div()
        .debug_selector(|| "inspector-decl-kv-row".to_string())
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .gap(px(12.))
        .child(
            div()
                .w(px(108.))
                .flex_none()
                .child(text(type_scale::SUB, p.text_secondary, label)),
        )
        .child(
            div()
                .debug_selector(|| "inspector-decl-kv-value".to_string())
                .flex_1()
                .min_w_0()
                .child(text(type_scale::BODY, p.text_primary, value)),
        )
}

impl PluginInspectorView {
    #[inline(never)]
    pub(super) fn render_actions_section(
        &self,
        all_actions: Vec<ActionSpec>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if all_actions.is_empty() {
            return None;
        }
        let p = self.palette;
        let mut action_row = div().flex().flex_wrap().gap(px(8.));
        for act in all_actions {
            let label = if act.label.trim().is_empty() {
                act.id.clone()
            } else {
                act.label.clone()
            };
            let act_id_sel = act.id.clone();
            let act_clone = act.clone();
            let btn = Button::new(SharedString::from(format!("decl-act-{}", act.id)))
                .label(label)
                .compact();
            let styled = match act.style {
                ActionStyle::Primary => btn.primary(),
                ActionStyle::Danger => btn.danger().outline(),
                ActionStyle::Default | ActionStyle::Unknown | _ => btn.outline(),
            };
            action_row = action_row.child(
                div()
                    .debug_selector(move || format!("decl-action-btn-{act_id_sel}"))
                    .flex()
                    .child(styled.on_click(cx.listener(move |this, _, window, cx| {
                        this.start_action_or_invoke(act_clone.clone(), window, cx);
                    }))),
            );
        }

        let mut actions_box = tonal_section(&p)
            .flex_shrink_0()
            .p(px(14.))
            .gap(px(10.))
            .child(text(type_scale::GROUP, p.text_primary, "快捷操作"))
            .child(action_row);

        if let Some(pending) = &self.pending_action {
            let confirm_msg = pending
                .action
                .confirm
                .clone()
                .unwrap_or_else(|| format!("确认执行「{}」？", pending.action.label));
            let mut confirm_panel = div()
                .debug_selector(|| "inspector-pending-action-panel".to_string())
                .p(px(12.))
                .rounded(px(size::CARD_RADIUS))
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
                                Switch::new(SharedString::from(format!("act-bool-{k}")))
                                    .checked(checked)
                                    .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                        if let Some(pa) = &mut this.pending_action {
                                            pa.bool_inputs.insert(k.clone(), *v);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    );
                } else if let (FieldKind::Select { options }, Some(cur_val)) =
                    (&field.kind, pending.select_inputs.get(&field.key))
                {
                    let hover_bg = state_layer_hover(&p, false);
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
                        let mut pill =
                            div()
                                .id(SharedString::from(format!(
                                    "act-sel-{}-{}",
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
                                    if let Some(pa) = &mut this.pending_action {
                                        pa.select_inputs.insert(k.clone(), val.clone());
                                    }
                                    cx.notify();
                                }));
                        if !active {
                            pill = pill.hover(move |h| h.bg(hover_bg));
                        }
                        pills = pills.child(pill);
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

            confirm_panel = confirm_panel.child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("decl-act-cancel")
                            .label("取消")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pending_action = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .debug_selector(|| "decl-act-confirm".to_string())
                            .flex()
                            .child(
                                Button::new("decl-act-confirm")
                                    .label("确认执行")
                                    .primary()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let Some(pa) = this.pending_action.take() else {
                                            return;
                                        };
                                        let mut map = Map::new();
                                        for (k, ent) in &pa.text_inputs {
                                            map.insert(
                                                k.clone(),
                                                Value::String(
                                                    ent.read(cx).value().trim().to_string(),
                                                ),
                                            );
                                        }
                                        for (k, &b) in &pa.bool_inputs {
                                            map.insert(k.clone(), Value::Bool(b));
                                        }
                                        for (k, s) in &pa.select_inputs {
                                            map.insert(k.clone(), Value::String(s.clone()));
                                        }
                                        let _ = this.tx.send(Command::InvokePluginAction {
                                            plugin_id: this.row.id.clone(),
                                            action_id: pa.action.id.clone(),
                                            payload: Value::Object(map),
                                        });
                                        this.notice = Some(format!(
                                            "已执行「{}」",
                                            if pa.action.label.trim().is_empty() {
                                                pa.action.id
                                            } else {
                                                pa.action.label
                                            }
                                        ));
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
            actions_box = actions_box.child(confirm_panel);
        }

        Some(actions_box.into_any_element())
    }

    #[inline(never)]
    pub(super) fn render_decl_nodes_section(
        &self,
        decl_nodes: &[DeclNode],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if decl_nodes.is_empty() {
            return None;
        }
        let p = self.palette;
        let mut nodes_box = tonal_section(&p)
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .p(px(14.))
            .gap(px(10.));
        for node in decl_nodes {
            nodes_box = nodes_box.child(self.render_decl_node(node, cx));
        }
        if let Some((lbl, url)) = &self.pending_link {
            let url_copy = url.clone();
            nodes_box = nodes_box.child(
                div()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(c(p.surface_container_high))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(text(
                        type_scale::SUB,
                        p.text_primary,
                        format!("外部链接核对（{lbl}）"),
                    ))
                    .child(mono(p.text_secondary, url.clone(), cx))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.))
                            .child(
                                Button::new("decl-link-close")
                                    .label("关闭")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pending_link = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("decl-link-copy")
                                    .label("复制链接")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            url_copy.clone(),
                                        ));
                                        this.pending_link = None;
                                        this.notice = Some("已复制外部链接到剪贴板".into());
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }
        Some(nodes_box.into_any_element())
    }

    fn render_decl_node(&self, node: &DeclNode, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        match node {
            DeclNode::Section { title, children } => tonal_section(p)
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .p(px(14.))
                .gap(px(8.))
                .child(text(type_scale::GROUP, p.text_primary, title.clone()))
                .children(children.iter().map(|ch| self.render_decl_node(ch, cx)))
                .into_any_element(),
            DeclNode::KeyValue { label, value } => {
                decl_key_value_row(p, label.clone(), mask_account(value, self.hide_accounts))
                    .into_any_element()
            }
            DeclNode::Table { columns, rows } => {
                let cell = |ix: usize, el: Div| {
                    let slot = if ix == 0 {
                        div().w(px(DECL_TABLE_FIRST_COL_W)).flex_none()
                    } else {
                        div().flex_1().min_w_0()
                    };
                    slot.child(el.line_clamp(2).text_ellipsis())
                };
                let mut table = div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .rounded(px(8.))
                    .bg(c(p.surface_container_high))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex_shrink_0()
                            .px(px(10.))
                            .py(px(7.))
                            .border_b_1()
                            .border_color(c(p.hairline))
                            .flex()
                            .gap(px(10.))
                            .children(columns.iter().enumerate().map(|(ix, col)| {
                                cell(
                                    ix,
                                    text(type_scale::SUB, p.text_secondary, col.clone())
                                        .font_weight(weight(600)),
                                )
                            })),
                    );
                for (r_idx, row) in rows.iter().take(DECL_TABLE_ROW_LIMIT).enumerate() {
                    let mut row_el = div()
                        .debug_selector(move || format!("inspector-table-row-{r_idx}"))
                        .w_full()
                        .min_w_0()
                        .flex_shrink_0()
                        .px(px(10.))
                        .py(px(6.))
                        .flex()
                        .items_start()
                        .gap(px(10.))
                        .children(row.iter().enumerate().map(|(ix, value)| {
                            cell(ix, text(type_scale::SUB, p.text_primary, value.clone()))
                        }));
                    if r_idx > 0 {
                        row_el = row_el.border_t_1().border_color(c(p.hairline));
                    }
                    table = table.child(row_el);
                }
                let hidden = rows.len().saturating_sub(DECL_TABLE_ROW_LIMIT);
                if hidden > 0 {
                    table = table.child(
                        div()
                            .debug_selector(|| "inspector-table-more".to_string())
                            .px(px(10.))
                            .py(px(6.))
                            .border_t_1()
                            .border_color(c(p.hairline))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!("还有 {hidden} 行未显示"),
                            )),
                    );
                }
                table.into_any_element()
            }
            DeclNode::Meter { label, value } => {
                let ratio = value.clamp(0.0, 1.0) as f32;
                let pct = (ratio * 100.0).round() as u32;
                let fill_w = (220.0_f32 * ratio).round();
                let bar_color = if ratio >= 0.95 {
                    p.error
                } else if ratio >= 0.80 {
                    p.warn
                } else {
                    p.accent
                };
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                label.clone(),
                            )))
                            .child(
                                text(type_scale::SUB, p.text_primary, format!("{pct}%"))
                                    .flex_none(),
                            ),
                    )
                    .child(
                        div()
                            .w(px(220.))
                            .h(px(7.))
                            .rounded_full()
                            .bg(c(p.surface_container_high))
                            .overflow_hidden()
                            .child(div().w(px(fill_w)).h_full().rounded_full().bg(c(bar_color))),
                    )
                    .into_any_element()
            }
            DeclNode::Chart { title, points } => {
                let max = points.iter().copied().fold(f64::MIN, f64::max).max(1.0);
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(text(type_scale::SUB, p.text_secondary, title.clone()))
                    .child(div().h(px(72.)).flex().items_end().gap(px(4.)).children(
                        points.iter().take(48).map(|v| {
                            let h = ((*v / max).clamp(0.05, 1.0) * 64.0) as f32;
                            div().flex_1().h(px(h)).rounded_t(px(3.)).bg(c(p.accent))
                        }),
                    ))
                    .into_any_element()
            }
            DeclNode::Form { children } => div()
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(children.iter().map(|ch| self.render_decl_node(ch, cx)))
                .into_any_element(),
            DeclNode::Link { label, url } => {
                let lbl = label.clone();
                let u = url.clone();
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(text(
                        type_scale::SUB,
                        p.text_primary,
                        label.clone(),
                    )))
                    .child(
                        div().flex_none().child(
                            Button::new(SharedString::from(format!("decl-link-{label}")))
                                .label("查看链接")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pending_link = Some((lbl.clone(), u.clone()));
                                    cx.notify();
                                })),
                        ),
                    )
                    .into_any_element()
            }
            DeclNode::Unknown | _ => div()
                .w_full()
                .min_w_0()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(c(p.surface_container_high))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "此区域需更新桌面端后显示",
                ))
                .into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn decl_key_value_row_style_prevents_horizontal_overflow() {
        let mut row = decl_key_value_row(
            &crate::tokens::LIGHT,
            "管理密钥".into(),
            "sk-mgmt- 开头，仅用于查询套餐额度，不参与模型对话请求".into(),
        );
        let style = row.style();
        assert_eq!(style.size.width, Some(Length::Definite(relative(1.0))));
        assert_eq!(style.min_size.width, Some(Length::Definite(px(0.).into())));
        assert_eq!(style.align_items, Some(AlignItems::FlexStart));
        assert_eq!(DECL_TABLE_ROW_LIMIT, 40);
    }
}
