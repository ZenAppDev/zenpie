//! 系统抽屉分区 3：跨设备同步（`SystemSection::Sync`）。

use gpui_kit::component::input::Textarea;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClipboardItem, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _, div,
};
use zenpie_api::{SyncConfigDto, SyncResolutionChoice};

use super::SystemDrawerView;
use super::helpers::{
    field_label, inline_switch_row, kv_row, section_heading, unsaved_changes_indicator,
};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    OverflowTooltipText, StatusTone, ZpButton, ZpCheckbox, ZpInput, smart_truncate_path,
    truncate_sha_safe,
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

        let store_fetch = self.store.clone();
        let store_pull = self.store.clone();
        let store_push = self.store.clone();
        let store_export = self.store.clone();

        let actions_bar = h_flex()
            .w_full()
            .pt(tokens.spacing.xs)
            .items_center()
            .gap(tokens.spacing.sm)
            .child(
                ZpButton::new("system-sync-fetch")
                    .small()
                    .label("检查远端")
                    .on_click(move |_, _, cx| {
                        store_fetch.update(cx, |s, cx| s.sync_fetch_flow(cx));
                    }),
            )
            .child(
                ZpButton::new("system-sync-pull")
                    .small()
                    .label("拉取并应用")
                    .on_click(move |_, _, cx| {
                        store_pull.update(cx, |s, cx| s.sync_pull_flow(true, cx));
                    }),
            )
            .child(
                ZpButton::new("system-sync-push")
                    .small()
                    .label("推送本地")
                    .on_click(move |_, _, cx| {
                        store_push.update(cx, |s, cx| s.sync_push_flow(None, cx));
                    }),
            );

        let mut git_config_form = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(section_heading("跨设备 Git 同步", cx))
            .child(kv_row("系统 Git", git_text, true, cx))
            .child(kv_row("最近提交", last_commit, true, cx))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("待同步变更"),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.md)
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("待推送 {}", sync.local_ahead.len())),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("待拉取 {}", sync.remote_ahead.len())),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(if sync.conflicts.is_empty() {
                                        c.ink_3
                                    } else {
                                        c.err_fg
                                    })
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("冲突 {}", sync.conflicts.len())),
                            ),
                    ),
            )
            .child(actions_bar);

        if let Some(inputs) = self.inputs.as_ref() {
            let base_cfg = sync.config.clone();
            git_config_form = git_config_form
                .child(
                    v_flex()
                        .w_full()
                        .border_t_1()
                        .border_color(c.line)
                        .pt(tokens.spacing.sm)
                        .gap(tokens.spacing.xs)
                        .child(field_label("私有 Git 仓库地址", cx))
                        .child(ZpInput::new(
                            "system-sync-remote-url",
                            &inputs.sync_remote_url,
                        )),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap(tokens.spacing.sm)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(tokens.spacing.xs)
                                .child(field_label("同步分支", cx))
                                .child(ZpInput::new("system-sync-branch", &inputs.sync_branch)),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(tokens.spacing.xs)
                                .child(field_label("设备名称", cx))
                                .child(ZpInput::new(
                                    "system-sync-device",
                                    &inputs.sync_device_name,
                                )),
                        ),
                )
                .child(inline_switch_row(
                    "system-sync-enabled-toggle",
                    "启用跨设备同步",
                    sync_enabled,
                    cx.listener(|this, &next, _, cx| {
                        this.sync_enabled_draft = Some(next);
                        this.refresh_sync_dirty(cx);
                        cx.notify();
                    }),
                    cx,
                ))
                .child(inline_switch_row(
                    "system-sync-prefs-toggle",
                    "同步桌面端偏好",
                    sync_prefs,
                    cx.listener(|this, &next, _, cx| {
                        this.sync_prefs_draft = Some(next);
                        this.refresh_sync_dirty(cx);
                        cx.notify();
                    }),
                    cx,
                ))
                .child(inline_switch_row(
                    "system-sync-agents-toggle",
                    "同步受管 AGENTS.md",
                    sync_agents,
                    cx.listener(|this, &next, _, cx| {
                        this.sync_agents_md_draft = Some(next);
                        this.refresh_sync_dirty(cx);
                        cx.notify();
                    }),
                    cx,
                ))
                .child(inline_switch_row(
                    "system-sync-secrets-toggle",
                    "同步加密凭据",
                    sync_secrets,
                    cx.listener(|this, &next, _, cx| {
                        this.sync_secrets_draft = Some(next);
                        this.refresh_sync_dirty(cx);
                        cx.notify();
                    }),
                    cx,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(if self.sync_dirty {
                            unsaved_changes_indicator("system-sync-dirty", cx).into_any_element()
                        } else {
                            div().into_any_element()
                        })
                        .child(
                            ZpButton::new("system-sync-save-config")
                                .when(self.sync_dirty, ZpButton::primary)
                                .small()
                                .label("保存同步配置")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(inp) = this.inputs.as_ref() else {
                                        return;
                                    };
                                    let mut next: SyncConfigDto = base_cfg.clone();
                                    next.enabled =
                                        this.sync_enabled_draft.unwrap_or(base_cfg.enabled);
                                    next.remote_url =
                                        inp.sync_remote_url.read(cx).value().to_string();
                                    next.branch = inp.sync_branch.read(cx).value().to_string();
                                    next.device_name =
                                        inp.sync_device_name.read(cx).value().to_string();
                                    next.sync_desktop_prefs = this
                                        .sync_prefs_draft
                                        .unwrap_or(base_cfg.sync_desktop_prefs);
                                    next.sync_agents_md = this
                                        .sync_agents_md_draft
                                        .unwrap_or(base_cfg.sync_agents_md);
                                    next.sync_secrets =
                                        this.sync_secrets_draft.unwrap_or(base_cfg.sync_secrets);
                                    let saved = this
                                        .store
                                        .update(cx, |s, cx| s.save_sync_config_flow(next, cx))
                                        .is_ok();
                                    if saved {
                                        this.sync_synced_key = this.current_sync_form_key(cx);
                                        this.sync_dirty = false;
                                        cx.notify();
                                    }
                                })),
                        ),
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
                                .child(format!("待处理冲突（{}）", sync.conflicts.len())),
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

        v_flex()
            .id("system-section-sync")
            .w_full()
            .when_some(conflicts_section, |this, el| this.child(el))
            .child(git_config_form)
            .when_some(ssh_key_section, |this, el| this.child(el))
            .child(snapshot_section)
    }
}
