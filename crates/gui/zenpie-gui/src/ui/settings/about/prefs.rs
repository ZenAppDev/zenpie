use crate::model::session::Command;
use crate::model::tokens::{Palette, type_scale};
use crate::model::util::UpdateChannel;
use crate::ui::ShellView;
use crate::ui::components::{ContainerDynExt, hairline_h, label, surface_card, weight};
use cpui::Ui;
use cpui_icons::IconName;

use super::about_card_header;

fn ota_pref_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    subtitle: &str,
    value: &mut bool,
) -> bool {
    let mut changed = false;
    ui.row()
        .w_fill()
        .min_w(0.0)
        .py(12.0)
        .items_center()
        .justify_between()
        .gap(16.0)
        .show(|ui| {
            ui.column().w_fill().min_w(0.0).gap(3.0).show(|ui| {
                label(ui, type_scale::BODY, p.text_primary, title)
                    .font_weight(weight(500))
                    .w_fill();
                label(ui, type_scale::CAPTION, p.text_secondary, subtitle).w_fill();
            });
            if ui.switch(value, "").changed() {
                changed = true;
            }
        });
    changed
}

impl ShellView {
    pub(super) fn about_update_prefs_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let mut prefs = live
            .gui_ota
            .as_ref()
            .or(live.gateway_ota.as_ref())
            .map(|o| o.prefs.clone())
            .unwrap_or_default();
        let mut prefs_changed = false;

        surface_card(ui, &p).p(20.0).gap(2.0).show(|ui| {
            ui.column().w_fill().pb(6.0).show(|ui| {
                about_card_header(ui, &p, IconName::Settings, "更新偏好", |ui| {
                    label(ui, type_scale::CAPTION, p.text_tertiary, "更改即时生效");
                });
            });
            hairline_h(ui, &p);

            if ota_pref_row(
                ui,
                &p,
                "启动与每小时自动检查更新",
                "发现新版本时在顶部栏给出轻提示，不打断工作",
                &mut prefs.auto_check,
            ) {
                prefs_changed = true;
            }
            hairline_h(ui, &p);

            if ota_pref_row(
                ui,
                &p,
                "发现新版本时自动在后台下载",
                "即使关闭空闲自动重启，也在后台预先下载并校验更新包",
                &mut prefs.auto_download,
            ) {
                prefs_changed = true;
            }
            hairline_h(ui, &p);

            if ota_pref_row(
                ui,
                &p,
                "网关空闲时自动重启更新",
                "发现新版本后自动下载，并在网关连续空闲 60 秒且无未保存编辑时静默重启生效",
                &mut prefs.auto_apply_when_idle,
            ) {
                prefs_changed = true;
            }
            hairline_h(ui, &p);

            let mut receive_prereleases = prefs.channel.allows_prereleases();
            if ota_pref_row(
                ui,
                &p,
                "接收预发布测试版",
                "提前体验候选测试版（-rc）；关闭后下个正式版切回稳定版",
                &mut receive_prereleases,
            ) {
                prefs.channel = if receive_prereleases {
                    UpdateChannel::Prerelease
                } else {
                    UpdateChannel::Stable
                };
                prefs_changed = true;
            }
            hairline_h(ui, &p);

            if ota_pref_row(
                ui,
                &p,
                "自动更新常规插件",
                "每 15 分钟自动检查插件更新，自动升级未锁定且无新增权限的插件，新增权限仍需手动确认",
                &mut prefs.auto_update_plugins,
            ) {
                prefs_changed = true;
            }
            hairline_h(ui, &p);

            if ota_pref_row(
                ui,
                &p,
                "自动更新技能",
                "每 30 分钟自动检查 Git 技能更新，并自动关联同名 Git 技能（无新增风险提示时静默升级）",
                &mut prefs.auto_update_skills,
            ) {
                prefs_changed = true;
            }
        });

        if prefs_changed && let Some(live) = &self.live {
            let _ = live.tx.send(Command::SetUpdatePrefs(prefs));
        }
    }
}
