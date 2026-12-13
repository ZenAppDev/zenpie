//! API key card, centered add/edit modal (`provider-key-editor-modal`), and `>= 3` keys batch
//! toolbar for `ProviderKeysTabState` (`密钥与接入`).

use cpui::{Align, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{PoolKeyStatus, PoolStatus, UpdatePoolKeyRequest};

use super::keys_tab::{InlineKeyForm, KeysTabSnapshot, ProviderKeysTabState};
use crate::hub::Request;
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, dot, hairline_h, label, mask_account, mono_text, pointer_on_hover, state_layer_hover,
    status_color, status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::key_sheet::{PendingHubCall, open_external_url, sheet_error_box};

const KEY_EDITOR_DIALOG_KEY: &str = "provider-key-editor-modal";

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

fn key_health_display(key: &PoolKeyStatus) -> (Status, String) {
    match (key.health.as_str(), key.cooldown_secs) {
        ("healthy", _) => (Status::Ok, "运行正常".into()),
        ("cooldown", Some(sec)) => (Status::Warn, format!("限流恢复中 ({sec}s)")),
        ("cooldown", None) => (Status::Warn, "限流恢复中".into()),
        ("half_open", _) => (Status::Warn, "恢复检测中".into()),
        _ => (Status::Error, "密钥异常".into()),
    }
}

fn editor_context_label(snap: &KeysTabSnapshot, pool: &str) -> String {
    if pool == snap.active_provider_id {
        if snap.variants.len() > 1
            && let Some((_, plan_title, _, _, _)) = snap
                .variants
                .iter()
                .find(|v| v.0 == snap.active_provider_id)
            && !plan_title.trim().is_empty()
            && !snap.active_name.contains(plan_title.trim())
        {
            return format!("{} · {}", snap.active_name, plan_title.trim());
        }
        snap.active_name.clone()
    } else if let Some(spec) = snap.extra_specs.iter().find(|s| s.pool == pool) {
        format!("{} · {}", snap.active_name, spec.label)
    } else {
        format!("{} · {pool}", snap.active_name)
    }
}

impl ProviderKeysTabState {
    fn close_key_dialog(&mut self, ui: &mut Ui<'_>) {
        if self.dialog_opened_in_ui {
            ui.close_dialog(KEY_EDITOR_DIALOG_KEY);
            self.dialog_opened_in_ui = false;
        }
        self.active_form = None;
        self.form_error = None;
        self.confirm_delete_in_modal = false;
    }

    pub(super) fn render_key_editor_dialog(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &KeysTabSnapshot,
    ) {
        let Some(active_form) = self.active_form.clone() else {
            if self.dialog_opened_in_ui {
                ui.close_dialog(KEY_EDITOR_DIALOG_KEY);
                self.dialog_opened_in_ui = false;
            }
            return;
        };

        if !self.dialog_opened_in_ui {
            ui.open_dialog(KEY_EDITOR_DIALOG_KEY);
            self.dialog_opened_in_ui = true;
        }

        let is_edit = matches!(active_form, InlineKeyForm::Edit { .. });
        let busy = self.is_busy();
        let placeholder = self.active_secret_placeholder();
        let dialog_title = if is_edit {
            "编辑 API 密钥"
        } else {
            "添加 API 密钥"
        };
        let pool_name = match &active_form {
            InlineKeyForm::Add { pool, .. } | InlineKeyForm::Edit { pool, .. } => pool.clone(),
        };
        let context_label = editor_context_label(snap, &pool_name);
        let edit_summary = match &active_form {
            InlineKeyForm::Edit { key, .. } => {
                let (st, health_text) = key_health_display(key);
                let masked = mask_account(&key.masked, snap.hide_accounts);
                Some((key.id, st, health_text, masked))
            }
            InlineKeyForm::Add { .. } => None,
        };
        let is_extra_pool_add = !is_edit && pool_name != snap.active_provider_id;

        let mut close_clicked = false;
        let mut submit_clicked = false;
        let mut confirm_delete_id: Option<u64> = None;

        ui.dialog(KEY_EDITOR_DIALOG_KEY)
            .title(dialog_title)
            .children(|ui| {
                ui.column().w_fill().gap(16.0).children(|ui| {
                    hairline_h(ui, p);

                    if let Some(err) = &self.form_error {
                        sheet_error_box(ui, p, err);
                    }

                    if let Some((_, st, health_text, masked)) = &edit_summary {
                        ui.row()
                            .w_fill()
                            .px(12.0)
                            .py(10.0)
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .bg(c(p.surface_container_low))
                            .border(1.0, c(p.hairline))
                            .items_center()
                            .justify_between()
                            .gap(10.0)
                            .children(|ui| {
                                ui.row().items_center().gap(8.0).children(|ui| {
                                    dot(ui, p, *st);
                                    label(ui, type_scale::SUB, status_color(p, *st), health_text)
                                        .font_weight(weight(600));
                                    ui.column().w(1.0).h(14.0).bg(c(p.hairline));
                                    mono_text(ui, p.text_primary, masked);
                                });
                                label(ui, type_scale::CAPTION, p.text_secondary, &context_label)
                                    .truncate();
                            });
                    } else if is_extra_pool_add {
                        ui.row()
                            .w_fill()
                            .px(12.0)
                            .py(8.0)
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .bg(c(p.surface_container_low))
                            .border(1.0, c(p.hairline))
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .children(|ui| {
                                label(ui, type_scale::CAPTION, p.text_secondary, "归属位置");
                                label(ui, type_scale::CAPTION, p.text_primary, &context_label)
                                    .font_weight(weight(500))
                                    .truncate();
                            });
                    }

                    ui.column().w_fill().gap(14.0).children(|ui| {
                        ui.column().w_fill().gap(6.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, "备注名称")
                                .font_weight(weight(500));
                            let mut label_input = ui
                                .text_input(&mut self.label_text)
                                .placeholder(if is_edit {
                                    "例如 主密钥 / 生产环境"
                                } else {
                                    "例如 主密钥 / 生产环境（留空默认 default）"
                                })
                                .w_fill();
                            if is_edit {
                                label_input = label_input.autofocus();
                            }
                            if label_input.submitted() && !busy {
                                submit_clicked = true;
                            }
                        });

                        ui.column().w_fill().gap(6.0).children(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .children(|ui| {
                                    ui.row().items_center().gap(4.0).children(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_primary,
                                            if is_edit {
                                                "替换 API 密钥"
                                            } else {
                                                "API 密钥"
                                            },
                                        )
                                        .font_weight(weight(500));
                                        if is_edit {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_tertiary,
                                                "（选填）",
                                            );
                                        }
                                    });
                                    ui.row().items_center().gap(4.0).children(|ui| {
                                        ui.icon(IconName::Info)
                                            .size(13.0)
                                            .text_color(c(p.text_secondary));
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            "本地加密保存",
                                        );
                                    });
                                });

                            let mut sec_input = ui
                                .text_input(&mut self.secret_text)
                                .password()
                                .revealable()
                                .placeholder(&placeholder)
                                .w_fill();
                            if !is_edit {
                                sec_input = sec_input.autofocus();
                            }
                            if sec_input.submitted() && !busy {
                                submit_clicked = true;
                            }
                        });
                    });

                    ui.column().w_fill().gap(10.0).children(|ui| {
                        hairline_h(ui, p);

                        let (_, toggle_resp) = ui
                            .row()
                            .w_fill()
                            .py(2.0)
                            .items_center()
                            .gap(6.0)
                            .children_with_response(|ui| {
                                ui.icon(if self.show_advanced {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(14.0)
                                .text_color(c(p.text_secondary));
                                label(ui, type_scale::SUB, p.text_primary, "调度设置")
                                    .font_weight(weight(600));
                                subtle_pill(ui, p, "多密钥时生效");
                            });
                        pointer_on_hover(ui, &toggle_resp);
                        if toggle_resp.clicked() {
                            self.show_advanced = !self.show_advanced;
                        }

                        if self.show_advanced {
                            ui.row().w_fill().gap(12.0).children(|ui| {
                                ui.column().w_fill().gap(5.0).children(|ui| {
                                    label(ui, type_scale::SUB, p.text_primary, "轮询权重")
                                        .font_weight(weight(500));
                                    let w_resp = ui
                                        .text_input(&mut self.weight_text)
                                        .placeholder("1")
                                        .w_fill();
                                    if w_resp.submitted() && !busy {
                                        submit_clicked = true;
                                    }
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        "轮询模式下的流量比例（默认 1）",
                                    );
                                });
                                ui.column().w_fill().gap(5.0).children(|ui| {
                                    label(ui, type_scale::SUB, p.text_primary, "优先顺位")
                                        .font_weight(weight(500));
                                    let p_resp = ui
                                        .text_input(&mut self.priority_text)
                                        .placeholder("0")
                                        .w_fill();
                                    if p_resp.submitted() && !busy {
                                        submit_clicked = true;
                                    }
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        "顺次优先模式排序，越小越优先",
                                    );
                                });
                            });
                        }
                    });

                    ui.column().w_fill().gap(14.0).children(|ui| {
                        hairline_h(ui, p);
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(10.0)
                            .children(|ui| {
                                ui.row().items_center().gap(6.0).children(|ui| {
                                    if let Some((key_id, _, _, _)) = &edit_summary {
                                        if self.confirm_delete_in_modal {
                                            if ui
                                                .button("确认删除")
                                                .danger()
                                                .disabled(busy)
                                                .clicked()
                                            {
                                                confirm_delete_id = Some(*key_id);
                                            }
                                            if ui.button("取消").ghost().disabled(busy).clicked()
                                            {
                                                self.confirm_delete_in_modal = false;
                                            }
                                        } else if ui
                                            .button("删除此密钥")
                                            .icon(IconName::Trash)
                                            .danger()
                                            .ghost()
                                            .disabled(busy)
                                            .clicked()
                                        {
                                            self.confirm_delete_in_modal = true;
                                        }
                                    }
                                });

                                ui.row().items_center().gap(10.0).children(|ui| {
                                    if ui.button("取消").outline().disabled(busy).clicked() {
                                        close_clicked = true;
                                    }
                                    if ui
                                        .button(if is_edit {
                                            "保存修改"
                                        } else {
                                            "添加密钥"
                                        })
                                        .primary()
                                        .loading(busy)
                                        .clicked()
                                    {
                                        submit_clicked = true;
                                    }
                                });
                            });
                    });
                });
            });

        if let Some(key_id) = confirm_delete_id {
            let _ = tx.send(Command::RemovePoolKey {
                plugin: snap.plugin_id.clone(),
                pool: pool_name,
                key_id,
            });
            self.batch_selected.remove(&key_id);
            self.notice = Some("已删除密钥".into());
            self.close_key_dialog(ui);
        } else if submit_clicked {
            self.submit_inline_form(tx, snap);
        } else if close_clicked || ui.dialog_dismissed(KEY_EDITOR_DIALOG_KEY) {
            self.close_key_dialog(ui);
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
        let editing_id_here = match &self.active_form {
            Some(InlineKeyForm::Edit { pool, key }) if pool == pool_name => Some(key.id),
            _ => None,
        };

        let mut open_add = false;
        let mut edit_target: Option<PoolKeyStatus> = None;
        let mut remove_key_id: Option<u64> = None;
        let has_more_menu = (is_primary && keys.len() >= 3)
            || spec.console_url.is_some_and(|u| !u.trim().is_empty());

        ui.key(spec.section_idx, |ui| {
            tonal_section(ui, p).children(|ui| {
                // Card header row
                ui.row()
                    .w_fill()
                    .px(16.0)
                    .py(14.0)
                    .items_center()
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
                                label(ui, type_scale::CAPTION, p.text_secondary, desc);
                            }
                        });

                        ui.row().items_center().gap(8.0).children(|ui| {
                            if keys.len() >= 2 {
                                let cur_strat = spec
                                    .pool_status
                                    .map(|kp| kp.strategy.as_str())
                                    .unwrap_or("round_robin");
                                let strat_label = if cur_strat == "failover" {
                                    "顺次优先 ▾"
                                } else {
                                    "轮询 ▾"
                                };
                                let trigger = ui.button(strat_label).outline().response();
                                ui.dropdown_menu(&trigger).align(Align::End).children(|ui| {
                                    if ui
                                        .menu_item("轮询")
                                        .checked(cur_strat != "failover")
                                        .clicked()
                                    {
                                        let _ = tx.send(Command::SetPoolStrategy {
                                            plugin: snap.plugin_id.clone(),
                                            pool: pool_name.to_string(),
                                            strategy: "round_robin".to_string(),
                                        });
                                    }
                                    if ui
                                        .menu_item("顺次优先")
                                        .checked(cur_strat == "failover")
                                        .clicked()
                                    {
                                        let _ = tx.send(Command::SetPoolStrategy {
                                            plugin: snap.plugin_id.clone(),
                                            pool: pool_name.to_string(),
                                            strategy: "failover".to_string(),
                                        });
                                    }
                                });
                            }

                            if spec.can_add_key {
                                let btn = ui.button("+ 添加密钥").disabled(busy);
                                let resp = if is_primary {
                                    btn.primary()
                                } else {
                                    btn.outline()
                                };
                                if resp.clicked() {
                                    open_add = true;
                                }
                            }

                            if has_more_menu {
                                let more = ui
                                    .button("更多")
                                    .icon(IconName::More)
                                    .outline()
                                    .icon_only()
                                    .tooltip("更多操作")
                                    .response();
                                ui.dropdown_menu(&more).align(Align::End).children(|ui| {
                                    if is_primary && keys.len() >= 3 {
                                        let lbl = if self.batch_mode {
                                            "退出批量管理"
                                        } else {
                                            "批量管理密钥"
                                        };
                                        if ui.menu_item(lbl).clicked() {
                                            self.batch_mode = !self.batch_mode;
                                            self.batch_selected.clear();
                                            self.batch_confirm_delete = false;
                                        }
                                    }
                                    if let Some(url) =
                                        spec.console_url.filter(|u| !u.trim().is_empty())
                                        && ui.menu_item("获取密钥 ↗").clicked()
                                    {
                                        open_external_url(url);
                                    }
                                });
                            }
                        });
                    });

                // Batch toolbar (>= 3 keys, expanded when toggled from `···`)
                if is_primary && keys.len() >= 3 && self.batch_mode {
                    hairline_h(ui, p);
                    ui.column().w_fill().px(14.0).py(10.0).children(|ui| {
                        self.render_batch_toolbar(ui, p, tx, snap, pool_name, keys);
                    });
                }

                // Keys list
                if keys.is_empty() {
                    hairline_h(ui, p);
                    ui.row().w_fill().px(16.0).py(14.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "尚未添加密钥。添加多把密钥时可自动轮换分摊限流，所有密钥均在本地加密保存。",
                        );
                    });
                } else {
                    for k in keys {
                        hairline_h(ui, p);
                        let (st, health_text) = key_health_display(k);
                        let health_note = (st != Status::Ok).then_some(health_text);
                        let display_label = mask_account(&k.label, hide_accounts);
                        let display_masked = mask_account(&k.masked, hide_accounts);
                        let meta_tag = if k.priority != 0 {
                            format!("优先级 {}", k.priority)
                        } else {
                            format!("权重 {}", k.weight)
                        };

                        ui.key(k.id, |ui| {
                            ui.row()
                                .w_fill()
                                .px(16.0)
                                .py(11.0)
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .hover(|h| h.bg(hover_bg))
                                .children(|ui| {
                                    // Left: status dot + name (and abnormal status pill only when non-healthy)
                                    ui.row()
                                        .w_fill()
                                        .items_center()
                                        .gap(10.0)
                                        .children(|ui| {
                                            if is_primary && self.batch_mode {
                                                let mut checked =
                                                    self.batch_selected.contains(&k.id);
                                                if ui.checkbox(&mut checked, "").changed() {
                                                    if checked {
                                                        self.batch_selected.insert(k.id);
                                                    } else {
                                                        self.batch_selected.remove(&k.id);
                                                    }
                                                }
                                            }
                                            dot(ui, p, st);
                                            label(
                                                ui,
                                                type_scale::BODY,
                                                p.text_primary,
                                                &display_label,
                                            )
                                            .font_weight(weight(600))
                                            .truncate();
                                            if let Some(note) = &health_note {
                                                status_pill(ui, p, st, note);
                                            }
                                        });

                                    // Middle: masked secret + weight/priority pill
                                    ui.row().items_center().gap(12.0).children(|ui| {
                                        mono_text(ui, p.text_secondary, &display_masked);
                                        subtle_pill(ui, p, &meta_tag);
                                    });

                                    // Right: quiet icon buttons
                                    ui.row().items_center().gap(2.0).children(|ui| {
                                        if ui
                                            .button("编辑")
                                            .icon(IconName::Edit)
                                            .ghost()
                                            .icon_only()
                                            .tooltip("编辑密钥")
                                            .disabled(busy)
                                            .clicked()
                                        {
                                            edit_target = Some(k.clone());
                                        }
                                        if ui
                                            .button("删除")
                                            .icon(IconName::Trash)
                                            .danger()
                                            .ghost()
                                            .icon_only()
                                            .tooltip("删除密钥")
                                            .disabled(busy)
                                            .clicked()
                                        {
                                            remove_key_id = Some(k.id);
                                        }
                                    });
                                });
                        });
                    }
                }
            });
        });

        if open_add {
            self.open_add_form(pool_name.to_string(), spec.prefixes.to_vec());
        }
        if let Some(key) = edit_target {
            self.open_edit_form(pool_name.to_string(), key, keys.len());
        }
        if let Some(kid) = remove_key_id {
            let _ = tx.send(Command::RemovePoolKey {
                plugin: snap.plugin_id.clone(),
                pool: pool_name.to_string(),
                key_id: kid,
            });
            if editing_id_here == Some(kid) {
                self.close_key_dialog(ui);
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
                    if ui.button("全选").ghost().clicked() {
                        self.batch_selected = keys.iter().map(|k| k.id).collect();
                        self.batch_confirm_delete = false;
                    }
                    if ui.button("清空选择").ghost().clicked() {
                        self.batch_selected.clear();
                        self.batch_confirm_delete = false;
                    }
                });

                ui.row().items_center().gap(6.0).children(|ui| {
                    if ui
                        .button("批量测试")
                        .outline()
                        .disabled(sel_count == 0)
                        .clicked()
                    {
                        test_clicked = true;
                    }
                    if ui
                        .button("重置权重")
                        .outline()
                        .disabled(sel_count == 0)
                        .clicked()
                    {
                        reset_weights = true;
                    }
                    if self.batch_confirm_delete {
                        if ui
                            .button(format!("确认删除 ({sel_count})"))
                            .danger()
                            .clicked()
                        {
                            confirm_del = true;
                        }
                        if ui.button("取消").ghost().clicked() {
                            self.batch_confirm_delete = false;
                        }
                    } else if ui
                        .button("批量删除")
                        .danger()
                        .ghost()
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
