//! 设置 -> 多设备同步（私有 Git 仓库加密同步卡片、恢复口令横幅、冲突裁决区与同步动作栏）。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{
    SyncConfigDto, SyncConflictItem, SyncConflictPolicy, SyncResolutionChoice, SyncStatus,
};

use super::remote_peers::{PeerFormState, render_peer_sheet};
use super::sheets_sync::{SyncDrawerCtx, SyncSheetsState, render_sync_sheets};
use super::{truncate_preview, truncating_mono_chip};
use crate::pages::Status;
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, hairline_h, label, mask_account, mono_chip, mono_text, padded_page,
    page_header_bar, scroll_column, section_heading, status_pill, subtle_pill, tonal_section,
};
use crate::ui::state::{format_bytes, format_synced_ago};

const SYNC_PAGE_STATE_KEY: &str = "settings-sync-page-state";

#[derive(Debug, Default)]
struct SyncPageState {
    sheets: SyncSheetsState,
    peer_sheet: PeerFormState,
    reveal_generated_key: bool,
}

impl ShellView {
    /// 渲染「设置 -> 多设备同步」完整页面（Git 加密同步卡片 + 远程服务器卡片 + 相关抽屉）。
    pub(super) fn live_sync_settings_page(&mut self, ui: &mut Ui<'_>, title: &str, subtitle: &str) {
        let p = self.palette;
        let tx = self.live.as_ref().map(|l| l.tx.clone());
        let reduce_motion = self.reduce_motion();
        let allow_escape = !self.palette_open
            && !self.remote_sheet_open
            && !self.models_ui.key_sheets.has_open_sheet();
        let mut state: SyncPageState =
            ui.local_mut(SYNC_PAGE_STATE_KEY, SyncPageState::default, std::mem::take);
        let had_sync_open = state.sheets.any_open();
        let had_peer_open = state.peer_sheet.open;

        ui.column().fill().overflow_hidden().children(|ui| {
            padded_page(ui).gap(16.0).children(|ui| {
                page_header_bar(ui, &p, title, Some(subtitle), |_| {});
                scroll_column(ui).gap(16.0).children(|ui| {
                    self.settings_sync_card(ui, &mut state.sheets, &mut state.reveal_generated_key);
                    self.settings_federation_card(ui, &mut state.peer_sheet);
                });
            });

            if !had_sync_open && state.sheets.any_open() {
                state.peer_sheet.open = false;
            } else if !had_peer_open && state.peer_sheet.open {
                state.sheets.close_all();
            }

            render_sync_sheets(
                ui,
                &p,
                &mut state.sheets,
                SyncDrawerCtx {
                    tx: tx.as_ref(),
                    reduce_motion,
                    allow_escape,
                },
            );
            render_peer_sheet(
                ui,
                &p,
                &mut state.peer_sheet,
                tx.as_ref(),
                reduce_motion,
                allow_escape,
            );
        });

        ui.local_mut(SYNC_PAGE_STATE_KEY, SyncPageState::default, |slot| {
            *slot = state;
        });
    }

