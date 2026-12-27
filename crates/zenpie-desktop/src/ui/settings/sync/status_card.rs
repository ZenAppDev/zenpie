use super::SyncCardActions;
use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, c, empty_state_card, hairline_h, label, mask_account, mono_chip,
    section_heading, status_pill, subtle_pill, tonal_section,
};
use crate::ui::settings::truncating_mono_chip;
use crate::ui::state::format_synced_ago;
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::pages::Status;
use desktop_model::session::Command;
use desktop_model::tokens::{Palette, size, type_scale};
use zenpie_api::{SyncConflictPolicy, SyncStatus};

#[inline(never)]
fn summary_kv_row(ui: &mut Ui<'_>, p: &Palette, key: &str, body: &mut dyn FnMut(&mut Ui<'_>)) {
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(16.0)
        .show(|ui| {
            label(ui, type_scale::SUB, p.text_secondary, key);
            body(ui);
        });
}

#[inline(never)]
fn delta_chips_row(ui: &mut Ui<'_>, p: &Palette, title: &str, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    ui.flow().w_fill().gap(6.0).show(|ui| {
        subtle_pill(ui, p, format!("{title}（{}）", paths.len()));
        for path in paths.iter().take(12) {
            mono_chip(ui, p, path);
        }
        if paths.len() > 12 {
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                format!("… 共 {} 项", paths.len()),
            );
        }
    });
}

impl ShellView {
    pub(super) fn render_sync_uninstalled_card(
        &self,
        ui: &mut Ui<'_>,
        actions: &mut SyncCardActions,
    ) {
        let p = self.palette;
        empty_state_card(
            ui,
            &p,
            IconName::GitBranch,
            "开启多设备自动同步",
            "装上同步插件后，可以把模型、路由规则和全局配置同步到你自己的私有仓库，不用在本机装 Git。不装插件也能用下面的离线导入 / 导出。",
            |ui| {
                if ui
                    .button("前往插件市场安装同步插件")
                    .icon(IconName::Plus)
                    .primary()
                    .clicked()
                {
                    actions.goto_sync_plugin = true;
                }
            },
        );
    }

