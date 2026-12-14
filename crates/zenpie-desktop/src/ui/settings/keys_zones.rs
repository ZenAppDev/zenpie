//! 密钥列表（AI 调用密钥、管理密钥、一次性密钥横幅）与访问范围规则卡片。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{KeySummary, ZoneProfile};

use super::network_zone_text;
use super::sheets_keys::KeysZonesSheetsState;
use crate::session::{Command, IssuedKeyBanner};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c_alpha, hairline_h, label, mask_account, mono_chip, mono_text, section_heading,
    state_layer_hover, tonal_section, weight,
};

impl ShellView {
    /// 渲染「密钥列表」卡片（含新生成密钥提示横幅、AI 调用密钥列表与管理密钥列表）。
    pub(super) fn settings_access_keys_card(
        &mut self,
        ui: &mut Ui<'_>,
        sheets: &mut KeysZonesSheetsState,
    ) {
        let p = self.palette;
        let hide = self.hide_accounts();
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let issued = live.issued_key.clone();
        let api_keys = live.api_keys.clone();
        let admin_keys = live.admin_keys.clone();

        let mut open_admin = false;
        let mut copy_secret: Option<(String, &'static str)> = None;
        let mut dismiss_issued = false;
        let mut remove_api_id: Option<String> = None;
        let mut remove_admin_id: Option<String> = None;

        tonal_section(ui, &p).p(20.0).gap(14.0).children(|ui| {
            section_heading(ui, &p, IconName::Settings, "密钥列表", |ui| {
                if ui.button("创建管理密钥").outline().clicked() {
                    open_admin = true;
                }
            });

            if let Some(banner) = &issued {
                let (copied, dismissed) = self.settings_issued_key_banner(ui, banner, hide);
                if copied {
                    copy_secret = Some((banner.secret.clone(), "已复制新密钥到剪贴板"));
                }
                if dismissed {
                    dismiss_issued = true;
                }
            }

            hairline_h(ui, &p);
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                format!("AI 调用密钥（{}）", api_keys.len()),
            );

            if api_keys.is_empty() {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "尚未创建 AI 调用密钥。点击右上角「创建 AI 调用密钥」即可为 AI 工具或自定义脚本生成独立密钥。",
                );
            } else {
                for key in &api_keys {
                    let (copy_id, remove_clicked) = self.settings_api_key_row(ui, key, hide);
                    if copy_id {
                        copy_secret = Some((key.id.clone(), "已复制密钥编号"));
                    }
                    if remove_clicked {
                        remove_api_id = Some(key.id.clone());
                    }
                }
            }

            let admin_count = admin_keys.len();
            ui.column().w_fill().pt(4.0).gap(8.0).children(|ui| {
                hairline_h(ui, &p);
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!("管理密钥（{admin_count}）"),
                );
            });
            for key in &admin_keys {
                if self.settings_admin_key_row(ui, key, admin_count <= 1, hide) {
                    remove_admin_id = Some(key.id.clone());
                }
            }
        });

        if open_admin {
            sheets.open_admin_key(ui);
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
    }

    fn settings_issued_key_banner(
        &self,
        ui: &mut Ui<'_>,
        issued: &IssuedKeyBanner,
        hide: bool,
    ) -> (bool, bool) {
        let p = self.palette;
        let display_secret = mask_account(&issued.secret, hide);
        let mut copy_clicked = false;
        let mut dismiss_clicked = false;

        ui.row()
            .w_fill()
            .p(14.0)
            .rounded(size::CARD_RADIUS)
            .bg(c_alpha(p.warn, if p.is_dark() { 0.14 } else { 0.08 }))
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(12.0)
            .children(|ui| {
                ui.column().w_fill().min_w(220.0).gap(4.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.warn,
                        format!(
                            "新{}已生成（{} · {}，关闭后无法再次查看完整内容）：",
                            issued.kind,
                            mask_account(&issued.label, hide),
                            mask_account(&issued.id, hide),
                        ),
                    )
                    .w_fill();
                    mono_text(ui, p.text_primary, display_secret)
                        .w_fill()
                        .selectable();
                });

                ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                    if ui
                        .button("复制密钥")
                        .icon(IconName::Copy)
                        .primary()
                        .clicked()
                    {
                        copy_clicked = true;
                    }
                    if ui.button("我已保存").ghost().clicked() {
                        dismiss_clicked = true;
                    }
                });
            });

        (copy_clicked, dismiss_clicked)
    }

    fn settings_api_key_row(&self, ui: &mut Ui<'_>, key: &KeySummary, hide: bool) -> (bool, bool) {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let raw_label = if key.label.trim().is_empty() {
            key.id.as_str()
        } else {
            key.label.as_str()
        };
        let shown_label = mask_account(raw_label, hide);
        let masked_id = mask_account(&key.id, hide);

        let mut meta_parts: Vec<String> = Vec::new();
        if let Some(agent) = &key.agent
            && !agent.trim().is_empty()
        {
            meta_parts.push(format!("绑定工具：{agent}"));
        }
        if let Some(zp) = &key.profile
            && !zp.trim().is_empty()
        {
            meta_parts.push(format!("访问规则：{zp}"));
        }
        if !key.allowed_zones.is_empty() {
            let zs: Vec<&str> = key
                .allowed_zones
                .iter()
                .map(|z| network_zone_text(*z))
                .collect();
            meta_parts.push(format!("允许范围：{}", zs.join(" / ")));
        }
        if !key.allowed_envs.is_empty() {
            meta_parts.push(format!("允许环境：{}", key.allowed_envs.join("、")));
        }

        let mut copy_clicked = false;
        let mut remove_clicked = false;

        ui.row()
            .w_fill()
            .px(10.0)
            .py(10.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .hover(|s| s.bg(hover_bg))
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(12.0)
            .children(|ui| {
                ui.column().w_fill().min_w(200.0).gap(3.0).children(|ui| {
                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, &shown_label)
                            .font_weight(weight(500));
                        mono_chip(ui, &p, &masked_id);
                    });
                    if !meta_parts.is_empty() {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            meta_parts.join(" · "),
                        )
                        .w_fill();
                    }
                });

                ui.row().items_center().gap(4.0).children(|ui| {
                    if ui.button("复制编号").ghost().clicked() {
                        copy_clicked = true;
                    }
                    if ui.button("删除").danger().clicked() {
                        remove_clicked = true;
                    }
                });
            });

        (copy_clicked, remove_clicked)
    }

    fn settings_admin_key_row(
        &self,
        ui: &mut Ui<'_>,
        key: &KeySummary,
        is_last: bool,
        hide: bool,
    ) -> bool {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let raw_label = if key.label.trim().is_empty() {
            key.id.as_str()
        } else {
            key.label.as_str()
        };
        let mut remove_clicked = false;

        ui.row()
            .w_fill()
            .px(10.0)
            .py(8.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .hover(|s| s.bg(hover_bg))
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(12.0)
            .children(|ui| {
                ui.row()
                    .min_w(0.0)
                    .flex_wrap()
                    .items_center()
                    .gap(8.0)
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::BODY,
                            p.text_primary,
                            mask_account(raw_label, hide),
                        )
                        .font_weight(weight(500));
                        mono_chip(ui, &p, mask_account(&key.id, hide));
                    });

                if ui
                    .button(if is_last {
                        "保留最后一把"
                    } else {
                        "删除"
                    })
                    .danger()
                    .disabled(is_last)
                    .clicked()
                    && !is_last
                {
                    remove_clicked = true;
                }
            });

        remove_clicked
    }

    /// 渲染「访问范围规则」卡片（新增 / 编辑 / 删除 `ZoneProfile`）。
    pub(super) fn settings_zone_profiles_card(
        &mut self,
        ui: &mut Ui<'_>,
        sheets: &mut KeysZonesSheetsState,
    ) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let profiles = live.zone_profiles.clone();

        let mut add_clicked = false;
        let mut edit_profile: Option<ZoneProfile> = None;
        let mut remove_id: Option<String> = None;

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            section_heading(ui, &p, IconName::Shield, "访问范围规则", |ui| {
                if ui
                    .button("新增规则")
                    .icon(IconName::Plus)
                    .outline()
                    .clicked()
                {
                    add_clicked = true;
                }
            });

            if profiles.is_empty() {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "创建访问范围规则后，可在创建 AI 调用密钥时绑定，防止局域网敏感项目误发送到公网服务器。",
                );
            } else {
                for zp in &profiles {
                    let (edited, removed) = self.settings_zone_profile_row(ui, zp);
                    if edited {
                        edit_profile = Some(zp.clone());
                    }
                    if removed {
                        remove_id = Some(zp.id.clone());
                    }
                }
            }
        });

        if add_clicked {
            sheets.open_zone_profile(ui, None);
        } else if let Some(zp) = edit_profile {
            sheets.open_zone_profile(ui, Some(&zp));
        }
        if let Some(id) = remove_id
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::RemoveZoneProfile { id });
        }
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
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(200.0).gap(3.0).children(|ui| {
                        ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                            label(
                                ui,
                                type_scale::BODY,
                                p.text_primary,
                                if zp.label.trim().is_empty() {
                                    zp.id.as_str()
                                } else {
                                    zp.label.as_str()
                                },
                            );
                            mono_chip(ui, &p, &zp.id);
                        });
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            format!("允许网络范围：{zones_desc} · 允许环境：{envs_desc}"),
                        )
                        .w_fill();
                    });

                    ui.row().items_center().gap(6.0).children(|ui| {
                        if ui.button("编辑").ghost().clicked() {
                            edit_clicked = true;
                        }
                        if ui.button("删除").danger().clicked() {
                            remove_clicked = true;
                        }
                    });
                });
        });

        (edit_clicked, remove_clicked)
    }
}