    fn settings_sync_card(
        &mut self,
        ui: &mut Ui<'_>,
        sheets: &mut SyncSheetsState,
        reveal_key: &mut bool,
    ) {
        let p = self.palette;
        let hide = self.hide_accounts();
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let sync = live.sync.clone().unwrap_or_default();
        let generated_key = live.generated_sync_key.clone();
        let rules_status_label =
            if live.global_rules.exists && !live.global_rules.content.trim().is_empty() {
                format!("已编写 · {}", format_bytes(live.global_rules.bytes as u64))
            } else if live.global_rules.exists {
                "空文件".to_string()
            } else {
                "尚未创建".to_string()
            };

        let mut open_config_sheet: Option<(SyncConfigDto, bool)> = None;
        let mut open_snapshot_sheet = false;
        let mut open_conflict_item: Option<SyncConflictItem> = None;
        let mut update_cfg: Option<SyncConfigDto> = None;
        let mut copy_phrase: Option<String> = None;
        let mut clear_generated_key = false;
        let mut goto_agents_md = false;
        let mut goto_plugins = false;
        let mut goto_sync_plugin = false;
        let mut goto_agents = false;
        let mut sync_cmd: Option<Command> = None;

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            // Card header
            let plugin_ready = sync.git_available;
            let plugin_desc = if plugin_ready {
                sync.sync_plugin_name
                    .clone()
                    .or_else(|| sync.git_version.clone())
                    .unwrap_or_else(|| "同步插件已就绪".into())
            } else {
                "未安装同步插件".into()
            };
            section_heading(
                ui,
                &p,
                IconName::GitBranch,
                "多设备配置同步（私有仓库插件）",
                |ui| {
                    status_pill(
                        ui,
                        &p,
                        if plugin_ready {
                            Status::Ok
                        } else {
                            Status::Warn
                        },
                        &plugin_desc,
                    );
                    if ui
                        .button(if sync.config.remote_url.is_empty() {
                            "绑定仓库"
                        } else {
                            "仓库设置"
                        })
                        .outline()
                        .clicked()
                    {
                        open_config_sheet = Some((sync.config.clone(), false));
                    }
                },
            );

            if !plugin_ready {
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
                        ui.column().w_fill().min_w(220.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.warn,
                                "远程备份与同步已迁移至插件，零系统 Git / Windows DLL 依赖。请前往「插件管理 → 实用工具」安装并启用同步插件（离线导入 / 导出不受影响）。",
                            )
                            .w_fill();
                        });
                        if ui.button("前往安装插件").outline().clicked() {
                            goto_sync_plugin = true;
                        }
                    });
            }

            // Summary rows
            self.render_sync_summary_rows(ui, &sync, hide);

            // Delta box
            if !sync.remote_ahead.is_empty() || !sync.local_ahead.is_empty() {
                self.render_sync_delta_box(ui, &sync);
            }

            // Toggle: enable multi-device sync
            hairline_h(ui, &p);
            let mut enabled = sync.enabled;
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    label(ui, type_scale::BODY, p.text_primary, "启用多设备同步");
                    if ui.switch(&mut enabled, "").changed() {
                        let mut next = sync.config.clone();
                        next.enabled = enabled;
                        update_cfg = Some(next);
                    }
                });

            // Toggle: auto two-way sync (15-min interval)
            hairline_h(ui, &p);
            let mut auto_sync = sync.config.auto_sync;
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "后台自动双向同步");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "按周期（默认 15 分钟）自动拉取与推送无冲突配置；未解锁恢复口令时自动跳过密钥",
                        );
                    });
                    if ui.switch(&mut auto_sync, "").changed() {
                        let mut next = sync.config.clone();
                        next.auto_sync = auto_sync;
                        update_cfg = Some(next);
                    }
                });

            // Conflict policy row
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
                        label(ui, type_scale::BODY, p.text_primary, "冲突处理策略");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "同一文件两边同时改写时自动保留较新版本，或暂停等待手工裁决",
                        );
                    });
                    ui.row().items_center().gap(6.0).children(|ui| {
                        let latest_btn = ui.button("较新优先");
                        let latest_clicked = if !is_manual {
                            latest_btn.primary().clicked()
                        } else {
                            latest_btn.outline().clicked()
                        };
                        if latest_clicked {
                            let mut next = sync.config.clone();
                            next.conflict_policy = SyncConflictPolicy::LatestWins;
                            update_cfg = Some(next);
                        }
                        let manual_btn = ui.button("手动裁决");
                        let manual_clicked = if is_manual {
                            manual_btn.primary().clicked()
                        } else {
                            manual_btn.outline().clicked()
                        };
                        if manual_clicked {
                            let mut next = sync.config.clone();
                            next.conflict_policy = SyncConflictPolicy::Manual;
                            update_cfg = Some(next);
                        }
                    });
                });

            // Toggle: AGENTS.md global rules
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
                                "同步全局指令规则（AGENTS.md）",
                            );
                            label(ui, type_scale::SUB, p.text_tertiary, &rules_status_label);
                        });
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "拉取后会先提示确认变更，再写入本机 AI 工具配置",
                        );
                    });
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui.button("去编辑").ghost().clicked() {
                            goto_agents_md = true;
                        }
                        if ui.switch(&mut sync_agents_md, "").changed() {
                            let mut next = sync.config.clone();
                            next.sync_agents_md = sync_agents_md;
                            update_cfg = Some(next);
                        }
                    });
                });

            // Toggle: desktop prefs
            hairline_h(ui, &p);
            let mut sync_prefs = sync.config.sync_desktop_prefs;
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "同步外观与界面偏好");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "同步主题、强调色与缩放设置，自动忽略各台电脑不同的窗口尺寸与位置",
                        );
                    });
                    if ui.switch(&mut sync_prefs, "").changed() {
                        let mut next = sync.config.clone();
                        next.sync_desktop_prefs = sync_prefs;
                        update_cfg = Some(next);
                    }
                });

            // Toggle: remote servers & desktop-nodes.json keys
            hairline_h(ui, &p);
            let mut sync_peers = sync.config.sync_peers_template;
            let peers_desc = if sync.config.sync_secrets {
                "同步远程服务器地址、备注，并通过加密信封一并同步 .zenpie/data/desktop-nodes.json 中的管理密钥与调用密钥"
            } else {
                "当前仅同步服务器地址与备注；开启下方「加密同步密钥」后将一并同步远程服务器管理密钥与调用密钥"
            };
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().gap(2.0).children(|ui| {
                        label(
                            ui,
                            type_scale::BODY,
                            p.text_primary,
                            "同步远程服务器列表与连接密钥",
                        );
                        label(ui, type_scale::SUB, p.text_secondary, peers_desc);
                    });
                    if ui.switch(&mut sync_peers, "").changed() {
                        let mut next = sync.config.clone();
                        next.sync_peers_template = sync_peers;
                        update_cfg = Some(next);
                    }
                });

            // Toggle: E2EE secrets sync + recovery passphrase controls
            hairline_h(ui, &p);
            let mut sync_secrets = sync.config.sync_secrets;
            let fp_desc = if sync.config.sync_secrets {
                match &sync.config.sync_key_fingerprint {
                    Some(fp) => format!(
                        "已开启密钥同步（指纹 {} · 务必使用私有仓库；本机密钥均存于 .zenpie/data/）",
                        mask_account(fp, hide)
                    ),
                    None => "已开启密钥同步，但尚未设置同步恢复口令（请先生成或填写；将保存于 .zenpie/data/sync.key）".into(),
                }
            } else {
                "默认关闭，不会向仓库上传任何密钥；开启前请确认同步仓库为私有仓库".into()
            };
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(220.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "端到端加密同步密钥");
                        label(ui, type_scale::SUB, p.text_secondary, &fp_desc);
                    });
                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        if ui.button("填写恢复口令").ghost().clicked() {
                            open_config_sheet = Some((sync.config.clone(), true));
                        }
                        if ui.button("生成恢复口令").outline().clicked() {
                            let mut next = sync.config.clone();
                            next.sync_secrets = true;
                            next.generate_sync_key = true;
                            update_cfg = Some(next);
                        }
                        if ui.switch(&mut sync_secrets, "").changed() {
                            let mut next = sync.config.clone();
                            next.sync_secrets = sync_secrets;
                            update_cfg = Some(next);
                        }
                    });
                });

            // One-time generated recovery passphrase banner
            if let Some(phrase) = &generated_key {
                let shown = if *reveal_key && !hide {
                    phrase.clone()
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
                                "一次性同步恢复口令（请妥善保存，其他电脑填写后才可解密同步的密钥）：",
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
                                copy_phrase = Some(phrase.clone());
                            }
                            if ui.button("我已保存").ghost().clicked() {
                                clear_generated_key = true;
                                *reveal_key = false;
                            }
                        });
                    });
            }

            // Pending install plugins warning
            if !sync.pending_install_plugins.is_empty() {
                ui.row()
                    .w_fill()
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
                            goto_plugins = true;
                        }
                    });
            }

            // Pending sync agents warning
            if !sync.pending_sync_agents.is_empty() {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.warn,
                            format!(
                                "规则或配置已更新，受影响的 AI 工具（{}）待确认同步，请前往预览变更后应用。",
                                sync.pending_sync_agents.join("、")
                            ),
                        )
                        .w_fill();
                        if ui.button("前往 AI 工具").ghost().clicked() {
                            goto_agents = true;
                        }
                    });
            }

            // Conflicts resolution section
            if !sync.conflicts.is_empty() {
                let (resolve_cmd, inspect_item) =
                    self.render_sync_conflicts_box(ui, &sync.conflicts);
                if let Some(cmd) = resolve_cmd {
                    sync_cmd = Some(cmd);
                }
                if let Some(item) = inspect_item {
                    open_conflict_item = Some(item);
                }
            }

            // Bottom action buttons row
            ui.row()
                .w_fill()
                .pt(6.0)
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .children(|ui| {
                    if ui
                        .button("检查仓库更新")
                        .outline()
                        .disabled(!plugin_ready)
                        .clicked()
                    {
                        sync_cmd = Some(Command::SyncFetch);
                    }
                    if ui
                        .button("预览拉取")
                        .outline()
                        .disabled(!plugin_ready)
                        .clicked()
                    {
                        sync_cmd = Some(Command::SyncPull { apply: false });
                    }
                    if ui
                        .button("拉取并应用")
                        .outline()
                        .disabled(!plugin_ready)
                        .clicked()
                    {
                        sync_cmd = Some(Command::SyncPull { apply: true });
                    }
                    if ui
                        .button("推送本机变更")
                        .primary()
                        .disabled(!plugin_ready)
                        .clicked()
                    {
                        sync_cmd = Some(Command::SyncPush { message: None });
                    }
                    if ui
                        .button("离线导入 / 导出")
                        .icon(IconName::FileText)
                        .ghost()
                        .clicked()
                    {
                        open_snapshot_sheet = true;
                    }
                });
        });

        if let Some((cfg, focus_key)) = open_config_sheet {
            sheets.open_config(ui, cfg, focus_key);
        }
        if open_snapshot_sheet {
            sheets.open_snapshot(ui);
        }
        if let Some(item) = open_conflict_item {
            sheets.open_conflict(ui, item);
        }
        if let Some(cfg) = update_cfg
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::SyncUpdateConfig(cfg));
        }
        if let Some(phrase) = copy_phrase {
            ui.copy_text(&phrase);
            if let Some(live) = &mut self.live {
                live.message = Some("已复制同步恢复口令到剪贴板".into());
            }
            self.push_toast("已复制同步恢复口令到剪贴板", false);
        }
        if clear_generated_key && let Some(live) = &mut self.live {
            live.generated_sync_key = None;
        }
        if goto_agents_md {
            self.goto(PageId::GlobalRules);
        } else if goto_sync_plugin {
            self.open_plugins(PluginSection::Marketplace, PluginCategory::Tools);
        } else if goto_plugins {
            self.open_plugins(PluginSection::Marketplace, PluginCategory::All);
        } else if goto_agents {
            self.goto(PageId::Agents);
        }
        if let Some(cmd) = sync_cmd
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(cmd);
        }
    }

    fn render_sync_summary_rows(&self, ui: &mut Ui<'_>, sync: &SyncStatus, hide: bool) {
        let p = self.palette;
        let remote_desc = if sync.config.remote_url.is_empty() {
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
            "Token 已保存"
        } else {
            "未填写 Token"
        };
        let device_desc = if sync.config.device_name.trim().is_empty() {
            "自动使用本机名称".into()
        } else {
            mask_account(&sync.config.device_name, hide)
        };
        let auto_fetch_desc = if sync.config.auto_fetch_interval_mins == 0 {
            "手动触发".to_string()
        } else if sync.config.auto_sync {
            format!(
                "每 {} 分钟自动双向同步",
                sync.config.auto_fetch_interval_mins
            )
        } else {
            format!("每 {} 分钟只读检查", sync.config.auto_fetch_interval_mins)
        };
        let conflict_desc = match sync.config.conflict_policy {
            SyncConflictPolicy::Manual => "手动裁决",
            _ => "较新优先",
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
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "GitHub 私有仓库与分支",
                    );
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
                        "电脑名称 · 凭据 · 检查频率",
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
                    label(ui, type_scale::SUB, p.text_secondary, "同步状态");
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
                        subtle_pill(ui, &p, format!("仓库待拉取（{}）", sync.remote_ahead.len()));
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
                        subtle_pill(ui, &p, format!("本机待推送（{}）", sync.local_ahead.len()));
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

    fn render_sync_conflicts_box(
        &self,
        ui: &mut Ui<'_>,
        conflicts: &[SyncConflictItem],
    ) -> (Option<Command>, Option<SyncConflictItem>) {
        let p = self.palette;
        let mut resolve_cmd: Option<Command> = None;
        let mut inspect_item: Option<SyncConflictItem> = None;

        ui.column()
            .w_fill()
            .p(14.0)
            .gap(10.0)
            .rounded(size::CARD_RADIUS)
            .bg(c_alpha(p.error, if p.is_dark() { 0.12 } else { 0.06 }))
            .children(|ui| {
                label(
                    ui,
                    type_scale::BODY,
                    p.error,
                    format!(
                        "检测到 {} 处配置冲突（已暂停写入，请选择保留哪一版）：",
                        conflicts.len()
                    ),
                );

                for citem in conflicts {
                    let local_snip = truncate_preview(&citem.local_preview, 6, 320);
                    let remote_snip = truncate_preview(&citem.remote_preview, 6, 320);

                    hairline_h(ui, &p);
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .children(|ui| {
                                ui.column().w_fill().min_w(180.0).gap(2.0).children(|ui| {
                                    mono_text(ui, p.text_primary, &citem.path).w_fill();
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!(
                                            "本机版本 {} · 远程版本 {}",
                                            citem
                                                .local_hash
                                                .as_deref()
                                                .map_or("—", |h| &h[..h.floor_char_boundary(8)]),
                                            citem
                                                .remote_hash
                                                .as_deref()
                                                .map_or("—", |h| &h[..h.floor_char_boundary(8)]),
                                        ),
                                    );
                                });
                                ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                                    if ui.button("完整对比").ghost().clicked() {
                                        inspect_item = Some(citem.clone());
                                    }
                                    if ui.button("保留本机版本").outline().clicked() {
                                        resolve_cmd = Some(Command::SyncResolve {
                                            path: citem.path.clone(),
                                            choice: SyncResolutionChoice::KeepLocal,
                                        });
                                    }
                                    if ui.button("使用远程版本").outline().clicked() {
                                        resolve_cmd = Some(Command::SyncResolve {
                                            path: citem.path.clone(),
                                            choice: SyncResolutionChoice::AcceptRemote,
                                        });
                                    }
                                });
                            });

                        if !local_snip.is_empty() || !remote_snip.is_empty() {
                            ui.row().w_fill().gap(8.0).children(|ui| {
                                ui.column()
                                    .w_fill()
                                    .min_w(0.0)
                                    .p(8.0)
                                    .gap(3.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .bg(c(p.surface_container_high))
                                    .children(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            "本机版本内容",
                                        );
                                        mono_text(
                                            ui,
                                            p.text_primary,
                                            if local_snip.is_empty() {
                                                "（本机版本已删除或为空）"
                                            } else {
                                                local_snip.as_str()
                                            },
                                        )
                                        .w_fill();
                                    });
                                ui.column()
                                    .w_fill()
                                    .min_w(0.0)
                                    .p(8.0)
                                    .gap(3.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .bg(c(p.surface_container_high))
                                    .children(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            "远程版本内容",
                                        );
                                        mono_text(
                                            ui,
                                            p.text_primary,
                                            if remote_snip.is_empty() {
                                                "（远程版本已删除或为空）"
                                            } else {
                                                remote_snip.as_str()
                                            },
                                        )
                                        .w_fill();
                                    });
                            });
                        }
                    });
                }
            });

        (resolve_cmd, inspect_item)
    }
}