    pub(super) fn render_sync_hero_card(
        &self,
        ui: &mut Ui<'_>,
        sync: &SyncStatus,
        hide: bool,
        actions: &mut SyncCardActions,
    ) {
        let p = self.palette;
        let backend_name = sync
            .sync_plugin_name
            .as_deref()
            .or(sync.git_version.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("云同步插件");
        let has_remote = !sync.config.remote_url.trim().is_empty();
        let (pill_st, pill_lbl) = if !has_remote {
            (Status::Warn, "未绑定同步仓库")
        } else if !sync.conflicts.is_empty() {
            (Status::Error, "存在冲突")
        } else if sync.enabled {
            (Status::Ok, "已开启")
        } else {
            (Status::Idle, "已暂停")
        };

        tonal_section(ui, &p).p(20.0).gap(14.0).show(|ui| {
            section_heading(ui, &p, IconName::GitBranch, backend_name, |ui| {
                status_pill(ui, &p, pill_st, pill_lbl);
                if has_remote {
                    let mut enabled = sync.enabled;
                    if ui.switch(&mut enabled, "").changed() {
                        let mut c = sync.config.clone();
                        c.enabled = enabled;
                        actions.update_cfg = Some(c);
                    }
                    if ui.button("连接设置").outline().clicked() {
                        actions.open_config_sheet = Some((sync.config.clone(), false));
                    }
                } else if ui.button("绑定同步仓库").primary().clicked() {
                    actions.open_config_sheet = Some((sync.config.clone(), false));
                }
            });

            self.render_sync_summary_rows(ui, sync, hide);

            if !sync.remote_ahead.is_empty() || !sync.local_ahead.is_empty() {
                ui.column()
                    .w_fill()
                    .p(12.0)
                    .gap(6.0)
                    .rounded(size::CARD_RADIUS)
                    .bg(c(p.surface_container_high))
                    .show(|ui| {
                        delta_chips_row(ui, &p, "待拉取", &sync.remote_ahead);
                        delta_chips_row(ui, &p, "待推送", &sync.local_ahead);
                    });
            }

            if !sync.pending_install_plugins.is_empty() {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .show(|ui| {
                        let msg = format!(
                            "同步带来 {} 个插件没装上（{}），去「插件管理」里手动装一下。",
                            sync.pending_install_plugins.len(),
                            sync.pending_install_plugins.join("、")
                        );
                        label(ui, type_scale::SUB, p.warn, msg).w_fill();
                        if ui.button("前往插件管理").ghost().clicked() {
                            actions.goto_plugins = true;
                        }
                    });
            }

            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .show(|ui| {
                    if ui
                        .button("检查更新")
                        .outline()
                        .disabled(!has_remote)
                        .clicked()
                    {
                        actions.sync_cmd = Some(Command::SyncFetch);
                    }
                    ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                        if ui
                            .button("仅拉取")
                            .outline()
                            .disabled(!has_remote)
                            .clicked()
                        {
                            actions.sync_cmd = Some(Command::SyncPull { apply: true });
                        }
                        if ui
                            .button("立即同步")
                            .primary()
                            .disabled(!has_remote)
                            .clicked()
                        {
                            actions.sync_cmd = Some(Command::SyncPush { message: None });
                        }
                    });
                });
        });
    }

    fn render_sync_summary_rows(&self, ui: &mut Ui<'_>, sync: &SyncStatus, hide: bool) {
        let p = self.palette;
        let cfg = &sync.config;
        let remote_desc = if cfg.remote_url.trim().is_empty() {
            "尚未绑定私有仓库".into()
        } else {
            let slug = if !cfg.github_owner.is_empty() && !cfg.github_repo.is_empty() {
                format!("{}/{}", cfg.github_owner, cfg.github_repo)
            } else {
                cfg.remote_url.clone()
            };
            format!("{} ({})", mask_account(&slug, hide), cfg.branch)
        };
        let token_desc = if cfg.has_git_token {
            "令牌已保存"
        } else {
            "未填写令牌"
        };
        let device_desc = if cfg.device_name.trim().is_empty() {
            "自动使用本机名称".into()
        } else {
            mask_account(&cfg.device_name, hide)
        };
        let pace = match (cfg.auto_fetch_interval_mins, cfg.auto_sync) {
            (0, _) => "手动检查".to_string(),
            (m, true) => format!("每 {m} 分钟自动同步"),
            (m, false) => format!("每 {m} 分钟检查更新"),
        };
        let conflict = if matches!(cfg.conflict_policy, SyncConflictPolicy::Manual) {
            "暂停手动选择"
        } else {
            "智能覆盖（新配置优先）"
        };
        let mut summary = format!(
            "{} · 待拉取 {} · 待推送 {}",
            format_synced_ago(sync.last_synced_at),
            sync.remote_ahead.len(),
            sync.local_ahead.len()
        );
        if !sync.conflicts.is_empty() {
            summary.push_str(&format!(" · 冲突 {}", sync.conflicts.len()));
        }

        hairline_h(ui, &p);
        ui.column().w_fill().gap(10.0).show(|ui| {
            summary_kv_row(ui, &p, "同步目标与分支", &mut |ui| {
                truncating_mono_chip(ui, &p, &remote_desc);
            });
            summary_kv_row(
                ui,
                &p,
                "设备名称 · 访问令牌 · 同步节奏",
                &mut |ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        format!("{device_desc} · {token_desc} · {pace} · {conflict}"),
                    );
                },
            );
            summary_kv_row(ui, &p, "最近同步与待处理项", &mut |ui| {
                label(ui, type_scale::SUB, p.text_secondary, &summary);
            });
        });
    }
}
