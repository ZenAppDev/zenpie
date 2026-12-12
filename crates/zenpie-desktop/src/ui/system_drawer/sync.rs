//! 系统抽屉分区 3：跨设备同步（`SystemSection::Sync`）。

use gpui_kit::component::input::Textarea;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _,
    div,
};
use zenpie_api::{SyncConfigDto, SyncResolutionChoice};

use super::SystemDrawerView;
use super::helpers::{field_label, kv_row, section_heading};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    OverflowTooltipText, SectionLabel, SettingRow, StatusTone, ZpButton, ZpCheckbox, ZpInput,
    smart_truncate_path, truncate_sha_safe,
};

impl SystemDrawerView {
    fn current_sync_form_key(
        &self,
        cx: &App,
    ) -> Option<(String, String, String, bool, bool, bool, bool)> {
        let inputs = self.inputs.as_ref()?;
        let cfg = &self.store.read(cx).model().sync_status().config;
        let remote = inputs.sync_remote_url.read(cx).value().trim().to_string();
        let branch_raw = inputs.sync_branch.read(cx).value().trim().to_string();
        let branch = if branch_raw.is_empty() {
            "main".to_string()
        } else {
            branch_raw
        };
        let device = inputs.sync_device_name.read(cx).value().trim().to_string();
        let enabled = self.sync_enabled_draft.unwrap_or(cfg.enabled);
        let prefs = self.sync_prefs_draft.unwrap_or(cfg.sync_desktop_prefs);
        let agents = self.sync_agents_md_draft.unwrap_or(cfg.sync_agents_md);
        let secrets = self.sync_secrets_draft.unwrap_or(cfg.sync_secrets);
        Some((remote, branch, device, enabled, prefs, agents, secrets))
    }

    pub(super) fn refresh_sync_dirty(&mut self, cx: &App) {
        if let Some(cur) = self.current_sync_form_key(cx) {
            self.sync_dirty = self.sync_synced_key.as_ref() != Some(&cur);
        }
    }

    /// 把同步配置表单写回网关。成功后清除未生效标记。
    pub(super) fn commit_sync_config(&mut self, cx: &mut Context<Self>) {
        let Some(inp) = self.inputs.as_ref() else {
            return;
        };
        let base_cfg = self.store.read(cx).model().sync_status().config.clone();
        let mut next: SyncConfigDto = base_cfg.clone();
        next.enabled = self.sync_enabled_draft.unwrap_or(base_cfg.enabled);
        next.remote_url = inp.sync_remote_url.read(cx).value().to_string();
        next.branch = inp.sync_branch.read(cx).value().to_string();
        next.device_name = inp.sync_device_name.read(cx).value().to_string();
        next.sync_desktop_prefs = self.sync_prefs_draft.unwrap_or(base_cfg.sync_desktop_prefs);
        next.sync_agents_md = self.sync_agents_md_draft.unwrap_or(base_cfg.sync_agents_md);
        next.sync_secrets = self.sync_secrets_draft.unwrap_or(base_cfg.sync_secrets);
        match self
            .store
            .update(cx, |s, cx| s.save_sync_config_flow(next, cx))
        {
            Ok(_) => {
                self.sync_synced_key = self.current_sync_form_key(cx);
                self.sync_dirty = false;
                self.sync_save_error = None;
            }
            Err(err) => {
                self.sync_save_error = Some(err);
                self.refresh_sync_dirty(cx);
            }
        }
        cx.notify();
    }

    /// 同步分区：冲突置顶；其下是 40px 设置行（开关即时生效，输入框回车或失焦生效），
    /// 「立即同步」的结果写在同一行的状态位；Git 信息、SSH 公钥与配置快照收进默认收起的「高级」。
    pub(super) fn render_sync_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();
        let sync = model.sync_status().clone();
        let ssh_pubkey = model.generated_sync_key().map(ToString::to_string);
        let exported_snapshot = model.sync_snapshot_export().map(ToString::to_string);
        let import_status = model.sync_snapshot_import_status().cloned();

        let git_text = if sync.git_available {
            sync.git_version
                .clone()
                .unwrap_or_else(|| "可用".to_string())
        } else {
            "未检测到系统 git".to_string()
        };
        let last_commit = sync
            .last_synced_commit
            .as_deref()
            .map(truncate_sha_safe)
            .unwrap_or_else(|| "尚未同步".to_string());

        let sync_enabled = self.sync_enabled_draft.unwrap_or(sync.config.enabled);
        let sync_prefs = self
            .sync_prefs_draft
            .unwrap_or(sync.config.sync_desktop_prefs);
        let sync_agents = self
            .sync_agents_md_draft
            .unwrap_or(sync.config.sync_agents_md);
        let sync_secrets = self.sync_secrets_draft.unwrap_or(sync.config.sync_secrets);

