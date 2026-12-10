//! Inline secret-pool card, `surface_container_low` key editor row, and `>= 3` keys batch toolbar
//! for `ProviderKeysTabView` (`密钥与接入`).

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::{PoolKeyStatus, PoolStatus, UpdatePoolKeyRequest};

use super::keys_tab::{InlineKeyForm, ProviderKeysTabView};
use crate::hub::Request;
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, mask_account, mono, status_pill, subtle_pill, text, tonal_section, weight,
};
use crate::ui::key_sheet::{field_label, send_hub_request};
use crate::ui::motion::{state_layer_hover, themed_segmented_tab_bar};

pub(super) struct PoolCardSpec<'a> {
    pub(super) palette: &'a Palette,
    pub(super) section_idx: usize,
    pub(super) pool_name: &'a str,
    pub(super) title: String,
    pub(super) subtitle_tag: Option<String>,
    pub(super) description: Option<&'a str>,
    pub(super) prefixes: &'a [String],
    pub(super) console_url: Option<&'a str>,
    pub(super) pool_status: Option<&'a PoolStatus>,
    pub(super) can_add_key: bool,
    pub(super) is_primary: bool,
}

impl ProviderKeysTabView {
    pub(super) fn render_inline_editor_row(
        &self,
        p: &Palette,
        section_key: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_edit = matches!(self.active_form, Some(InlineKeyForm::Edit { .. }));
        let mut editor = div()
            .debug_selector(|| "inline-key-editor-row".to_string())
            .p(px(14.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.surface_container_low))
            .border_1()
            .border_color(c(p.border_strong))
            .flex()
            .flex_col()
            .gap(px(10.));

        if let Some(sec) = &self.secret_input {
            editor = editor
                .child(field_label(
                    if is_edit {
                        "替换密钥（留空保留原密钥）"
                    } else {
                        "API 密钥"
                    },
                    Some("本地加密保存，点击眼睛图标可查看明文"),
                    cx,
                ))
                .child(Input::new(sec).mask_toggle());
        }
        if let Some(lbl) = &self.label_input {
            editor = editor
                .child(field_label("备注名称", Some("用于区分多把密钥"), cx))
                .child(Input::new(lbl));
        }

        if self.show_advanced
            && let (Some(w_in), Some(p_in)) = (&self.weight_input, &self.priority_input)
        {
            editor = editor.child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(field_label("权重", Some("默认 1"), cx))
                            .child(Input::new(w_in)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(field_label("优先级", Some("数字越小越优先"), cx))
                            .child(Input::new(p_in)),
                    ),
            );
        }

