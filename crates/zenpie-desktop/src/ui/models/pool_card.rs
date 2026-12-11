//! Inline secret card, `surface_container_low` key editor row, and `>= 3` keys batch toolbar
//! for `ProviderKeysTabState` (`密钥与接入`).

use cpui::Ui;
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{PoolKeyStatus, PoolStatus, UpdatePoolKeyRequest};

use super::keys_tab::{InlineKeyForm, KeysTabSnapshot, ProviderKeysTabState};
use crate::hub::Request;
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, hairline_h, label, mask_account, mono_text, segmented_control, state_layer_hover,
    status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::key_sheet::{PendingHubCall, field_label, open_external_url};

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

impl ProviderKeysTabState {
    fn render_inline_editor_row(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &KeysTabSnapshot,
    ) {
        let is_edit = matches!(self.active_form, Some(InlineKeyForm::Edit { .. }));
        let busy = self.is_busy();
        let placeholder = self.active_secret_placeholder();
        let mut cancel_clicked = false;
        let mut submit_clicked = false;

        ui.column()
            .w_fill()
            .p(14.0)
            .gap(10.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.surface_container_low))
            .border(1.0, c(p.border_strong))
            .children(|ui| {
                field_label(
                    ui,
                    p,
                    if is_edit {
                        "替换密钥（留空保留原密钥）"
                    } else {
                        "API 密钥"
                    },
                    Some("本地加密保存，点击眼睛图标可查看明文"),
                );
                let sec_resp = ui
                    .text_input(&mut self.secret_text)
                    .password()
                    .revealable()
                    .autofocus()
                    .placeholder(&placeholder)
                    .w_fill();
                if sec_resp.submitted() && !busy {
                    submit_clicked = true;
                }

                field_label(ui, p, "备注名称", Some("用于区分多把密钥"));
                ui.text_input(&mut self.label_text)
                    .placeholder("备注名称（如 主力密钥 / 团队账号）")
                    .w_fill();

                if self.show_advanced {
                    ui.row().w_fill().gap(10.0).children(|ui| {
                        ui.column().w_fill().gap(4.0).children(|ui| {
                            field_label(ui, p, "权重", Some("默认 1"));
                            ui.text_input(&mut self.weight_text).w_fill();
                        });
                        ui.column().w_fill().gap(4.0).children(|ui| {
                            field_label(ui, p, "优先级", Some("数字越小越优先"));
                            ui.text_input(&mut self.priority_text).w_fill();
                        });
                    });
                }

                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        if ui
                            .button(if self.show_advanced {
                                "收起权重与优先级"
                            } else {
                                "权重与优先级"
                            })
                            .ghost()
                            .small()
                            .clicked()
                        {
                            self.show_advanced = !self.show_advanced;
                        }
                        ui.row().items_center().gap(8.0).children(|ui| {
                            if ui.button("取消").ghost().small().disabled(busy).clicked() {
                                cancel_clicked = true;
                            }
                            if ui
                                .button(if is_edit {
                                    "保存修改"
                                } else {
                                    "保存密钥"
                                })
                                .primary()
                                .small()
                                .loading(busy)
                                .clicked()
                            {
                                submit_clicked = true;
                            }
                        });
                    });
            });

        if cancel_clicked {
            self.active_form = None;
            self.error = None;
        } else if submit_clicked {
            self.submit_inline_form(tx, snap);
        }
    }

    pub(super) fn render_pool_card(
        &mut self,
        ui: &mut Ui<'_>,
        tx: &UnboundedSender<Command>,
        snap: &KeysTabSnapshot,
        spec: PoolCardSpec<'_>,
    ) {
        let p = spec.palette;
        let pool_name = spec.pool_name;
        let is_primary = spec.is_primary;
        let keys: &[PoolKeyStatus] = spec.pool_status.map_or(&[], |kp| kp.keys.as_slice());
        let hover_bg = state_layer_hover(p, false);
        let hide_accounts = snap.hide_accounts;
        let busy = self.is_busy();
        let is_adding_here = matches!(
            &self.active_form,
            Some(InlineKeyForm::Add { pool, .. }) if pool == pool_name
        );
        let editing_id_here = match &self.active_form {
            Some(InlineKeyForm::Edit { pool, key }) if pool == pool_name => Some(key.id),
            _ => None,
        };

        let mut toggle_add = false;
        let mut test_clicked = false;
        let mut edit_target: Option<PoolKeyStatus> = None;
        let mut close_edit = false;
        let mut remove_key_id: Option<u64> = None;

        ui.key(spec.section_idx, |ui| {
            ui.column().w_fill().gap(10.0).children(|ui| {
                // Header row
                ui.row()
                    .w_fill()
                    .items_start()
                    .justify_between()
                    .flex_wrap()
                    .gap(10.0)
                    .children(|ui| {
                        ui.column().w_fill().gap(2.0).children(|ui| {
                            ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                                label(ui, type_scale::GROUP, p.text_primary, &spec.title);
                                if let Some(tag) = &spec.subtitle_tag {
                                    subtle_pill(ui, p, tag);
                                }
                            });
                            if let Some(desc) = spec.description {
                                label(ui, type_scale::SUB, p.text_secondary, desc);
                            }
                        });

                        ui.row().items_center().flex_wrap().gap(6.0).children(|ui| {
                            if keys.len() >= 2 {
                                let cur_strat = spec
                                    .pool_status
                                    .map(|kp| kp.strategy.as_str())
                                    .unwrap_or("round_robin");
                                let selected = usize::from(cur_strat == "failover");
                                if let Some(idx) =
                                    segmented_control(ui, p, &["轮询", "顺次优先"], selected)
                                {
                                    let chosen = if idx == 1 { "failover" } else { "round_robin" };
                                    let _ = tx.send(Command::SetPoolStrategy {
                                        plugin: snap.plugin_id.clone(),
                                        pool: pool_name.to_string(),
                                        strategy: chosen.to_string(),
                                    });
                                }
                            }
                            if is_primary
                                && !keys.is_empty()
                                && ui
                                    .button(if snap.refreshing && self.probe_requested {
                                        "测试中…"
                                    } else {
                                        "测试连接"
                                    })
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .small()
                                    .disabled(snap.refreshing)
                                    .clicked()
                            {
                                test_clicked = true;
                            }
                            if is_primary && keys.len() >= 3 {
                                let btn = ui
                                    .button(if self.batch_mode {
                                        "退出批量"
                                    } else {
                                        "批量选择"
                                    })
                                    .small();
                                let resp = if self.batch_mode {
                                    btn.primary()
                                } else {
                                    btn.outline()
                                };
                                if resp.clicked() {
                                    self.batch_mode = !self.batch_mode;
                                    self.batch_selected.clear();
                                    self.batch_confirm_delete = false;
                                }
                            }
                            if let Some(url) = spec.console_url.filter(|u| !u.trim().is_empty())
                                && ui.button("获取密钥 ↗").ghost().small().clicked()
                            {
                                open_external_url(url);
                            }
                            if spec.can_add_key {
                                let btn = ui
                                    .button(if is_adding_here { "收起" } else { "+ 添加密钥" })
                                    .small()
                                    .disabled(busy);
                                let resp = if !is_adding_here && keys.is_empty() && is_primary {
                                    btn.primary()
                                } else {
                                    btn.outline()
                                };
                                if resp.clicked() {
                                    toggle_add = true;
                                }
                            }
                        });
                    });

                // Batch toolbar (>= 3 keys)
                if is_primary && keys.len() >= 3 && self.batch_mode {
                    self.render_batch_toolbar(ui, p, tx, snap, pool_name, keys);
                }

                // Inline add form
                if is_adding_here {
                    self.render_inline_editor_row(ui, p, tx, snap);
                }

                // Keys list
                if keys.is_empty() {
                    if !is_adding_here {
                        tonal_section(ui, p).p(14.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "尚未添加密钥。添加多把密钥时可自动轮换分摊限流，所有密钥均在本地加密保存。",
                            );
                        });
                    }
                } else {
                    tonal_section(ui, p).overflow_hidden().children(|ui| {
                        for (row_idx, k) in keys.iter().enumerate() {
                            if row_idx > 0 {
                                hairline_h(ui, p);
                            }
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
                            let extra_meta = (k.weight != 1 || k.priority != 0)
                                .then(|| format!("权重 {} · 优先级 {}", k.weight, k.priority));

                            ui.key(k.id, |ui| {
                                ui.column()
                                    .w_fill()
                                    .px(14.0)
                                    .py(10.0)
                                    .gap(8.0)
                                    .hover(|h| h.bg(hover_bg))
                                    .children(|ui| {
                                        ui.row()
                                            .w_fill()
                                            .items_center()
                                            .justify_between()
                                            .gap(12.0)
                                            .children(|ui| {
                                                ui.row()
                                                    .w_fill()
                                                    .items_center()
                                                    .gap(10.0)
                                                    .children(|ui| {
                                                        if is_primary && self.batch_mode {
                                                            let mut checked =
                                                                self.batch_selected.contains(&k.id);
                                                            if ui
                                                                .checkbox(&mut checked, "")
                                                                .changed()
                                                            {
                                                                if checked {
                                                                    self.batch_selected
                                                                        .insert(k.id);
                                                                } else {
                                                                    self.batch_selected
                                                                        .remove(&k.id);
                                                                }
                                                            }
                                                        }
                                                        ui.column().w_fill().gap(2.0).children(
                                                            |ui| {
                                                                ui.row()
                                                                    .items_center()
                                                                    .flex_wrap()
                                                                    .gap(8.0)
                                                                    .children(|ui| {
                                                                        label(
                                                                            ui,
                                                                            type_scale::BODY,
                                                                            p.text_primary,
                                                                            &display_label,
                                                                        )
                                                                        .font_weight(weight(500));
                                                                        status_pill(
                                                                            ui,
                                                                            p,
                                                                            st,
                                                                            &health_text,
                                                                        );
                                                                    });
                                                                ui.row()
                                                                    .items_center()
                                                                    .gap(8.0)
                                                                    .children(|ui| {
                                                                        mono_text(
                                                                            ui,
                                                                            p.text_secondary,
                                                                            &display_masked,
                                                                        );
                                                                        if let Some(m) = &extra_meta
                                                                        {
                                                                            label(
                                                                                ui,
                                                                                type_scale::CAPTION,
                                                                                p.text_tertiary,
                                                                                m,
                                                                            );
                                                                        }
                                                                    });
                                                            },
                                                        );
                                                    });

                                                ui.row().items_center().gap(4.0).children(|ui| {
                                                    if ui
                                                        .button(if is_editing_row {
                                                            "收起"
                                                        } else {
                                                            "修改"
                                                        })
                                                        .ghost()
                                                        .small()
                                                        .disabled(busy)
                                                        .clicked()
                                                    {
                                                        if is_editing_row {
                                                            close_edit = true;
                                                        } else {
                                                            edit_target = Some(k.clone());
                                                        }
                                                    }
                                                    if ui
                                                        .button("删除")
                                                        .danger()
                                                        .ghost()
                                                        .small()
                                                        .disabled(busy)
                                                        .clicked()
                                                    {
                                                        remove_key_id = Some(k.id);
                                                    }
                                                });
                                            });

                                        if is_editing_row {
                                            self.render_inline_editor_row(ui, p, tx, snap);
                                        }
                                    });
                            });
                        }
                    });
                }
            });
        });

        if test_clicked {
            self.trigger_connectivity_test(tx, snap);
        }
        if toggle_add {
            if is_adding_here {
                self.active_form = None;
            } else {
                self.open_add_form(pool_name.to_string(), spec.prefixes.to_vec());
            }
        }
        if close_edit {
            self.active_form = None;
        } else if let Some(key) = edit_target {
            self.open_edit_form(pool_name.to_string(), key);
        }
        if let Some(kid) = remove_key_id {
            let _ = tx.send(Command::RemovePoolKey {
                plugin: snap.plugin_id.clone(),
                pool: pool_name.to_string(),
                key_id: kid,
            });
            if editing_id_here == Some(kid) {
                self.active_form = None;
            }
            self.batch_selected.remove(&kid);
        }
    }

    fn render_batch_toolbar(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &KeysTabSnapshot,
        pool_name: &str,
        keys: &[PoolKeyStatus],
    ) {
        let sel_count = self.batch_selected.len();
        let mut test_clicked = false;
        let mut reset_weights = false;
        let mut confirm_del = false;

        ui.row()
            .w_fill()
            .px(12.0)
            .py(8.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .bg(c(p.surface_container_low))
            .border(1.0, c(p.hairline))
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(8.0)
            .children(|ui| {
                ui.row().items_center().gap(8.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        format!("已选 {sel_count} / {} 把密钥", keys.len()),
                    )
                    .font_weight(weight(600));
                    if ui.button("全选").ghost().small().clicked() {
                        self.batch_selected = keys.iter().map(|k| k.id).collect();
                        self.batch_confirm_delete = false;
                    }
                    if ui.button("清空选择").ghost().small().clicked() {
                        self.batch_selected.clear();
                        self.batch_confirm_delete = false;
                    }
                });

                ui.row().items_center().gap(6.0).children(|ui| {
                    if ui
                        .button("批量测试")
                        .outline()
                        .small()
                        .disabled(sel_count == 0)
                        .clicked()
                    {
                        test_clicked = true;
                    }
                    if ui
                        .button("重置权重")
                        .outline()
                        .small()
                        .disabled(sel_count == 0)
                        .clicked()
                    {
                        reset_weights = true;
                    }
                    if self.batch_confirm_delete {
                        if ui
                            .button(format!("确认删除 ({sel_count})"))
                            .danger()
                            .small()
                            .clicked()
                        {
                            confirm_del = true;
                        }
                        if ui.button("取消").ghost().small().clicked() {
                            self.batch_confirm_delete = false;
                        }
                    } else if ui
                        .button("批量删除")
                        .danger()
                        .ghost()
                        .small()
                        .disabled(sel_count == 0)
                        .clicked()
                    {
                        self.batch_confirm_delete = true;
                    }
                });
            });

        if test_clicked {
            self.trigger_connectivity_test(tx, snap);
        }
        if reset_weights {
            let selected_keys: Vec<&PoolKeyStatus> = keys
                .iter()
                .filter(|k| self.batch_selected.contains(&k.id))
                .collect();
            for k in &selected_keys {
                let req = Request::UpdatePoolKey {
                    plugin: snap.plugin_id.clone(),
                    pool: pool_name.to_string(),
                    key_id: k.id,
                    req: UpdatePoolKeyRequest {
                        label: Some(k.label.clone()),
                        secret: None,
                        weight: Some(1),
                        priority: Some(0),
                    },
                };
                self.pending_batch.push(PendingHubCall::start(tx, req));
            }
            self.notice = Some(format!(
                "已批量重置 {} 把密钥的权重与优先级",
                selected_keys.len()
            ));
        }
        if confirm_del {
            let ids: Vec<u64> = self.batch_selected.iter().copied().collect();
            for kid in ids {
                let _ = tx.send(Command::RemovePoolKey {
                    plugin: snap.plugin_id.clone(),
                    pool: pool_name.to_string(),
                    key_id: kid,
                });
            }
            self.batch_selected.clear();
            self.batch_confirm_delete = false;
            self.batch_mode = false;
        }
    }
}