        let store_now = self.store.clone();
        let store_export = self.store.clone();

        let (status_text, status_tone) = if let Some(err) = &self.sync_save_error {
            (err.clone(), StatusTone::Err)
        } else if self.sync_dirty {
            ("有改动未生效，按回车保存".to_string(), StatusTone::Warn)
        } else if !sync.conflicts.is_empty() {
            (
                format!("冲突 {}，见上方", sync.conflicts.len()),
                StatusTone::Err,
            )
        } else if !sync.local_ahead.is_empty() || !sync.remote_ahead.is_empty() {
            (
                format!(
                    "待推送 {}，待拉取 {}",
                    sync.local_ahead.len(),
                    sync.remote_ahead.len()
                ),
                StatusTone::Warn,
            )
        } else if sync.last_synced_commit.is_some() {
            ("已同步".to_string(), StatusTone::Neutral)
        } else {
            ("尚未同步".to_string(), StatusTone::Neutral)
        };

        let switch_row =
            |id: &'static str, label: &'static str, checked: bool, apply: fn(&mut Self, bool)| {
                SettingRow::new(SharedString::from(format!("{id}-row")), label)
                    .control(
                        Switch::new(id)
                            .small()
                            .checked(checked)
                            .accessibility_label(label)
                            .on_change(cx.listener(move |this, &next, _, cx| {
                                apply(this, next);
                                this.commit_sync_config(cx);
                            })),
                    )
                    .into_any_element()
            };

        let mut rows: Vec<AnyElement> = vec![switch_row(
            "system-sync-enabled-toggle",
            "启用同步",
            sync_enabled,
            |this, v| this.sync_enabled_draft = Some(v),
        )];
        let prefs_row = switch_row(
            "system-sync-prefs-toggle",
            "桌面端偏好",
            sync_prefs,
            |this, v| this.sync_prefs_draft = Some(v),
        );
        let agents_row = switch_row(
            "system-sync-agents-toggle",
            "受管 AGENTS.md",
            sync_agents,
            |this, v| this.sync_agents_md_draft = Some(v),
        );
        let secrets_row = switch_row(
            "system-sync-secrets-toggle",
            "加密凭据",
            sync_secrets,
            |this, v| this.sync_secrets_draft = Some(v),
        );
        rows.push(
            SettingRow::new("system-sync-status-row", "状态")
                .status(status_text, status_tone)
                .control(
                    ZpButton::new("system-sync-now")
                        .small()
                        .label("立即同步")
                        .disabled(!sync_enabled)
                        .on_click(move |_, _, cx| {
                            store_now.update(cx, |s, cx| s.sync_now_flow(cx));
                        }),
                )
                .into_any_element(),
        );
        if let Some(inputs) = self.inputs.as_ref() {
            for (row_id, label, input_id, state) in [
                (
                    "system-sync-remote-row",
                    "仓库",
                    "system-sync-remote-url",
                    &inputs.sync_remote_url,
                ),
                (
                    "system-sync-branch-row",
                    "分支",
                    "system-sync-branch",
                    &inputs.sync_branch,
                ),
                (
                    "system-sync-device-row",
                    "本机名称",
                    "system-sync-device",
                    &inputs.sync_device_name,
                ),
            ] {
                rows.push(
                    SettingRow::new(row_id, label)
                        .control(
                            div()
                                .w(px_to_rems(260.0))
                                .child(ZpInput::new(input_id, state)),
                        )
                        .into_any_element(),
                );
            }
        }
        rows.push(SectionLabel::new("同步内容").into_any_element());
        rows.push(prefs_row);
        rows.push(agents_row);
        rows.push(secrets_row);
        {
            let auto_sync_enabled = self.store.read(cx).model().prefs().auto_sync_agents;
            let store_auto_sync = self.store.clone();
            rows.push(SectionLabel::new("本机 Agent 配置").into_any_element());
            rows.push(
                SettingRow::new("system-agent-autosync-row", "变更时自动同步已接入 Agent")
                    .status(
                        if auto_sync_enabled {
                            "自动落盘并保留手改"
                        } else {
                            "默认关闭，预览 Diff 后写入"
                        },
                        StatusTone::Neutral,
                    )
                    .control(
                        Switch::new("system-agent-autosync-toggle")
                            .small()
                            .checked(auto_sync_enabled)
                            .accessibility_label("变更时自动同步已接入 Agent")
                            .on_change(move |&next, _, cx| {
                                store_auto_sync
                                    .update(cx, |s, cx| s.set_auto_sync_agents(next, cx));
                            }),
                    )
                    .into_any_element(),
            );
        }