        editor.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    Button::new(SharedString::from(format!("ik-adv-{section_key}")))
                        .label(if self.show_advanced {
                            "收起权重与优先级"
                        } else {
                            "权重与优先级"
                        })
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_advanced = !this.show_advanced;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            Button::new(SharedString::from(format!("ik-cancel-{section_key}")))
                                .label("取消")
                                .ghost()
                                .compact()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.active_form = None;
                                    this.error = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("ik-save-{section_key}")))
                                .label(if is_edit {
                                    "保存修改"
                                } else {
                                    "保存密钥"
                                })
                                .primary()
                                .compact()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_inline_form(window, cx);
                                })),
                        ),
                ),
        )
    }

    pub(super) fn render_pool_card(&self, spec: PoolCardSpec<'_>, cx: &mut Context<Self>) -> Div {
        let p = spec.palette;
        let section_idx = spec.section_idx;
        let pool_name = spec.pool_name;
        let is_primary = spec.is_primary;
        let keys: &[PoolKeyStatus] = spec.pool_status.map_or(&[], |kp| kp.keys.as_slice());
        let hover_bg = state_layer_hover(p, false);
        let hide_accounts = self.snap.hide_accounts;
        let is_adding_here = matches!(
            &self.active_form,
            Some(InlineKeyForm::Add { pool, .. }) if pool == pool_name
        );
        let editing_id_here = match &self.active_form {
            Some(InlineKeyForm::Edit { pool, key }) if pool == pool_name => Some(key.id),
            _ => None,
        };

        // Strategy toggle: 0 = 轮询 (`round_robin`), 1 = 顺次优先 (`failover`)
        let strategy_ctrl = (keys.len() >= 2).then(|| {
            let cur_strat = spec
                .pool_status
                .map(|kp| kp.strategy.as_str())
                .unwrap_or("round_robin");
            let selected = usize::from(cur_strat == "failover");
            let plugin_strat = self.snap.plugin_id.clone();
            let pool_strat = pool_name.to_string();
            let entity_weak = cx.entity().downgrade();
            themed_segmented_tab_bar(
                SharedString::from(format!("pool-strat-seg-{section_idx}")),
                ["轮询", "顺次优先"],
                selected,
                true,
                p,
                move |&idx, _window, cx| {
                    let chosen = if idx == 1 { "failover" } else { "round_robin" };
                    if let Some(view) = entity_weak.upgrade() {
                        view.update(cx, |this, cx| {
                            let _ = this.tx.send(Command::SetPoolStrategy {
                                plugin: plugin_strat.clone(),
                                pool: pool_strat.clone(),
                                strategy: chosen.to_string(),
                            });
                            cx.notify();
                        });
                    }
                },
            )
        });

        let mut header_right = div()
            .flex_none()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(6.));
        if let Some(ctrl) = strategy_ctrl {
            header_right = header_right.child(ctrl);
        }
        if is_primary && !keys.is_empty() {
            header_right = header_right.child(
                Button::new("keys-tab-test-conn")
                    .label(if self.snap.refreshing && self.probe_requested {
                        "测试中…"
                    } else {
                        "测试连接"
                    })
                    .icon(IconName::RefreshCw)
                    .outline()
                    .compact()
                    .disabled(self.snap.refreshing)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.trigger_connectivity_test(cx);
                    })),
            );
        }
        if is_primary && keys.len() >= 3 {
            header_right = header_right.child(
                Button::new("keys-tab-batch-toggle")
                    .label(if self.batch_mode {
                        "退出批量"
                    } else {
                        "批量选择"
                    })
                    .when(self.batch_mode, |b| b.primary())
                    .when(!self.batch_mode, |b| b.outline())
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.batch_mode = !this.batch_mode;
                        this.batch_selected.clear();
                        this.batch_confirm_delete = false;
                        cx.notify();
                    })),
            );
        }
        if let Some(url) = spec.console_url.filter(|u| !u.trim().is_empty()) {
            let open_url = url.to_string();
            header_right = header_right.child(
                Button::new(SharedString::from(format!("ik-console-{section_idx}")))
                    .label("获取密钥 ↗")
                    .ghost()
                    .compact()
                    .on_click(move |_, _, cx| cx.open_url(&open_url)),
            );
        }
        if spec.can_add_key {
            let pool_add = pool_name.to_string();
            let pref_add = spec.prefixes.to_vec();
            header_right = header_right.child(
                Button::new(SharedString::from(format!("ik-add-btn-{section_idx}")))
                    .label(if is_adding_here {
                        "收起"
                    } else {
                        "+ 添加密钥"
                    })
                    .when(!is_adding_here && keys.is_empty() && is_primary, |b| {
                        b.primary()
                    })
                    .when(is_adding_here || !keys.is_empty() || !is_primary, |b| {
                        b.outline()
                    })
                    .compact()
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if matches!(
                            &this.active_form,
                            Some(InlineKeyForm::Add { pool, .. }) if pool == &pool_add
                        ) {
                            this.active_form = None;
                            cx.notify();
                        } else {
                            this.open_add_form(pool_add.clone(), pref_add.clone(), window, cx);
                        }
                    })),
            );
        }

        let mut header_left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(text(type_scale::GROUP, p.text_primary, spec.title))
                    .when_some(spec.subtitle_tag, |d, tag| d.child(subtle_pill(p, tag))),
            );
        if let Some(desc) = spec.description {
            header_left =
                header_left.child(text(type_scale::SUB, p.text_secondary, desc.to_string()));
        }

        let mut section = div().flex().flex_col().gap(px(10.)).child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .flex_wrap()
                .gap(px(10.))
                .child(header_left)
                .child(header_right),
        );

        if is_primary && keys.len() >= 3 && self.batch_mode {
            section = section.child(self.render_batch_toolbar(p, pool_name, keys, cx));
        }

        if is_adding_here {
            section =
                section.child(self.render_inline_editor_row(p, &format!("add-{section_idx}"), cx));
        }

        if keys.is_empty() {
            if !is_adding_here {
                section = section.child(tonal_section(p).p(px(14.)).child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "尚未添加密钥。添加多把密钥时可自动轮换分摊限流，所有密钥均在本地加密保存。",
                )));
            }
        } else {
            let mut list_box = tonal_section(p).overflow_hidden();
            for (row_idx, k) in keys.iter().enumerate() {
                let st = match k.health.as_str() {
                    "healthy" => Status::Ok,
                    "cooldown" | "half_open" => Status::Warn,
                    _ => Status::Error,
                };
                let health_text = match (k.health.as_str(), k.cooldown_secs) {
                    ("healthy", _) => "正常".to_string(),
                    ("cooldown", Some(sec)) => format!("限流恢复中 ({sec}s)"),
                    ("cooldown", None) => "限流恢复中".to_string(),
                    ("half_open", _) => "恢复检测中".to_string(),
                    _ => "密钥异常".to_string(),
                };
                let display_label = mask_account(&k.label, hide_accounts);
                let display_masked = mask_account(&k.masked, hide_accounts);
                let is_editing_row = editing_id_here == Some(k.id);
                let pool_edit = pool_name.to_string();
                let key_edit = k.clone();
                let plugin_rm = self.snap.plugin_id.clone();
                let pool_rm = pool_name.to_string();
                let key_id = k.id;
                let checked = self.batch_selected.contains(&key_id);
                let extra_meta = (k.weight != 1 || k.priority != 0)
                    .then(|| format!("权重 {} · 优先级 {}", k.weight, k.priority));

                list_box = list_box.child(
                    div()
                        .px(px(14.))
                        .py(px(10.))
                        .when(row_idx > 0, |d| d.border_t_1().border_color(c(p.hairline)))
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(10.))
                                        .when(is_primary && self.batch_mode, |d| {
                                            d.child(
                                                Checkbox::new(SharedString::from(format!(
                                                    "key-batch-chk-{key_id}"
                                                )))
                                                .checked(checked)
                                                .on_click(cx.listener(
                                                    move |this, v: &bool, _, cx| {
                                                        if *v {
                                                            this.batch_selected.insert(key_id);
                                                        } else {
                                                            this.batch_selected.remove(&key_id);
                                                        }
                                                        cx.notify();
                                                    },
                                                )),
                                            )
                                        })
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .flex_wrap()
                                                        .gap(px(8.))
                                                        .child(
                                                            text(
                                                                type_scale::BODY,
                                                                p.text_primary,
                                                                display_label,
                                                            )
                                                            .font_weight(weight(500)),
                                                        )
                                                        .child(status_pill(p, st, health_text)),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(8.))
                                                        .child(mono(
                                                            p.text_secondary,
                                                            display_masked,
                                                            cx,
                                                        ))
                                                        .when_some(extra_meta, |d, m| {
                                                            d.child(text(
                                                                type_scale::CAPTION,
                                                                p.text_tertiary,
                                                                m,
                                                            ))
                                                        }),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "ik-edit-{section_idx}-{key_id}"
                                            )))
                                            .label(if is_editing_row { "收起" } else { "修改" })
                                            .ghost()
                                            .compact()
                                            .disabled(self.busy)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if is_editing_row {
                                                    this.active_form = None;
                                                    cx.notify();
                                                } else {
                                                    this.open_edit_form(
                                                        pool_edit.clone(),
                                                        key_edit.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "ik-rm-{section_idx}-{key_id}"
                                            )))
                                            .label("删除")
                                            .danger()
                                            .ghost()
                                            .compact()
                                            .disabled(self.busy)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let _ = this.tx.send(Command::RemovePoolKey {
                                                    plugin: plugin_rm.clone(),
                                                    pool: pool_rm.clone(),
                                                    key_id,
                                                });
                                                if editing_id_here == Some(key_id) {
                                                    this.active_form = None;
                                                }
                                                this.batch_selected.remove(&key_id);
                                                cx.notify();
                                            })),
                                        ),
                                ),
                        )
                        .when(is_editing_row, |d| {
                            d.child(self.render_inline_editor_row(
                                p,
                                &format!("edit-{section_idx}-{key_id}"),
                                cx,
                            ))
                        }),
                );
            }
            section = section.child(list_box);
        }

        section
    }

    fn render_batch_toolbar(
        &self,
        p: &Palette,
        pool_name: &str,
        keys: &[PoolKeyStatus],
        cx: &mut Context<Self>,
    ) -> Div {
        let all_ids: Vec<u64> = keys.iter().map(|k| k.id).collect();
        let sel_count = self.batch_selected.len();
        let plugin_batch = self.snap.plugin_id.clone();
        let pool_batch = pool_name.to_string();
        let selected_ids: Vec<u64> = self.batch_selected.iter().copied().collect();
        let selected_keys: Vec<PoolKeyStatus> = keys
            .iter()
            .filter(|k| self.batch_selected.contains(&k.id))
            .cloned()
            .collect();

        let batch_bar = div()
            .debug_selector(|| "keys-batch-toolbar".to_string())
            .px(px(12.))
            .py(px(8.))
            .rounded(px(size::COMPACT_TRACK_RADIUS))
            .bg(c(p.surface_container_low))
            .border_1()
            .border_color(c(p.hairline))
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text(
                            type_scale::SUB,
                            p.text_primary,
                            format!("已选 {sel_count} / {} 把密钥", keys.len()),
                        )
                        .font_weight(weight(600)),
                    )
                    .child(
                        Button::new("keys-batch-select-all")
                            .label("全选")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.batch_selected = all_ids.iter().copied().collect();
                                this.batch_confirm_delete = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("keys-batch-clear")
                            .label("清空选择")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.batch_selected.clear();
                                this.batch_confirm_delete = false;
                                cx.notify();
                            })),
                    ),
            );

        let plugin_recover = plugin_batch.clone();
        let pool_recover = pool_batch.clone();
        let mut right_actions = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                Button::new("keys-batch-test")
                    .label("批量测试")
                    .outline()
                    .compact()
                    .disabled(sel_count == 0)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.trigger_connectivity_test(cx);
                    })),
            )
            .child(
                Button::new("keys-batch-recover")
                    .label("重置权重")
                    .outline()
                    .compact()
                    .disabled(sel_count == 0)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        for k in &selected_keys {
                            let req = Request::UpdatePoolKey {
                                plugin: plugin_recover.clone(),
                                pool: pool_recover.clone(),
                                key_id: k.id,
                                req: UpdatePoolKeyRequest {
                                    label: Some(k.label.clone()),
                                    secret: None,
                                    weight: Some(1),
                                    priority: Some(0),
                                },
                            };
                            send_hub_request(this.tx.clone(), req, window, cx, |_, _, _, _| {})
                                .detach();
                        }
                        this.notice = Some(format!(
                            "已批量重置 {} 把密钥的权重与优先级",
                            selected_keys.len()
                        ));
                        cx.notify();
                    })),
            );

        if self.batch_confirm_delete {
            right_actions = right_actions
                .child(
                    Button::new("keys-batch-del-confirm")
                        .label(format!("确认删除 ({sel_count})"))
                        .danger()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            for kid in &selected_ids {
                                let _ = this.tx.send(Command::RemovePoolKey {
                                    plugin: plugin_batch.clone(),
                                    pool: pool_batch.clone(),
                                    key_id: *kid,
                                });
                            }
                            this.batch_selected.clear();
                            this.batch_confirm_delete = false;
                            this.batch_mode = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("keys-batch-del-cancel")
                        .label("取消")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.batch_confirm_delete = false;
                            cx.notify();
                        })),
                );
        } else {
            right_actions = right_actions.child(
                Button::new("keys-batch-del")
                    .label("批量删除")
                    .danger()
                    .ghost()
                    .compact()
                    .disabled(sel_count == 0)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.batch_confirm_delete = true;
                        cx.notify();
                    })),
            );
        }
        batch_bar.child(right_actions)
    }
}
