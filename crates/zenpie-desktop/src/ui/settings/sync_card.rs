use gpui_kit::component::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{SyncConflictItem, SyncConflictPolicy, SyncResolutionChoice, SyncStatus};

use super::sheets_sync::{open_sync_config_sheet, open_sync_snapshot_sheet};
use super::{truncate_preview, truncating_mono_chip};
use crate::session::Command;
use crate::ui::components::{
    c, mask_account, mono, mono_chip, section_heading, status_pill, subtle_pill, text,
    tonal_section,
};
use crate::ui::state::{LiveMatrix, format_bytes, format_synced_ago};
use crate::ui::*;

impl ShellView {
    #[inline(never)]
    pub(super) fn settings_sync_card(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let sync = live.sync.clone().unwrap_or_default();
        let header_right = self.settings_sync_header_right(&sync, live.tx.clone(), cx);

        let mut card = tonal_section(p).p(px(20.)).gap(px(12.));
        card = card.child(section_heading(
            p,
            IconName::Github,
            "多设备配置同步（私有 Git 仓库）",
            Some(header_right),
        ));
        card = card.child(self.settings_sync_summary_rows(&sync, cx));
        if !sync.remote_ahead.is_empty() || !sync.local_ahead.is_empty() {
            card = card.child(self.settings_sync_delta_box(&sync, cx));
        }
        card = card.child(self.settings_sync_toggle_enable_row(&sync, cx));
        card = card.child(self.settings_sync_toggle_auto_sync_row(&sync, cx));
        card = card.child(self.settings_sync_conflict_policy_row(&sync, cx));
        card = card.child(self.settings_sync_toggle_agents_md_row(live, &sync, cx));
        card = card.child(self.settings_sync_toggle_prefs_row(&sync, cx));
        card = card.child(self.settings_sync_toggle_peers_row(&sync, cx));
        card = card.child(self.settings_sync_toggle_secrets_row(&sync, live.tx.clone(), cx));
        if let Some(phrase) = &live.generated_sync_key {
            card = card.child(self.settings_sync_key_banner(phrase, cx));
        }
        if !sync.pending_install_plugins.is_empty() {
            card = card
                .child(self.settings_sync_pending_plugins_row(&sync.pending_install_plugins, cx));
        }
        if !sync.pending_sync_agents.is_empty() {
            card = card.child(self.settings_sync_pending_agents_row(&sync.pending_sync_agents, cx));
        }
        if !sync.conflicts.is_empty() {
            card = card.child(self.settings_sync_conflicts_box(&sync.conflicts, cx));
        }
        card = card.child(self.settings_sync_actions_row(live.tx.clone(), cx));
        card.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_header_right(
        &self,
        sync: &SyncStatus,
        tx_for_sheet: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let git_desc = if sync.git_available {
            sync.git_version
                .clone()
                .unwrap_or_else(|| "Git 已就绪".into())
        } else {
            "未安装 Git".into()
        };
        let cfg_for_sheet = sync.config.clone();
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(status_pill(
                p,
                if sync.git_available {
                    Status::Ok
                } else {
                    Status::Warn
                },
                git_desc,
            ))
            .child(
                Button::new("sync-open-config")
                    .label(if sync.config.remote_url.is_empty() {
                        "绑定仓库"
                    } else {
                        "仓库设置"
                    })
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_sync_config_sheet(
                            window,
                            cx,
                            tx_for_sheet.clone(),
                            cfg_for_sheet.clone(),
                            false,
                        );
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_summary_rows(&self, sync: &SyncStatus, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let hide = self.hide_accounts();
        let remote_desc = if sync.config.remote_url.is_empty() {
            "尚未绑定私有仓库".into()
        } else {
            format!(
                "{} ({})",
                mask_account(&sync.config.remote_url, hide),
                sync.config.branch
            )
        };
        let device_desc = if sync.config.device_name.trim().is_empty() {
            "自动使用本机名称".into()
        } else {
            mask_account(&sync.config.device_name, hide)
        };
        let proxy_desc = match sync.config.proxy.trim() {
            "" | "inherit" => "跟随全局网络设置".to_string(),
            "direct" => "直连网络".to_string(),
            other => mask_account(other, hide),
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
            SyncConflictPolicy::LatestWins | _ => "较新优先",
        };

        div()
            .pt(px(12.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        text(type_scale::SUB, p.text_secondary, "私有仓库与分支")
                            .flex_none()
                            .whitespace_nowrap(),
                    )
                    .child(truncating_mono_chip(p, remote_desc, cx)),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "电脑名称 · 网络 · 检查频率",
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "{device_desc} · {proxy_desc} · {auto_fetch_desc} · {conflict_desc}"
                        ),
                    )),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(text(type_scale::SUB, p.text_secondary, "同步状态"))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "{} · 待拉取 {} · 待推送 {} · 冲突 {}",
                            format_synced_ago(sync.last_synced_at),
                            sync.remote_ahead.len(),
                            sync.local_ahead.len(),
                            sync.conflicts.len()
                        ),
                    )),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_delta_box(&self, sync: &SyncStatus, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let mut delta_box = div()
            .p(px(12.))
            .rounded(px(10.))
            .bg(c(p.surface_container_high()))
            .flex()
            .flex_col()
            .gap(px(6.));
        if !sync.remote_ahead.is_empty() {
            let mut chips = div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .items_center()
                .child(subtle_pill(
                    p,
                    format!("仓库待拉取（{}）", sync.remote_ahead.len()),
                ));
            for path in sync.remote_ahead.iter().take(12) {
                chips = chips.child(mono_chip(p, path.clone(), cx));
            }
            if sync.remote_ahead.len() > 12 {
                chips = chips.child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("… 共 {} 项", sync.remote_ahead.len()),
                ));
            }
            delta_box = delta_box.child(chips);
        }
        if !sync.local_ahead.is_empty() {
            let mut chips = div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .items_center()
                .child(subtle_pill(
                    p,
                    format!("本机待推送（{}）", sync.local_ahead.len()),
                ));
            for path in sync.local_ahead.iter().take(12) {
                chips = chips.child(mono_chip(p, path.clone(), cx));
            }
            if sync.local_ahead.len() > 12 {
                chips = chips.child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("… 共 {} 项", sync.local_ahead.len()),
                ));
            }
            delta_box = delta_box.child(chips);
        }
        delta_box.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_enable_row(
        &self,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_toggle = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(text(type_scale::BODY, p.text_primary, "启用多设备同步"))
            .child(
                Switch::new("settings-sync-enabled")
                    .checked(sync.enabled)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            let mut next = cfg_for_toggle.clone();
                            next.enabled = *checked;
                            let _ = live.tx.send(Command::SyncUpdateConfig(next));
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_auto_sync_row(
        &self,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_toggle = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::BODY, p.text_primary, "后台自动双向同步"))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "按周期自动拉取与推送无冲突配置；未解锁恢复口令时自动跳过密钥",
                    )),
            )
            .child(
                Switch::new("settings-sync-auto-sync")
                    .checked(sync.config.auto_sync)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            let mut next = cfg_for_toggle.clone();
                            next.auto_sync = *checked;
                            let _ = live.tx.send(Command::SyncUpdateConfig(next));
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_conflict_policy_row(
        &self,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let is_manual = matches!(sync.config.conflict_policy, SyncConflictPolicy::Manual);
        let cfg_latest = sync.config.clone();
        let cfg_manual = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::BODY, p.text_primary, "冲突处理策略"))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "同一文件两边同时改写时自动保留较新版本，或暂停等待手工裁决",
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new("settings-sync-policy-latest")
                            .label("较新优先")
                            .compact()
                            .when(!is_manual, |b| b.primary())
                            .when(is_manual, |b| b.outline())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = cfg_latest.clone();
                                    next.conflict_policy = SyncConflictPolicy::LatestWins;
                                    let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("settings-sync-policy-manual")
                            .label("手动裁决")
                            .compact()
                            .when(is_manual, |b| b.primary())
                            .when(!is_manual, |b| b.outline())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = cfg_manual.clone();
                                    next.conflict_policy = SyncConflictPolicy::Manual;
                                    let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_agents_md_row(
        &self,
        live: &LiveMatrix,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_agents_md = sync.config.clone();
        let rules_status_label =
            if live.global_rules.exists && !live.global_rules.content.trim().is_empty() {
                format!("已编写 · {}", format_bytes(live.global_rules.bytes as u64))
            } else if live.global_rules.exists {
                "空文件".to_string()
            } else {
                "尚未创建".to_string()
            };
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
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
                            .gap(px(8.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "同步全局指令规则（AGENTS.md）",
                            ))
                            .child(text(type_scale::SUB, p.text_tertiary(), rules_status_label)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "拉取后会先提示确认变更，再写入本机 AI 工具配置",
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("sync-goto-agents-md")
                            .label("去编辑")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.goto(PageId::Agents);
                                this.open_global_rules_editor(window, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("settings-sync-agents-md")
                            .checked(sync.config.sync_agents_md)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = cfg_for_agents_md.clone();
                                    next.sync_agents_md = *checked;
                                    let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_prefs_row(
        &self,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_prefs = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::BODY, p.text_primary, "同步外观与界面偏好"))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "同步主题、强调色与缩放设置，自动忽略各台电脑不同的窗口尺寸与位置",
                    )),
            )
            .child(
                Switch::new("settings-sync-desktop-prefs")
                    .checked(sync.config.sync_desktop_prefs)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            let mut next = cfg_for_prefs.clone();
                            next.sync_desktop_prefs = *checked;
                            let _ = live.tx.send(Command::SyncUpdateConfig(next));
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_peers_row(
        &self,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_peers = sync.config.clone();
        let peers_desc = if sync.config.sync_secrets {
            "同步远程服务器地址、备注，并通过端到端加密一并同步管理密钥与调用密钥"
        } else {
            "当前仅同步服务器地址与备注；开启下方「端到端加密同步密钥」后将一并加密同步服务器密钥"
        };
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(
                        type_scale::BODY,
                        p.text_primary,
                        "同步远程服务器列表与连接密钥",
                    ))
                    .child(text(type_scale::SUB, p.text_secondary, peers_desc)),
            )
            .child(
                Switch::new("settings-sync-peers-template")
                    .checked(sync.config.sync_peers_template)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            let mut next = cfg_for_peers.clone();
                            next.sync_peers_template = *checked;
                            let _ = live.tx.send(Command::SyncUpdateConfig(next));
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_secrets_row(
        &self,
        sync: &SyncStatus,
        tx_for_key_sheet: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let hide = self.hide_accounts();
        let fp_desc = if sync.config.sync_secrets {
            match &sync.config.sync_key_fingerprint {
                Some(fp) => format!("已开启端到端加密（指纹 {}）", mask_account(fp, hide)),
                None => "已开启加密同步，但尚未设置同步恢复口令（请先生成或填写）".into(),
            }
        } else {
            "默认关闭，不会向仓库上传任何加密密钥".into()
        };
        let cfg_for_key_sheet = sync.config.clone();
        let cfg_for_gen_key = sync.config.clone();
        let cfg_for_secrets = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::BODY, p.text_primary, "端到端加密同步密钥"))
                    .child(text(type_scale::SUB, p.text_secondary, fp_desc)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("sync-import-key")
                            .label("填写恢复口令")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |_, _, window, cx| {
                                open_sync_config_sheet(
                                    window,
                                    cx,
                                    tx_for_key_sheet.clone(),
                                    cfg_for_key_sheet.clone(),
                                    true,
                                );
                            })),
                    )
                    .child(
                        Button::new("sync-gen-key")
                            .label("生成恢复口令")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = cfg_for_gen_key.clone();
                                    next.sync_secrets = true;
                                    next.generate_sync_key = true;
                                    let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("settings-sync-secrets")
                            .checked(sync.config.sync_secrets)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = cfg_for_secrets.clone();
                                    next.sync_secrets = *checked;
                                    let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_key_banner(&self, phrase: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let phrase_copy = phrase.to_string();
        let shown = mask_account(phrase, self.hide_accounts());
        div()
            .p(px(12.))
            .rounded(px(10.))
            .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(
                        type_scale::SUB,
                        p.warn,
                        "一次性同步恢复口令（请妥善保存，其他电脑填写后才可解密同步的密钥）：",
                    ))
                    .child(mono(p.text_primary, shown, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new("sync-copy-key")
                            .label("复制")
                            .icon(IconName::Copy)
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    phrase_copy.clone(),
                                ));
                                if let Some(live) = &mut this.live {
                                    live.message = Some("已复制同步恢复口令到剪贴板".into());
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("sync-hide-key")
                            .label("我已保存")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.generated_sync_key = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_pending_plugins_row(
        &self,
        plugins: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        div()
            .flex()
            .justify_between()
            .items_center()
            .gap(px(10.))
            .child(text(
                type_scale::SUB,
                p.warn,
                format!(
                    "同步发现 {} 个待安装插件（{}），请在「插件管理」中确认权限后启用。",
                    plugins.len(),
                    plugins.join("、")
                ),
            ))
            .child(
                Button::new("sync-goto-plugins")
                    .label("前往插件管理")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_plugins(PluginSection::Marketplace, PluginCategory::All, cx);
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_pending_agents_row(
        &self,
        agents: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        div()
            .flex()
            .justify_between()
            .items_center()
            .gap(px(10.))
            .child(text(
                type_scale::SUB,
                p.warn,
                format!(
                    "规则或配置已更新，受影响的 AI 工具（{}）待确认同步，请前往预览变更后应用。",
                    agents.join("、")
                ),
            ))
            .child(
                Button::new("sync-goto-agents")
                    .label("前往 AI 工具")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.goto(PageId::Agents);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_conflicts_box(
        &self,
        conflicts: &[SyncConflictItem],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let mut conflicts_box = div()
            .p(px(14.))
            .rounded(px(10.))
            .bg(c(p.error).opacity(if p.is_dark() { 0.12 } else { 0.06 }))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(text(
                type_scale::BODY,
                p.error,
                format!(
                    "检测到 {} 处配置冲突（已暂停写入，请选择保留哪一版）：",
                    conflicts.len()
                ),
            ));
        for citem in conflicts {
            conflicts_box = conflicts_box.child(self.settings_sync_conflict_item(citem, cx));
        }
        conflicts_box.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_conflict_item(
        &self,
        citem: &SyncConflictItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let p_keep = citem.path.clone();
        let p_accept = citem.path.clone();
        let local_snip = truncate_preview(&citem.local_preview, 6, 320);
        let remote_snip = truncate_preview(&citem.remote_preview, 6, 320);
        let mut item_box = div()
            .pt(px(8.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .flex_col()
            .gap(px(6.));
        item_box = item_box.child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(mono(p.text_primary, citem.path.clone(), cx))
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!(
                                "本机版本 {} · 远程版本 {}",
                                citem
                                    .local_hash
                                    .as_deref()
                                    .map_or("—", |h| &h[..h.len().min(8)]),
                                citem
                                    .remote_hash
                                    .as_deref()
                                    .map_or("—", |h| &h[..h.len().min(8)]),
                            ),
                        )),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            Button::new(SharedString::from(format!("sync-keep-{}", citem.path)))
                                .label("保留本机版本")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::SyncResolve {
                                            path: p_keep.clone(),
                                            choice: SyncResolutionChoice::KeepLocal,
                                        });
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("sync-accept-{}", citem.path)))
                                .label("使用远程版本")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::SyncResolve {
                                            path: p_accept.clone(),
                                            choice: SyncResolutionChoice::AcceptRemote,
                                        });
                                    }
                                    cx.notify();
                                })),
                        ),
                ),
        );
        if !local_snip.is_empty() || !remote_snip.is_empty() {
            item_box = item_box.child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .p(px(8.))
                            .rounded(px(8.))
                            .bg(c(p.surface_container_high()))
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(text(type_scale::SUB, p.text_secondary, "本机版本内容"))
                            .child(mono(
                                p.text_primary,
                                if local_snip.is_empty() {
                                    "（本机版本已删除或为空）".to_string()
                                } else {
                                    local_snip
                                },
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .p(px(8.))
                            .rounded(px(8.))
                            .bg(c(p.surface_container_high()))
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(text(type_scale::SUB, p.text_secondary, "远程版本内容"))
                            .child(mono(
                                p.text_primary,
                                if remote_snip.is_empty() {
                                    "（远程版本已删除或为空）".to_string()
                                } else {
                                    remote_snip
                                },
                                cx,
                            )),
                    ),
            );
        }
        item_box.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_actions_row(
        &self,
        tx_for_snapshot: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .pt(px(6.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                Button::new("sync-fetch")
                    .label("检查仓库更新")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncFetch);
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sync-pull-preview")
                    .label("预览拉取")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncPull { apply: false });
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sync-pull-apply")
                    .label("拉取并应用")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncPull { apply: true });
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sync-push")
                    .label("推送本机变更")
                    .primary()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncPush { message: None });
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sync-offline-snapshot")
                    .label("离线导入 / 导出")
                    .icon(IconName::FileText)
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_sync_snapshot_sheet(window, cx, tx_for_snapshot.clone());
                    })),
            )
            .into_any_element()
    }
}
