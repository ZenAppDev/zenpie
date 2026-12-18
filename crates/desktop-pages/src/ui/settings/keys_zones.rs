pub use desktop_widgets::ui::settings::keys_zones::*;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{KeySummary, NetworkZone, ZoneProfile};

#[cfg(test)]
use super::gateway::LAST_GATEWAY_PROBE;
use super::gateway::compact_copy_icon_button;
use super::network_zone_text;
use super::sheets_keys::KeysZonesSheetsState;
use crate::session::{Command, IssuedKeyBanner};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, hairline_h, label, mask_account, mono_chip, mono_text, section_heading,
    state_layer_hover, subtle_pill, weight,
};

const KEY_TOOL_COL_W: f32 = 128.0;
const KEY_ACTIONS_COL_W: f32 = 76.0;
const KEY_ACTIONS_CONFIRM_COL_W: f32 = 156.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PendingDeleteKey {
    Api(String),
    Admin(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyDeleteRowAction {
    None,
    RequestDelete,
    ConfirmDelete,
    CancelDelete,
}

impl ShellView {
    pub(super) fn settings_keys_and_rules_workspace(
        &mut self,
        ui: &mut Ui<'_>,
        sheets: &mut KeysZonesSheetsState,
        pending_delete_key: &mut Option<PendingDeleteKey>,
    ) {
        let p = self.palette;
        let hide = self.hide_accounts();
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let issued = live.issued_key.clone();
        let api_keys = live.api_keys.clone();
        let admin_keys = live.admin_keys.clone();
        let zone_profiles = live.zone_profiles.clone();

        match pending_delete_key.as_ref() {
            Some(PendingDeleteKey::Api(id)) if !api_keys.iter().any(|k| k.id == *id) => {
                *pending_delete_key = None;
            }
            Some(PendingDeleteKey::Admin(id))
                if admin_keys.len() <= 1 || !admin_keys.iter().any(|k| k.id == *id) =>
            {
                *pending_delete_key = None;
            }
            _ => {}
        }

        let mut open_api_key = false;
        let mut open_admin = false;
        let mut add_zone_profile = false;
        let mut edit_zone_profile: Option<ZoneProfile> = None;
        let mut remove_zone_id: Option<String> = None;
        let mut copy_secret: Option<(String, &'static str)> = None;
        let mut dismiss_issued = false;
        let mut remove_api_id: Option<String> = None;
        let mut remove_admin_id: Option<String> = None;
        let mut next_pending_delete: Option<Option<PendingDeleteKey>> = None;

        let (content_w, scale) = self.gateway_content_metrics(ui);
        let two_col_cards = content_w >= 880.0 * scale;
        let compact_table = content_w < 820.0 * scale;
        let tool_col_w = if compact_table { 104.0 } else { KEY_TOOL_COL_W };
        let has_pending_api_delete = matches!(pending_delete_key, Some(PendingDeleteKey::Api(_)));
        let act_col_w = if has_pending_api_delete {
            KEY_ACTIONS_CONFIRM_COL_W * scale
        } else if compact_table {
            64.0
        } else {
            KEY_ACTIONS_COL_W
        };

        outlined_card(ui, &p).children(|ui| {
            ui.row()
                .w_fill()
                .px(18.0)
                .py(12.0)
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                        label(
                            ui,
                            type_scale::GROUP,
                            p.text_primary,
                            format!("AI 调用密钥（{}）", api_keys.len()),
                        )
                        .font_weight(weight(600));
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            "Harness 或自定义脚本访问本机服务所用的 API 密钥；通过「Harness」同步时会自动为每个 Harness 生成 1 把专属密钥。",
                        )
                        .w_fill();
                    });
                    if ui
                        .button("创建密钥")
                        .icon(IconName::Plus)
                        .primary()
                        .clicked()
                    {
                        open_api_key = true;
                    }
                });


            if let Some(banner) = &issued {
                ui.row().w_fill().px(16.0).pb(12.0).children(|ui| {
                    let (copied, dismissed) =
                        self.settings_inline_issued_key_banner(ui, banner, hide);
                    if copied {
                        copy_secret = Some((banner.secret.clone(), "已复制新密钥到剪贴板"));
                    }
                    if dismissed {
                        dismiss_issued = true;
                    }
                });
            }

            hairline_h(ui, &p);

            if api_keys.is_empty() {
                ui.column()
                    .w_fill()
                    .px(18.0)
                    .py(22.0)
                    .gap(4.0)
                    .children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "尚未创建 AI 调用密钥")
                            .font_weight(weight(500));
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "点击右上角「创建密钥」即可为 Harness 或自定义脚本生成独立密钥。",
                        )
                        .w_fill();
                    });
            } else {

                ui.row().w_fill().px(1.0).children(|ui| {
                    ui.row()
                        .w_fill()
                        .px(17.0)
                        .py(8.0)
                        .bg(c(p.surface_container_low))
                        .items_center()
                        .gap(12.0)
                        .children(|ui| {
                            ui.row().w_fill().min_w(0.0).children(|ui| {
                                label(ui, type_scale::CAPTION, p.text_secondary, "密钥名称与编号")
                                    .font_weight(weight(500))
                                    .truncate();
                            });
                            ui.row().w(tool_col_w).min_w(0.0).children(|ui| {
                                label(ui, type_scale::CAPTION, p.text_secondary, "绑定工具")
                                    .font_weight(weight(500))
                                    .truncate();
                            });
                            ui.row().w_fill().min_w(0.0).children(|ui| {
                                label(ui, type_scale::CAPTION, p.text_secondary, "允许网络与环境")
                                    .font_weight(weight(500))
                                    .truncate();
                            });
                            ui.row().w(act_col_w).justify_end().children(|ui| {
                                label(ui, type_scale::CAPTION, p.text_secondary, "操作")
                                    .font_weight(weight(500));
                            });
                        });
                });

                for key in &api_keys {
                    hairline_h(ui, &p);
                    let confirming = matches!(
                        pending_delete_key.as_ref(),
                        Some(PendingDeleteKey::Api(id)) if id == &key.id
                    );
                    let (copy_id, delete_action) = self.settings_api_key_table_row(
                        ui,
                        key,
                        hide,
                        tool_col_w,
                        act_col_w,
                        confirming,
                    );
                    if copy_id {
                        copy_secret =
                            Some((key.id.clone(), "已复制密钥编号（仅编号，不含密钥内容）"));
                    }
                    match delete_action {
                        KeyDeleteRowAction::None => {}
                        KeyDeleteRowAction::RequestDelete => {
                            next_pending_delete = Some(Some(PendingDeleteKey::Api(key.id.clone())));
                        }
                        KeyDeleteRowAction::ConfirmDelete => {
                            remove_api_id = Some(key.id.clone());
                            next_pending_delete = Some(None);
                        }
                        KeyDeleteRowAction::CancelDelete => {
                            next_pending_delete = Some(None);
                        }
                    }
                }
            }
        });

        let mut render_rules_card = |ui: &mut Ui<'_>| -> cpui::Rect {
            let (_, resp) = outlined_card(ui, &p)
                .min_w(0.0)
                .p(18.0)
                .gap(12.0)
                .children_with_response(|ui| {
                    section_heading(ui, &p, IconName::Shield, "访问范围规则", |ui| {
                        if ui
                            .button("新增规则")
                            .icon(IconName::Plus)
                            .outline()
                            .clicked()
                        {
                            add_zone_profile = true;
                        }
                    });

                    if zone_profiles.is_empty() {
                        hairline_h(ui, &p);
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "创建访问范围规则后，可在创建 AI 调用密钥时绑定，防止局域网敏感项目误发送到公网服务器。",
                        )
                        .w_fill();
                    } else {
                        for zp in &zone_profiles {
                            let (edited, removed) = self.settings_zone_profile_row(ui, zp);
                            if edited {
                                edit_zone_profile = Some(zp.clone());
                            }
                            if removed {
                                remove_zone_id = Some(zp.id.clone());
                            }
                        }
                    }
                });
            resp.rect()
        };

        let admin_count = admin_keys.len();
        let mut render_admin_card = |ui: &mut Ui<'_>, max_w: Option<f32>| -> cpui::Rect {
            let (_, resp) = outlined_card(ui, &p)
                .min_w(0.0)
                .when_some(max_w, |r, mw| r.max_w(mw))
                .p(18.0)
                .gap(12.0)
                .children_with_response(|ui| {
                    section_heading(ui, &p, IconName::Key, "管理密钥", |ui| {
                        if ui
                            .button("创建管理密钥")
                            .icon(IconName::Plus)
                            .outline()
                            .clicked()
                        {
                            open_admin = true;
                        }
                    });

                    for key in &admin_keys {
                        let confirming = matches!(
                            pending_delete_key.as_ref(),
                            Some(PendingDeleteKey::Admin(id)) if id == &key.id
                        );
                        match self.settings_admin_key_row(
                            ui,
                            key,
                            admin_count <= 1,
                            hide,
                            confirming,
                        ) {
                            KeyDeleteRowAction::None => {}
                            KeyDeleteRowAction::RequestDelete => {
                                next_pending_delete =
                                    Some(Some(PendingDeleteKey::Admin(key.id.clone())));
                            }
                            KeyDeleteRowAction::ConfirmDelete => {
                                remove_admin_id = Some(key.id.clone());
                                next_pending_delete = Some(None);
                            }
                            KeyDeleteRowAction::CancelDelete => {
                                next_pending_delete = Some(None);
                            }
                        }
                    }

                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_tertiary,
                        "仅用于桌面端或受信任脚本管理本机配置，至少保留最后一把主控密钥。",
                    )
                    .w_fill();
                });
            resp.rect()
        };

        let (rules_rect, admin_rect) = if two_col_cards {
            let mut r_rect = cpui::Rect::default();
            let mut a_rect = cpui::Rect::default();
            ui.row().w_fill().items_stretch().gap(16.0).children(|ui| {
                r_rect = render_rules_card(ui);
                a_rect = render_admin_card(ui, Some(456.0 * scale));
            });
            (r_rect, a_rect)
        } else {
            let mut r_rect = cpui::Rect::default();
            let mut a_rect = cpui::Rect::default();
            ui.column().w_fill().gap(16.0).children(|ui| {
                r_rect = render_rules_card(ui);
                a_rect = render_admin_card(ui, None);
            });
            (r_rect, a_rect)
        };

        #[cfg(test)]
        LAST_GATEWAY_PROBE.with(|slot| {
            let mut probe = slot.borrow_mut();
            probe.zone_rules_card_rect = Some(rules_rect);
            probe.admin_keys_card_rect = Some(admin_rect);
        });
        #[cfg(not(test))]
        let _ = (rules_rect, admin_rect);

        if let Some(next) = next_pending_delete {
            *pending_delete_key = next;
        }

        if open_api_key {
            *pending_delete_key = None;
            sheets.open_api_key(ui);
        } else if open_admin {
            *pending_delete_key = None;
            sheets.open_admin_key(ui);
        } else if add_zone_profile {
            *pending_delete_key = None;
            sheets.open_zone_profile(ui, None);
        } else if let Some(zp) = edit_zone_profile {
            *pending_delete_key = None;
            sheets.open_zone_profile(ui, Some(&zp));
        }

        if let Some((text, toast)) = copy_secret {
            ui.copy_text(&text);
            if let Some(live) = &mut self.live {
                live.message = Some(toast.into());
            }
            self.push_toast(toast, false);
        }
        if dismiss_issued && let Some(live) = &mut self.live {
            live.issued_key = None;
        }
        if let Some(id) = remove_api_id
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::RemoveApiKey { id });
        }
        if let Some(id) = remove_admin_id
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::RemoveAdminKey { id });
        }
        if let Some(id) = remove_zone_id
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::RemoveZoneProfile { id });
        }
    }

    fn settings_inline_issued_key_banner(
        &self,
        ui: &mut Ui<'_>,
        issued: &IssuedKeyBanner,
        hide: bool,
    ) -> (bool, bool) {
        let p = self.palette;
        let display_secret = mask_account(&issued.secret, hide);
        let mut copy_clicked = false;
        let mut dismiss_clicked = false;

        let kind_prefix = if issued
            .kind
            .starts_with(|ch: char| ch.is_ascii_alphanumeric())
        {
            format!("新 {}", issued.kind)
        } else {
            format!("新{}", issued.kind)
        };

        ui.row()
            .w_fill()
            .px(14.0)
            .py(10.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .bg(c_alpha(p.warn, if p.is_dark() { 0.14 } else { 0.08 }))
            .border(1.0, c_alpha(p.warn, if p.is_dark() { 0.34 } else { 0.25 }))
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(10.0)
            .children(|ui| {
                let display_name = if issued.label.trim().is_empty() {
                    issued.id.as_str()
                } else {
                    issued.label.as_str()
                };
                ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                    ui.icon(IconName::Warning).size(14.0).text_color(c(p.warn));
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        format!(
                            "{kind_prefix}已生成（{} · 关闭后无法再次查看）",
                            mask_account(display_name, hide),
                        ),
                    )
                    .font_weight(weight(500));
                });

                ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                    ui.row()
                        .min_w(0.0)
                        .max_w(320.0)
                        .px(10.0)
                        .py(5.0)
                        .rounded(size::COMPACT_CONTROL_RADIUS)
                        .bg(c(p.canvas))
                        .border(1.0, c(p.hairline))
                        .items_center()
                        .children(|ui| {
                            mono_text(ui, p.text_primary, &display_secret)
                                .selectable()
                                .truncate();
                        });

                    if ui
                        .button("复制密钥")
                        .icon(IconName::Copy)
                        .primary()
                        .clicked()
                    {
                        copy_clicked = true;
                    }
                    if ui.button("我已保存").outline().clicked() {
                        dismiss_clicked = true;
                    }
                });
            });

        (copy_clicked, dismiss_clicked)
    }

    fn settings_api_key_table_row(
        &self,
        ui: &mut Ui<'_>,
        key: &KeySummary,
        hide: bool,
        tool_col_w: f32,
        act_col_w: f32,
        confirming: bool,
    ) -> (bool, KeyDeleteRowAction) {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let (display_label, origin_badge) = format_api_key_display(key);
        let shown_label = if origin_badge.is_some() {
            display_label
        } else {
            mask_account(&display_label, hide)
        };
        let masked_id = mask_account(&key.id, hide);

        let mut copy_clicked = false;
        let mut delete_action = KeyDeleteRowAction::None;

        ui.row()
            .w_fill()
            .px(18.0)
            .py(12.0)
            .hover(|s| s.bg(hover_bg))
            .items_center()
            .gap(12.0)
            .children(|ui| {
                ui.column().w_fill().min_w(0.0).gap(3.0).children(|ui| {
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .flex_wrap()
                        .items_center()
                        .gap(6.0)
                        .children(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, &shown_label)
                                .font_weight(weight(600))
                                .truncate();
                            if let Some(badge) = origin_badge {
                                subtle_pill(ui, &p, badge);
                            }
                        });
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .items_center()
                        .gap(4.0)
                        .children(|ui| {
                            mono_text(ui, p.text_secondary, &masked_id).truncate();
                            if compact_copy_icon_button(
                                ui,
                                &p,
                                "复制密钥编号（仅编号，不含密钥内容）",
                            ) {
                                copy_clicked = true;
                            }
                        });
                });

                ui.row()
                    .w(tool_col_w)
                    .min_w(0.0)
                    .items_center()
                    .children(|ui| {
                        if let Some(agent) = key
                            .agent
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            let resolved = crate::agent_labels::resolve_agent_label(agent);
                            let shown_agent = if resolved.is_empty() {
                                agent.to_string()
                            } else {
                                resolved
                            };
                            subtle_pill(ui, &p, shown_agent);
                        } else {
                            label(ui, type_scale::CAPTION, p.text_tertiary, "全部 Harness")
                                .truncate();
                        }
                    });

                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .flex_wrap()
                    .items_center()
                    .gap(6.0)
                    .children(|ui| {
                        if key.allowed_zones.is_empty() {
                            subtle_pill(ui, &p, "不限网络");
                        } else if key.allowed_zones.len() == 1 {
                            let z = key.allowed_zones[0];
                            network_zone_pill(ui, &p, z, format!("仅{}", network_zone_text(z)));
                        } else {
                            for &zone in &key.allowed_zones {
                                network_zone_pill(ui, &p, zone, network_zone_text(zone));
                            }
                        }

                        if let Some(zp) = key
                            .profile
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            ui.row().w(1.0).h(12.0).bg(c(p.hairline));
                            label(ui, type_scale::CAPTION, p.text_tertiary, "规则:");
                            mono_chip(ui, &p, zp);
                        }

                        if !key.allowed_envs.is_empty() {
                            subtle_pill(ui, &p, format!("环境: {}", key.allowed_envs.join("、")));
                        }
                    });

                ui.row()
                    .min_w(act_col_w)
                    .justify_end()
                    .items_center()
                    .gap(6.0)
                    .children(|ui| {
                        if confirming {
                            if ui.button("确认删除").danger().clicked() {
                                delete_action = KeyDeleteRowAction::ConfirmDelete;
                            }
                            if ui.button("取消").ghost().clicked() {
                                delete_action = KeyDeleteRowAction::CancelDelete;
                            }
                        } else if ui.button("删除").danger().ghost().clicked() {
                            delete_action = KeyDeleteRowAction::RequestDelete;
                        }
                    });
            });

        (copy_clicked, delete_action)
    }

    fn settings_admin_key_row(
        &self,
        ui: &mut Ui<'_>,
        key: &KeySummary,
        is_last: bool,
        hide: bool,
        confirming: bool,
    ) -> KeyDeleteRowAction {
        let p = self.palette;
        let raw_label = if key.label.trim().is_empty() {
            key.id.as_str()
        } else {
            key.label.as_str()
        };
        let mut delete_action = KeyDeleteRowAction::None;

        ui.column().w_fill().gap(10.0).children(|ui| {
            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    let (_, left_resp) = ui
                        .column()
                        .w_fill()
                        .min_w(0.0)
                        .gap(4.0)
                        .children_with_response(|ui| {
                            label(
                                ui,
                                type_scale::BODY,
                                p.text_primary,
                                mask_account(raw_label, hide),
                            )
                            .font_weight(weight(600))
                            .truncate();
                            ui.row().w_fill().min_w(0.0).children(|ui| {
                                mono_chip(ui, &p, mask_account(&key.id, hide));
                            });
                        });

                    let (_, right_resp) =
                        ui.row()
                            .items_center()
                            .gap(6.0)
                            .children_with_response(|ui| {
                                if is_last {
                                    subtle_pill(ui, &p, "保留最后一把");
                                } else if confirming {
                                    if ui.button("确认删除").danger().clicked() {
                                        delete_action = KeyDeleteRowAction::ConfirmDelete;
                                    }
                                    if ui.button("取消").ghost().clicked() {
                                        delete_action = KeyDeleteRowAction::CancelDelete;
                                    }
                                } else if ui.button("删除").danger().ghost().clicked() {
                                    delete_action = KeyDeleteRowAction::RequestDelete;
                                }
                            });

                    #[cfg(test)]
                    LAST_GATEWAY_PROBE.with(|slot| {
                        let mut probe = slot.borrow_mut();
                        probe.admin_row_left_rect = Some(left_resp.rect());
                        probe.admin_row_right_rect = Some(right_resp.rect());
                    });
                    #[cfg(not(test))]
                    let _ = (left_resp, right_resp);
                });
        });

        delete_action
    }

    fn settings_zone_profile_row(&self, ui: &mut Ui<'_>, zp: &ZoneProfile) -> (bool, bool) {
        let p = self.palette;
        let zones_desc = if zp.allowed_zones.is_empty() {
            "全部网络".to_string()
        } else {
            zp.allowed_zones
                .iter()
                .map(|z| network_zone_text(*z))
                .collect::<Vec<_>>()
                .join(" / ")
        };
        let envs_desc = if zp.allowed_envs.is_empty() {
            "全部环境".to_string()
        } else {
            zp.allowed_envs.join("、")
        };

        let mut edit_clicked = false;
        let mut remove_clicked = false;

        ui.column().w_fill().gap(10.0).children(|ui| {
            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(5.0).children(|ui| {
                        label(
                            ui,
                            type_scale::BODY,
                            p.text_primary,
                            if zp.label.trim().is_empty() {
                                zp.id.as_str()
                            } else {
                                zp.label.as_str()
                            },
                        )
                        .font_weight(weight(600))
                        .truncate();
                        ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                            mono_chip(ui, &p, &zp.id);
                            subtle_pill(ui, &p, format!("允许网络: {zones_desc}"));
                            subtle_pill(ui, &p, format!("环境: {envs_desc}"));
                        });
                    });

                    ui.row().items_center().gap(6.0).children(|ui| {
                        if ui.button("编辑").outline().clicked() {
                            edit_clicked = true;
                        }
                        if ui.button("删除").danger().ghost().clicked() {
                            remove_clicked = true;
                        }
                    });
                });
        });

        (edit_clicked, remove_clicked)
    }
}

fn network_zone_pill(
    ui: &mut Ui<'_>,
    p: &Palette,
    zone: NetworkZone,
    text: impl std::fmt::Display,
) {
    let (fg, bg) = match zone {
        NetworkZone::Local => (p.ok, p.ok_soft),
        NetworkZone::Intranet => (p.info, p.info_soft),
        NetworkZone::External => (p.warn, p.warn_soft),
        _ => (p.text_secondary, p.surface_container_high),
    };
    ui.row()
        .px(8.0)
        .py(2.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(bg))
        .items_center()
        .children(|ui| {
            ui.text(text)
                .text_size(12.0)
                .font_medium()
                .line_height(16.0)
                .text_color(c(fg))
                .truncate();
        });
}
