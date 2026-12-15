//! 多设备同步状态主卡片（未安装同步插件的引导空态 + 已安装同步后端的运行摘要与操作栏）。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{SyncConflictPolicy, SyncStatus};

use super::SyncCardActions;
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, empty_state_card, hairline_h, label, mask_account, mono_chip, section_heading, status_pill,
    subtle_pill, tonal_section,
};
use crate::ui::settings::truncating_mono_chip;
use crate::ui::state::format_synced_ago;

impl ShellView {
    /// 未安装同步插件时，收起所有无效的远端开关与灰掉按钮，仅展示清晰的引导安装卡片。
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
            "安装同步后端插件后，可将模型供应商、路由规则与全局配置同步到你自己的私有云仓库，无需安装本机 Git。无需插件也能随时使用下方的离线导入 / 导出功能。",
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

    /// 已安装同步插件后的顶部总览 Hero 卡片：后端状态、绑定目标、待同步差异与精简操作栏。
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
        let (pill_status, pill_text) = if !has_remote {
            (Status::Warn, "未绑定同步仓库")
        } else if !sync.conflicts.is_empty() {
            (Status::Error, "存在冲突")
        } else if sync.enabled {
            (Status::Ok, "已开启")
        } else {
            (Status::Idle, "已暂停")
        };

        tonal_section(ui, &p).p(20.0).gap(14.0).children(|ui| {
            section_heading(ui, &p, IconName::GitBranch, backend_name, |ui| {
                status_pill(ui, &p, pill_status, pill_text);
                if has_remote {
                    let mut enabled = sync.enabled;
                    if ui.switch(&mut enabled, "").changed() {
                        let mut next = sync.config.clone();
                        next.enabled = enabled;
                        actions.update_cfg = Some(next);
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
                self.render_sync_delta_box(ui, sync);
            }

            if !sync.pending_install_plugins.is_empty() {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.warn,
                            format!(
                                "同步发现 {} 个待安装插件（{}），请在「插件管理」中确认权限后启用。",
                                sync.pending_install_plugins.len(),
                                sync.pending_install_plugins.join("、")
                            ),
                        )
                        .w_fill();
                        if ui.button("前往插件管理").ghost().clicked() {
                            actions.goto_plugins = true;
                        }
                    });
            }

            if !sync.pending_sync_agents.is_empty() {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.warn,
                            format!(
                                "规则或配置已更新，受影响的 AI 工具（{}）待确认写入，请前往预览后应用。",
                                sync.pending_sync_agents.join("、")
                            ),
                        )
                        .w_fill();
                        let is_remote = self.is_remote_workspace();
                        if ui
                            .button("前往 AI 工具")
                            .ghost()
                            .disabled(is_remote)
                            .clicked()
                        {
                            actions.goto_agents = true;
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
                .children(|ui| {
                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        if ui
                            .button("检查更新")
                            .outline()
                            .disabled(!has_remote)
                            .clicked()
                        {
                            actions.sync_cmd = Some(Command::SyncFetch);
                        }
                        if ui
                            .button("预览拉取")
                            .ghost()
                            .disabled(!has_remote)
                            .clicked()
                        {
                            actions.sync_cmd = Some(Command::SyncPull { apply: false });
                        }
                    });
                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        if ui
                            .button("拉取远程更新")
                            .outline()
                            .disabled(!has_remote)
                            .clicked()
                        {
                            actions.sync_cmd = Some(Command::SyncPull { apply: true });
                        }
                        if ui
                            .button("推送本机变更")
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
        let remote_desc = if sync.config.remote_url.trim().is_empty() {
            "尚未绑定私有仓库".into()
        } else {
            let slug =
                if !sync.config.github_owner.is_empty() && !sync.config.github_repo.is_empty() {
                    format!("{}/{}", sync.config.github_owner, sync.config.github_repo)
                } else {
                    sync.config.remote_url.clone()
                };
            format!("{} ({})", mask_account(&slug, hide), sync.config.branch)
        };
        let token_desc = if sync.config.has_git_token {
            "令牌已保存"
        } else {
            "未填写令牌"
        };
        let device_desc = if sync.config.device_name.trim().is_empty() {
            "自动使用本机名称".into()
        } else {
            mask_account(&sync.config.device_name, hide)
        };
        let auto_fetch_desc = if sync.config.auto_fetch_interval_mins == 0 {
            "手动检查".to_string()
        } else if sync.config.auto_sync {
            format!("每 {} 分钟自动同步", sync.config.auto_fetch_interval_mins)
        } else {
            format!("每 {} 分钟检查更新", sync.config.auto_fetch_interval_mins)
        };
        let conflict_desc = match sync.config.conflict_policy {
            SyncConflictPolicy::Manual => "暂停由我决定",
            _ => "自动保留较新版本",
        };

        hairline_h(ui, &p);
        ui.column().w_fill().gap(10.0).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "同步目标与分支");
                    truncating_mono_chip(ui, &p, &remote_desc);
                });
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "设备名称 · 访问令牌 · 同步节奏",
                    );
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "{device_desc} · {token_desc} · {auto_fetch_desc} · {conflict_desc}"
                        ),
                    );
                });
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "最近同步与待处理项");
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "{} · 待拉取 {} · 待推送 {} · 冲突 {}",
                            format_synced_ago(sync.last_synced_at),
                            sync.remote_ahead.len(),
                            sync.local_ahead.len(),
                            sync.conflicts.len()
                        ),
                    );
                });
        });
    }

    fn render_sync_delta_box(&self, ui: &mut Ui<'_>, sync: &SyncStatus) {
        let p = self.palette;
        ui.column()
            .w_fill()
            .p(12.0)
            .gap(6.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.surface_container_high))
            .children(|ui| {
                if !sync.remote_ahead.is_empty() {
                    ui.flow().w_fill().gap(6.0).children(|ui| {
                        subtle_pill(ui, &p, format!("待拉取（{}）", sync.remote_ahead.len()));
                        for path in sync.remote_ahead.iter().take(12) {
                            mono_chip(ui, &p, path);
                        }
                        if sync.remote_ahead.len() > 12 {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                format!("… 共 {} 项", sync.remote_ahead.len()),
                            );
                        }
                    });
                }
                if !sync.local_ahead.is_empty() {
                    ui.flow().w_fill().gap(6.0).children(|ui| {
                        subtle_pill(ui, &p, format!("待推送（{}）", sync.local_ahead.len()));
                        for path in sync.local_ahead.iter().take(12) {
                            mono_chip(ui, &p, path);
                        }
                        if sync.local_ahead.len() > 12 {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                format!("… 共 {} 项", sync.local_ahead.len()),
                            );
                        }
                    });
                }
            });
    }
}