        // SSH 同步公钥展示与复制
        let ssh_key_section = ssh_pubkey.map(|key| {
            let key_copy = key.clone();
            let store_copy = self.store.clone();
            v_flex()
                .id("system-sync-ssh-key")
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .border_b_1()
                .border_color(c.line)
                .gap(tokens.spacing.xs)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(section_heading("SSH 同步公钥", cx))
                        .child(
                            ZpButton::new("system-sync-copy-pubkey")
                                .small()
                                .label("复制公钥")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        key_copy.clone(),
                                    ));
                                    store_copy.update(cx, |s, cx| {
                                        s.notify_system_toast(
                                            "已复制 SSH 同步公钥",
                                            StatusTone::Live,
                                            cx,
                                        );
                                    });
                                }),
                        ),
                )
                .child(
                    OverflowTooltipText::new(
                        "system-sync-pubkey-text",
                        smart_truncate_path(&key, 54),
                    )
                    .full_text(key)
                    .role(tokens.typography.mono)
                    .color(c.ink_2)
                    .w_full(),
                )
        });

        // 逐文件冲突裁决（保留本机 / 采用远端）
        let conflicts_section = if sync.conflicts.is_empty() {
            None
        } else {
            let mut conflicts_box = v_flex()
                .id("system-sync-conflicts")
                .test_support()
                .w_full()
                .border_b_1()
                .border_color(c.line)
                .child(
                    h_flex()
                        .w_full()
                        .px(tokens.spacing.xl)
                        .pt(tokens.spacing.lg)
                        .pb(tokens.spacing.sm)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .rounded(tokens.radius.full)
                                .bg(c.err),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.err_fg)
                                .zp_text(tokens.typography.headline, &fonts)
                                .zp_tabular_nums()
                                .child(format!("待处理冲突 {}", sync.conflicts.len())),
                        ),
                );
            for (ix, conflict) in sync.conflicts.into_iter().enumerate() {
                let path_keep = conflict.path.clone();
                let path_accept = conflict.path.clone();
                let display_path = smart_truncate_path(&conflict.path, 44);
                let store_keep = self.store.clone();
                let store_accept = self.store.clone();
                conflicts_box = conflicts_box.child(
                    v_flex()
                        .id(SharedString::from(format!(
                            "system-sync-conflict-{}",
                            conflict.path
                        )))
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.sm)
                        .bg(c.err_soft)
                        .border_t_1()
                        .border_color(c.err_line)
                        .gap(tokens.spacing.xs)
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("system-sync-conflict-path-{ix}")),
                                display_path,
                            )
                            .full_text(conflict.path)
                            .role(tokens.typography.mono)
                            .color(c.ink)
                            .w_full(),
                        )
                        .when(!conflict.local_preview.is_empty(), |this| {
                            this.child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("system-sync-conflict-local-{ix}")),
                                    format!("本机：{}", conflict.local_preview),
                                )
                                .role(tokens.typography.mono)
                                .color(c.ink_3)
                                .w_full(),
                            )
                        })
                        .when(!conflict.remote_preview.is_empty(), |this| {
                            this.child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("system-sync-conflict-remote-{ix}")),
                                    format!("远端：{}", conflict.remote_preview),
                                )
                                .role(tokens.typography.mono)
                                .color(c.ink_3)
                                .w_full(),
                            )
                        })
                        .child(
                            h_flex()
                                .items_center()
                                .justify_end()
                                .gap(tokens.spacing.xs)
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "system-sync-keep-{path_keep}"
                                    )))
                                    .small()
                                    .label("保留本机")
                                    .on_click(
                                        move |_, _, cx| {
                                            store_keep.update(cx, |s, cx| {
                                                s.sync_resolve_flow(
                                                    path_keep.clone(),
                                                    SyncResolutionChoice::KeepLocal,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                )
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "system-sync-accept-{path_accept}"
                                    )))
                                    .small()
                                    .label("采用远端")
                                    .on_click(
                                        move |_, _, cx| {
                                            store_accept.update(cx, |s, cx| {
                                                s.sync_resolve_flow(
                                                    path_accept.clone(),
                                                    SyncResolutionChoice::AcceptRemote,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                ),
                        ),
                );
            }
            Some(conflicts_box)
        };

        // JSON 配置快照导出与粘贴导入
        let include_secrets = self.sync_export_include_secrets;
        let mut snapshot_section = v_flex()
            .id("system-sync-snapshot-section")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(section_heading("配置快照 JSON", cx))
                    .child(
                        ZpButton::new("system-sync-export-snapshot")
                            .small()
                            .label("导出快照 JSON")
                            .on_click(move |_, _, cx| {
                                store_export.update(cx, |s, cx| {
                                    s.export_sync_snapshot(include_secrets, cx);
                                });
                            }),
                    ),
            )
            .child(
                h_flex()
                    .id("system-sync-export-secrets-row")
                    .test_support()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sync_export_include_secrets = !this.sync_export_include_secrets;
                        cx.notify();
                    }))
                    .child(
                        ZpCheckbox::new(
                            "system-sync-export-include-secrets",
                            self.sync_export_include_secrets,
                        )
                        .accessibility_label("包含加密凭据")
                        .on_toggle(cx.listener(|this, _, _, cx| {
                            this.sync_export_include_secrets = !this.sync_export_include_secrets;
                            cx.notify();
                        })),
                    )
                    .child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("包含加密凭据"),
                    ),
            );

        if let Some(json) = exported_snapshot {
            let json_copy = json.clone();
            let store_copy_snap = self.store.clone();
            let preview_snippet = json.lines().take(5).collect::<Vec<_>>().join("\n");
            snapshot_section = snapshot_section.child(
                v_flex()
                    .id("system-sync-exported-preview")
                    .test_support()
                    .w_full()
                    .p(tokens.spacing.sm)
                    .bg(c.bench)
                    .border_1()
                    .border_color(c.line)
                    .rounded(tokens.radius.sm)
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(preview_snippet),
                    )
                    .child(
                        h_flex().w_full().justify_end().child(
                            ZpButton::new("system-sync-copy-snapshot")
                                .small()
                                .label("复制快照 JSON")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        json_copy.clone(),
                                    ));
                                    store_copy_snap.update(cx, |s, cx| {
                                        s.notify_system_toast(
                                            "已复制配置快照 JSON",
                                            StatusTone::Live,
                                            cx,
                                        );
                                    });
                                }),
                        ),
                    ),
            );
        }

        if let Some(inputs) = self.inputs.as_ref() {
            snapshot_section = snapshot_section
                .child(field_label("粘贴快照 JSON 导入", cx))
                .child(
                    div()
                        .w_full()
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(
                            Textarea::new(&inputs.sync_import_json)
                                .h(px_to_rems(96.0))
                                .bordered(true)
                                .appearance(true),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(match import_status {
                            Some(Ok(msg)) => OverflowTooltipText::new("system-sync-import-ok", msg)
                                .role(tokens.typography.label)
                                .color(c.ink_2)
                                .flex_1()
                                .into_any_element(),
                            Some(Err(err)) => {
                                OverflowTooltipText::new("system-sync-import-err", err)
                                    .role(tokens.typography.label)
                                    .color(c.err_fg)
                                    .flex_1()
                                    .into_any_element()
                            }
                            None => div().into_any_element(),
                        })
                        .child(
                            ZpButton::new("system-sync-import-snapshot")
                                .small()
                                .label("导入快照 JSON")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let Some(inp) = this.inputs.as_ref() else {
                                        return;
                                    };
                                    let raw = inp.sync_import_json.read(cx).value().to_string();
                                    let ok = this
                                        .store
                                        .update(cx, |s, cx| s.import_sync_snapshot(raw, cx))
                                        .is_ok();
                                    if ok {
                                        let ed = inp.sync_import_json.clone();
                                        ed.update(cx, |st, cx| st.set_value("", window, cx));
                                    }
                                })),
                        ),
                );
        }

        let advanced_open = self.sync_advanced_open;
        let advanced_toggle = h_flex()
            .id("system-sync-advanced-toggle")
            .test_support()
            .w_full()
            .h(tokens.height.dense_row)
            .px(tokens.spacing.xl)
            .items_center()
            .gap(tokens.spacing.sm)
            .border_t_1()
            .border_color(c.line)
            .hover(move |s| s.bg(c.hover_on(c.slab)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.sync_advanced_open = !this.sync_advanced_open;
                cx.notify();
            }))
            .child(
                Icon::new(if advanced_open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(px_to_rems(14.0))
                .text_color(c.ink_3),
            )
            .child(
                div()
                    .text_color(c.ink_2)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("高级"),
            );

        v_flex()
            .id("system-section-sync")
            .w_full()
            .when_some(conflicts_section, |this, el| this.child(el))
            .child(v_flex().w_full().py(tokens.spacing.sm).children(rows))
            .child(advanced_toggle)
            .when(advanced_open, |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .px(tokens.spacing.xl)
                        .pb(tokens.spacing.md)
                        .gap(tokens.spacing.xs)
                        .border_b_1()
                        .border_color(c.line)
                        .child(kv_row("系统 Git", git_text, true, cx))
                        .child(kv_row("最近同步", last_commit, true, cx)),
                )
                .when_some(ssh_key_section, |this, el| this.child(el))
                .child(snapshot_section)
            })
    }
}
