//! 多设备同步策略卡片（同步范围与自动化、端到端加密密钥同步、独立离线备份与迁移）。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{SyncConflictPolicy, SyncStatus};

use super::SyncCardActions;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c_alpha, hairline_h, label, mask_account, mono_text, section_heading, segmented_control,
    tonal_section,
};
use crate::ui::state::format_bytes;

impl ShellView {
    /// 卡片 A：同步范围与自动化（后台自动同步、冲突处理方式及各配置项开关）。
    pub(super) fn render_sync_scope_and_automation_card(
        &self,
        ui: &mut Ui<'_>,
        sync: &SyncStatus,
        actions: &mut SyncCardActions,
    ) {
        let p = self.palette;
        let rules_status_label = self
            .live
            .as_ref()
            .map(|live| {
                if live.global_rules.exists && !live.global_rules.content.trim().is_empty() {
                    format!("已编写 · {}", format_bytes(live.global_rules.bytes as u64))
                } else if live.global_rules.exists {
                    "空文件".to_string()
                } else {
                    "尚未创建".to_string()
                }
            })
            .unwrap_or_else(|| "尚未创建".to_string());

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            section_heading(ui, &p, IconName::Settings, "同步范围与自动化", |_| {});

            hairline_h(ui, &p);
            let mut auto_sync = sync.config.auto_sync;
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "后台自动双向同步");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "按周期（默认 15 分钟）自动拉取与推送无冲突配置；未填写恢复口令时自动跳过密钥",
                        )
                        .w_fill();
                    });
                    if ui.switch(&mut auto_sync, "").changed() {
                        let mut next = sync.config.clone();
                        next.auto_sync = auto_sync;
                        actions.update_cfg = Some(next);
                    }
                });

            hairline_h(ui, &p);
            let is_manual = matches!(sync.config.conflict_policy, SyncConflictPolicy::Manual);
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(200.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "遇到冲突时如何处理");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "当同一份配置在两台电脑同时修改时，选择自动保留较新版本或暂停由你决定",
                        )
                        .w_fill();
                    });
                    let labels = ["自动保留较新版本", "暂停由我决定"];
                    if let Some(idx) = segmented_control(ui, &p, &labels, usize::from(is_manual)) {
                        let mut next = sync.config.clone();
                        next.conflict_policy = if idx == 1 {
                            SyncConflictPolicy::Manual
                        } else {
                            SyncConflictPolicy::LatestWins
                        };
                        actions.update_cfg = Some(next);
                    }
                });

            hairline_h(ui, &p);
            let mut sync_agents_md = sync.config.sync_agents_md;
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                        ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                            label(
                                ui,
                                type_scale::BODY,
                                p.text_primary,
                                "同步全局规则（AGENTS.md）",
                            );
                            label(ui, type_scale::SUB, p.text_tertiary, &rules_status_label);
                        });
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "拉取后会先提示确认变更，再写入本机 AI 工具配置",
                        )
                        .w_fill();
                    });
                    let is_remote = self.is_remote_workspace();
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui.button("去编辑").ghost().disabled(is_remote).clicked() {
                            actions.goto_agents_md = true;
                        }
                        if ui.switch(&mut sync_agents_md, "").changed() {
                            let mut next = sync.config.clone();
                            next.sync_agents_md = sync_agents_md;
                            actions.update_cfg = Some(next);
                        }
                    });
                });

            hairline_h(ui, &p);
            let mut sync_prefs = sync.config.sync_desktop_prefs;
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "同步外观与界面偏好");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "同步主题、强调色与缩放设置，自动忽略各台电脑不同的窗口尺寸与位置",
                        )
                        .w_fill();
                    });
                    if ui.switch(&mut sync_prefs, "").changed() {
                        let mut next = sync.config.clone();
                        next.sync_desktop_prefs = sync_prefs;
                        actions.update_cfg = Some(next);
                    }
                });

            hairline_h(ui, &p);
            let mut sync_peers = sync.config.sync_peers_template;
            let peers_desc = if sync.config.sync_secrets {
                "同步远程服务器地址与备注，并加密同步它们的连接密钥"
            } else {
                "当前仅同步远程服务器地址与备注；开启下方「加密同步密钥」后将一并加密同步连接密钥"
            };
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                        label(
                            ui,
                            type_scale::BODY,
                            p.text_primary,
                            "同步远程服务器列表与连接密钥",
                        );
                        label(ui, type_scale::SUB, p.text_secondary, peers_desc).w_fill();
                    });
                    if ui.switch(&mut sync_peers, "").changed() {
                        let mut next = sync.config.clone();
                        next.sync_peers_template = sync_peers;
                        actions.update_cfg = Some(next);
                    }
                });
        });
    }

    /// 卡片 B：加密同步密钥（端到端加密开关、恢复口令管理与一次性新口令横幅）。
    pub(super) fn render_sync_secrets_card(
        &self,
        ui: &mut Ui<'_>,
        sync: &SyncStatus,
        generated_key: Option<&str>,
        hide: bool,
        reveal_key: &mut bool,
        actions: &mut SyncCardActions,
    ) {
        let p = self.palette;
        let mut sync_secrets = sync.config.sync_secrets;
        let fp_desc = if sync.config.sync_secrets {
            match &sync.config.sync_key_fingerprint {
                Some(fp) => format!(
                    "已开启加密同步（口令指纹 {} · 请确保同步仓库为私有）",
                    mask_account(fp, hide)
                ),
                None => {
                    "已开启密钥同步，但尚未设置恢复口令。请先生成新口令或填写另一台电脑的口令。"
                        .into()
                }
            }
        } else {
            "默认关闭，不会向仓库上传任何 API 密钥；开启前请确保同步仓库为私有仓库。".into()
        };

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            section_heading(ui, &p, IconName::Key, "端到端加密同步密钥", |ui| {
                if ui.button("填写恢复口令").ghost().clicked() {
                    actions.open_config_sheet = Some((sync.config.clone(), true));
                }
                if ui.button("生成恢复口令").outline().clicked() {
                    let mut next = sync.config.clone();
                    next.sync_secrets = true;
                    next.generate_sync_key = true;
                    actions.update_cfg = Some(next);
                }
                if ui.switch(&mut sync_secrets, "").changed() {
                    let mut next = sync.config.clone();
                    next.sync_secrets = sync_secrets;
                    actions.update_cfg = Some(next);
                }
            });

            label(ui, type_scale::SUB, p.text_secondary, &fp_desc).w_fill();

            if let Some(phrase) = generated_key {
                let shown = if *reveal_key && !hide {
                    phrase.to_string()
                } else {
                    mask_account(phrase, true)
                };
                ui.row()
                    .w_fill()
                    .p(12.0)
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
                                "一次性同步恢复口令（请妥善保存，其他电脑填写后才能解密同步的密钥）：",
                            )
                            .w_fill();
                            mono_text(ui, p.text_primary, &shown)
                                .w_fill()
                                .selectable();
                        });
                        ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                            if ui
                                .button(if *reveal_key { "隐藏" } else { "显示" })
                                .icon(if *reveal_key {
                                    IconName::EyeOff
                                } else {
                                    IconName::Eye
                                })
                                .ghost()
                                .clicked()
                            {
                                *reveal_key = !*reveal_key;
                            }
                            if ui
                                .button("复制")
                                .icon(IconName::Copy)
                                .outline()
                                .clicked()
                            {
                                actions.copy_phrase = Some(phrase.to_string());
                            }
                            if ui.button("我已保存").ghost().clicked() {
                                actions.clear_generated_key = true;
                            }
                        });
                    });
            }
        });
    }

    /// 独立离线备份与迁移卡片（无论是否安装同步插件，始终可用）。
    pub(super) fn render_offline_backup_card(
        &self,
        ui: &mut Ui<'_>,
        actions: &mut SyncCardActions,
    ) {
        let p = self.palette;
        tonal_section(ui, &p).p(20.0).gap(10.0).children(|ui| {
            section_heading(ui, &p, IconName::FileText, "离线备份与迁移", |ui| {
                if ui
                    .button("离线导入 / 导出")
                    .icon(IconName::FileText)
                    .outline()
                    .clicked()
                {
                    actions.open_snapshot_sheet = true;
                }
            });
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "不依赖同步插件或网络，可将当前配置导出为 JSON 文本复制到另一台电脑导入；导入时会自动使用目标电脑的主密钥重新加密保存。",
            )
            .w_fill();
        });
    }
}
