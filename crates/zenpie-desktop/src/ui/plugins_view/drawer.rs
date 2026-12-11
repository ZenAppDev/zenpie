//! 顶层插件页右侧抽屉（Stage 0 权限审批确认 + 插件详情与声明式配置表单）。

use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, Styled,
    Window, div,
};
use serde_json::Value;
use zenpie_api::PluginUpdateStatus;
use zenpie_decl::{ActionStyle, FieldKind, StatusTone as DeclStatusTone};

use super::{
    PluginsFilter, PluginsView, format_slots_label, plugin_kind_label, plugin_source_label,
};
use crate::plugins::{ApprovalDialogModel, InstalledPluginRow};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, OverflowTooltipText, SegmentItem, SegmentedUnderline, ZpButton, ZpInput,
    smart_truncate_path, truncate_sha_safe,
};
use crate::ui::state::{DangerAction, DangerClickOutcome};

impl PluginsView {
    pub(super) fn render_approval_drawer(
        &self,
        dialog: &ApprovalDialogModel,
        closing: bool,
        presence_progress: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let store_confirm = self.store.clone();
        let store_cancel = self.store.clone();
        let store_close = self.store.clone();

        let version_transition = match &dialog.from_version {
            Some(from) => format!("v{from} → v{}", dialog.to_version),
            None => format!("首次安装 v{}", dialog.to_version),
        };
        let mut body = vec![
            v_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .border_b_1()
                .border_color(if dialog.high_risk_amber {
                    c.warn_line
                } else {
                    c.line
                })
                .bg(if dialog.high_risk_amber {
                    c.warn_soft
                } else {
                    c.bench
                })
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(if dialog.high_risk_amber {
                            c.warn_fg
                        } else {
                            c.ink
                        })
                        .zp_text(tokens.typography.name, &fonts)
                        .child(dialog.permission_summary()),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(format!(
                            "{version_transition} · {}",
                            plugin_kind_label(&dialog.kind)
                        )),
                )
                .into_any_element(),
            v_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .border_b_1()
                .border_color(c.line)
                .gap(tokens.spacing.xs)
                .child(detail_kv(
                    "联合校验（SHA-256）",
                    truncate_sha_safe(&dialog.new_combined_sha256),
                    true,
                    cx,
                ))
                .child(detail_kv(
                    "安装包校验（SHA-256）",
                    truncate_sha_safe(&dialog.package_sha256),
                    true,
                    cx,
                ))
                .child(detail_kv("来源仓库", dialog.repository.clone(), true, cx))
                .into_any_element(),
        ];

        if !dialog.permission_diffs.is_empty() {
            let mut diff_box = v_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.headline, &fonts)
                        .child("新增权限清单"),
                );
            for (ix, line) in dialog.permission_diffs.iter().enumerate() {
                diff_box = diff_box.child(
                    h_flex()
                        .w_full()
                        .items_baseline()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(c.warn_fg)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(format!("+ {}", line.category)),
                        )
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("plugins-approval-diff-{ix}")),
                                smart_truncate_path(&line.value, 40),
                            )
                            .full_text(line.value.clone())
                            .role(tokens.typography.mono)
                            .color(c.ink)
                            .flex_1(),
                        ),
                );
            }
            body.push(diff_box.into_any_element());
        }

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_end()
            .gap(tokens.spacing.sm)
            .child(
                ZpButton::new("plugins-approval-cancel")
                    .ghost()
                    .label("取消")
                    .on_click(move |_, _, cx| {
                        store_cancel.update(cx, |s, cx| {
                            let _ = s.handle_escape(cx);
                        });
                    }),
            )
            .child(
                ZpButton::new("plugins-approval-confirm")
                    .primary()
                    .label(dialog.primary_action)
                    .on_click(move |_, _, cx| {
                        store_confirm.update(cx, |s, cx| s.apply_plugin_approval_flow(cx));
                    }),
            );

        let mut drawer = DetailDrawer::new("plugins-detail-drawer", "插件权限确认")
            .subtitle(dialog.plugin_id.clone())
            .content_key(format!("approval:{}", dialog.plugin_id))
            .presence_progress(presence_progress)
            .closing(closing)
            .footer(footer)
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| {
                    let _ = s.handle_escape(cx);
                });
            });
        for item in body {
            drawer = drawer.child(item);
        }
        drawer
    }

    pub(super) fn render_plugin_detail_drawer(
        &self,
        plugin: &InstalledPluginRow,
        closing: bool,
        presence_progress: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let plugin_id = plugin.id.clone();
        let host = plugin.host;
        let enabled = plugin.enabled;
        let pinned = plugin.pinned;
        let has_update = matches!(
            plugin.update,
            Some(PluginUpdateStatus::UpdateAvailable { .. })
        );
        let pending_sha = if !plugin.pending_reasons.is_empty() {
            plugin.sha256.clone()
        } else {
            None
        };
        let danger = DangerAction::RemovePlugin {
            id: plugin_id.clone(),
            host,
        };
        let armed = self.store.read(cx).model().is_danger_armed(&danger);
        let entry = self.store.read(cx).model().plugin_ui(&plugin_id).cloned();

        let store_close = self.store.clone();
        let store_toggle = self.store.clone();
        let id_toggle = plugin_id.clone();
        let store_pin = self.store.clone();
        let id_pin = plugin_id.clone();
        let store_reload = self.store.clone();
        let id_reload = plugin_id.clone();
        let store_rollback = self.store.clone();
        let id_rollback = plugin_id.clone();
        let store_upd = self.store.clone();
        let id_upd = plugin_id.clone();
        let store_confirm = self.store.clone();
        let id_confirm = plugin_id.clone();
        let store_remove = self.store.clone();

        // 顶部元信息与快捷生命周期操作
        let mut sections: Vec<gpui_kit::AnyElement> = vec![
            v_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .border_b_1()
                .border_color(c.line)
                .gap(tokens.spacing.sm)
                .child(detail_kv("运行宿主", host.label().to_string(), false, cx))
                .child(detail_kv(
                    "当前版本",
                    format!("v{}", plugin.version),
                    true,
                    cx,
                ))
                .child(detail_kv(
                    "执行形态",
                    plugin_kind_label(&plugin.kind).to_string(),
                    false,
                    cx,
                ))
                .child(detail_kv(
                    "能力槽位",
                    format_slots_label(&plugin.slots),
                    false,
                    cx,
                ))
                .child(detail_kv(
                    "来源",
                    plugin_source_label(&plugin.source).to_string(),
                    !matches!(plugin.source.as_str(), "official" | "local" | "builtin"),
                    cx,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .pt(tokens.spacing.xs)
                        .flex_wrap()
                        .items_center()
                        .gap(tokens.spacing.sm)
                        .child(
                            h_flex()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(
                                    Switch::new(SharedString::from(format!(
                                        "plugins-drawer-toggle-{plugin_id}"
                                    )))
                                    .small()
                                    .checked(enabled)
                                    .accessibility_label(format!("切换插件 {plugin_id}"))
                                    .on_change(
                                        move |&next, _, cx| {
                                            store_toggle.update(cx, |s, cx| {
                                                s.set_plugin_enabled_flow(
                                                    id_toggle.clone(),
                                                    host,
                                                    next,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                )
                                .child(
                                    div()
                                        .text_color(c.ink_2)
                                        .zp_text(tokens.typography.control, &fonts)
                                        .child(if enabled { "已启用" } else { "已停用" }),
                                ),
                        )
                        .when_some(pending_sha, |this, sha| {
                            this.child(
                                ZpButton::new(SharedString::from(format!(
                                    "plugins-drawer-trust-{plugin_id}"
                                )))
                                .primary()
                                .small()
                                .label("确认信任")
                                .on_click(move |_, _, cx| {
                                    store_confirm.update(cx, |s, cx| {
                                        s.confirm_pending_plugin_flow(
                                            id_confirm.clone(),
                                            host,
                                            sha.clone(),
                                            cx,
                                        );
                                    });
                                }),
                            )
                        })
                        .when(has_update, |this| {
                            this.child(
                                ZpButton::new(SharedString::from(format!(
                                    "plugins-drawer-update-{plugin_id}"
                                )))
                                .small()
                                .label("预览更新")
                                .on_click(move |_, _, cx| {
                                    store_upd.update(cx, |s, cx| {
                                        s.preview_plugin_update_flow(id_upd.clone(), host, cx);
                                    });
                                }),
                            )
                        })
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "plugins-drawer-pin-{plugin_id}"
                            )))
                            .ghost()
                            .small()
                            .label(if pinned {
                                "解锁版本"
                            } else {
                                "锁定版本"
                            })
                            .on_click(move |_, _, cx| {
                                store_pin.update(cx, |s, cx| {
                                    s.set_plugin_pinned_flow(id_pin.clone(), host, !pinned, cx);
                                });
                            }),
                        )
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "plugins-drawer-reload-{plugin_id}"
                            )))
                            .ghost()
                            .small()
                            .label("重载")
                            .on_click(move |_, _, cx| {
                                store_reload.update(cx, |s, cx| {
                                    s.reload_plugin_flow(id_reload.clone(), host, cx);
                                });
                            }),
                        )
                        .when(plugin.can_rollback, |this| {
                            this.child(
                                ZpButton::new(SharedString::from(format!(
                                    "plugins-drawer-rollback-{plugin_id}"
                                )))
                                .ghost()
                                .small()
                                .label("回退版本")
                                .on_click(move |_, _, cx| {
                                    store_rollback.update(cx, |s, cx| {
                                        s.rollback_plugin_flow(id_rollback.clone(), host, cx);
                                    });
                                }),
                            )
                        }),
                )
                .into_any_element(),
        ];

        // 声明式状态与配置表单（zenpie-decl 1.1）
        if let Some(entry) = entry {
            let mut ui_sec = v_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .gap(tokens.spacing.sm)
                .child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.headline, &fonts)
                        .child("运行状态与配置"),
                );

            if entry.loading {
                ui_sec = ui_sec.child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("正在加载插件声明与状态…"),
                );
            } else if let Some(err) = entry.error {
                ui_sec = ui_sec.child(
                    div()
                        .text_color(c.err_fg)
                        .zp_text(tokens.typography.control, &fonts)
                        .child(err),
                );
            } else {
                let describe = entry.describe.clone();
                let status_view = entry
                    .status_view
                    .clone()
                    .or_else(|| describe.as_ref().and_then(|d| d.status.clone()));
                if let Some(sv) = status_view {
                    if let Some(summary) = sv.summary {
                        let tone_color = match sv.tone {
                            DeclStatusTone::Warn => c.warn_fg,
                            DeclStatusTone::Error => c.err_fg,
                            _ => c.ink_2,
                        };
                        ui_sec = ui_sec.child(
                            div()
                                .text_color(tone_color)
                                .zp_text(tokens.typography.control, &fonts)
                                .child(summary),
                        );
                    }
                    for item in sv.items {
                        ui_sec = ui_sec.child(detail_kv(&item.label, item.value, item.mono, cx));
                    }
                }
                if let Some(schema) = describe.as_ref().and_then(|d| d.config_schema.as_ref()) {
                    let module = schema
                        .module
                        .clone()
                        .unwrap_or_else(|| "default".to_string());
                    for field in &schema.fields {
                        let fkey = field.key.clone();
                        let flabel = if field.label.is_empty() {
                            field.key.clone()
                        } else {
                            field.label.clone()
                        };
                        let mk = (plugin_id.clone(), fkey.clone());
                        match &field.kind {
                            FieldKind::Bool => {
                                let checked = self
                                    .plugin_ui_bool_drafts
                                    .get(&mk)
                                    .copied()
                                    .unwrap_or(false);
                                let mk_c = mk.clone();
                                ui_sec = ui_sec.child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_color(c.ink_2)
                                                .zp_text(tokens.typography.control, &fonts)
                                                .child(flabel.clone()),
                                        )
                                        .child(
                                            Switch::new(SharedString::from(format!(
                                                "plugins-pui-bool-{plugin_id}-{fkey}"
                                            )))
                                            .small()
                                            .checked(checked)
                                            .accessibility_label(flabel)
                                            .on_change(cx.listener(move |this, &next, _, cx| {
                                                this.plugin_ui_bool_drafts
                                                    .insert(mk_c.clone(), next);
                                                cx.notify();
                                            })),
                                        ),
                                );
                            }
                            FieldKind::Select { options } => {
                                let active_val = self
                                    .plugin_ui_str_drafts
                                    .get(&mk)
                                    .cloned()
                                    .or_else(|| options.first().map(|o| o.value.clone()))
                                    .unwrap_or_default();
                                let seg_items: Vec<SegmentItem> = options
                                    .iter()
                                    .map(|o| {
                                        SegmentItem::new(
                                            o.value.clone(),
                                            if o.label.is_empty() {
                                                o.value.clone()
                                            } else {
                                                o.label.clone()
                                            },
                                        )
                                    })
                                    .collect();
                                let mk_c = mk.clone();
                                ui_sec = ui_sec.child(
                                    v_flex()
                                        .w_full()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            div()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(flabel),
                                        )
                                        .child(
                                            SegmentedUnderline::new(
                                                SharedString::from(format!(
                                                    "plugins-pui-sel-{plugin_id}-{fkey}"
                                                )),
                                                seg_items,
                                                active_val,
                                            )
                                            .on_select(cx.listener(
                                                move |this, sel: &SharedString, _, cx| {
                                                    this.plugin_ui_str_drafts
                                                        .insert(mk_c.clone(), sel.to_string());
                                                    cx.notify();
                                                },
                                            )),
                                        ),
                                );
                            }
                            _ => {
                                if let Some(inp) = self.plugin_ui_text_inputs.get(&mk) {
                                    ui_sec = ui_sec.child(
                                        v_flex()
                                            .w_full()
                                            .gap(tokens.spacing.xs)
                                            .child(
                                                div()
                                                    .text_color(c.ink_3)
                                                    .zp_text(tokens.typography.label, &fonts)
                                                    .child(flabel),
                                            )
                                            .child(ZpInput::new(
                                                SharedString::from(format!(
                                                    "plugins-pui-in-{plugin_id}-{fkey}"
                                                )),
                                                inp,
                                            )),
                                    );
                                }
                            }
                        }
                    }

                    let pid_save = plugin_id.clone();
                    let fields_save = schema.fields.clone();
                    ui_sec = ui_sec.child(
                        h_flex().w_full().justify_end().child(
                            ZpButton::new(SharedString::from(format!(
                                "plugins-pui-save-{plugin_id}"
                            )))
                            .primary()
                            .small()
                            .label("保存插件设置")
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    let mut map = serde_json::Map::new();
                                    let mut secrets = Vec::new();
                                    for f in &fields_save {
                                        let mk = (pid_save.clone(), f.key.clone());
                                        match f.kind {
                                            FieldKind::Bool => {
                                                let val = this
                                                    .plugin_ui_bool_drafts
                                                    .get(&mk)
                                                    .copied()
                                                    .unwrap_or(false);
                                                map.insert(f.key.clone(), Value::Bool(val));
                                            }
                                            FieldKind::Select { .. } => {
                                                if let Some(val) =
                                                    this.plugin_ui_str_drafts.get(&mk)
                                                {
                                                    map.insert(
                                                        f.key.clone(),
                                                        Value::String(val.clone()),
                                                    );
                                                }
                                            }
                                            FieldKind::Secret { .. } => {
                                                if let Some(inp) =
                                                    this.plugin_ui_text_inputs.get(&mk)
                                                {
                                                    let s = inp.read(cx).value().trim().to_string();
                                                    if !s.is_empty() {
                                                        map.insert(f.key.clone(), Value::String(s));
                                                        secrets.push(inp.clone());
                                                    }
                                                }
                                            }
                                            _ => {
                                                if let Some(inp) =
                                                    this.plugin_ui_text_inputs.get(&mk)
                                                {
                                                    map.insert(
                                                        f.key.clone(),
                                                        Value::String(
                                                            inp.read(cx).value().to_string(),
                                                        ),
                                                    );
                                                }
                                            }
                                        }
                                    }
                                    this.store.update(cx, |s, cx| {
                                        s.save_plugin_ui_settings(
                                            pid_save.clone(),
                                            host,
                                            module.clone(),
                                            Value::Object(map),
                                            cx,
                                        );
                                    });
                                    for inp in secrets {
                                        inp.update(cx, |st, cx| st.set_value("", window, cx));
                                    }
                                },
                            )),
                        ),
                    );
                }

                // 声明式动作按钮
                let mut actions_all = Vec::new();
                if let Some(desc) = describe.as_ref() {
                    if let Some(schema) = &desc.config_schema {
                        actions_all.extend(schema.actions.clone());
                    }
                    actions_all.extend(desc.actions.clone());
                }
                if !actions_all.is_empty() {
                    let mut row = h_flex().w_full().flex_wrap().gap(tokens.spacing.sm);
                    for act in actions_all {
                        let aid = act.id.clone();
                        let pid_act = plugin_id.clone();
                        let is_danger = matches!(act.style, ActionStyle::Danger);
                        let act_armed = is_danger
                            && self.armed_plugin_ui_action.as_ref()
                                == Some(&(pid_act.clone(), aid.clone()));
                        let lbl = if act.label.is_empty() {
                            aid.clone()
                        } else {
                            act.label.clone()
                        };
                        let confirm_lbl = format!("再次点击{lbl}");
                        let mut btn = ZpButton::new(SharedString::from(format!(
                            "plugins-pui-act-{plugin_id}-{aid}"
                        )))
                        .small()
                        .when(is_danger, |b| {
                            let chars = confirm_lbl.chars().count().max(4) as f32;
                            b.fixed_width(
                                px_to_rems((chars * 13.0 + 24.0).clamp(92.0, 180.0))
                                    .to_pixels(window.rem_size()),
                            )
                        })
                        .label(if act_armed { confirm_lbl } else { lbl });
                        btn = match act.style {
                            ActionStyle::Primary => btn.primary(),
                            ActionStyle::Danger if act_armed => btn.danger().confirm_pending(true),
                            ActionStyle::Danger => btn.ghost(),
                            _ => btn,
                        };
                        row = row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                            let key = (pid_act.clone(), aid.clone());
                            if is_danger && this.armed_plugin_ui_action.as_ref() != Some(&key) {
                                this.armed_plugin_ui_action = Some(key);
                                cx.notify();
                                return;
                            }
                            this.armed_plugin_ui_action = None;
                            this.store.update(cx, |s, cx| {
                                s.invoke_plugin_ui_action(
                                    pid_act.clone(),
                                    aid.clone(),
                                    serde_json::json!({}),
                                    cx,
                                );
                            });
                            cx.notify();
                        })));
                    }
                    ui_sec = ui_sec.child(row);
                }
            }
            sections.push(ui_sec.into_any_element());
        }

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(if armed {
                        "卸载将立即停止插件并移除安装包"
                    } else {
                        "停用或卸载均不留后台残留进程"
                    }),
            )
            .child(
                ZpButton::new(SharedString::from(format!(
                    "plugins-drawer-remove-{plugin_id}"
                )))
                .when(armed, |b| b.danger().confirm_pending(true))
                .when(!armed, ZpButton::ghost)
                .small()
                .fixed_width(px_to_rems(96.0).to_pixels(window.rem_size()))
                .label(if armed {
                    danger.confirm_label()
                } else {
                    "卸载插件"
                })
                .on_click(move |_, _, cx| {
                    let outcome = store_remove
                        .update(cx, |s, cx| s.trigger_danger_action(danger.clone(), cx));
                    if matches!(outcome, DangerClickOutcome::Confirmed(_)) {
                        store_remove.update(cx, |s, cx| s.close_plugin_drawer(cx));
                    }
                }),
            );

        let mut drawer = DetailDrawer::new("plugins-detail-drawer", plugin.name.clone())
            .subtitle(format!("{} · v{}", plugin.id, plugin.version))
            .content_key(format!("plugin:{}", plugin.id))
            .presence_progress(presence_progress)
            .closing(closing)
            .footer(footer)
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| s.close_plugin_drawer(cx));
            });
        for sec in sections {
            drawer = drawer.child(sec);
        }
        drawer
    }

    pub(super) fn render_sources_drawer(
        &self,
        closing: bool,
        presence_progress: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let sources = self.store.read(cx).model().plugin_sources().to_vec();
        let store_close = self.store.clone();
        let store_sync = self.store.clone();

        let mut list_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.headline, &fonts)
                            .child(format!("已配置订阅源 ({})", sources.len())),
                    )
                    .child(
                        ZpButton::new("plugins-sources-sync-now")
                            .ghost()
                            .small()
                            .label("立即同步")
                            .on_click(move |_, _, cx| {
                                store_sync.update(cx, |s, cx| s.sync_plugins(true, false, cx));
                            }),
                    ),
            );

        if sources.is_empty() {
            list_section = list_section.child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("尚未配置插件订阅源"),
            );
        } else {
            for src in sources {
                let src_id = src.id.clone();
                let is_official = src_id == "official";
                let is_filtered = self.source_filter.as_deref() == Some(src_id.as_str());
                let store_rm = self.store.clone();
                let id_rm = src_id.clone();
                let id_filter = src_id.clone();
                let display_title = if src.name.trim().is_empty() {
                    src.id.clone()
                } else {
                    format!("{} ({})", src.name, src.id)
                };

                list_section = list_section.child(
                    v_flex()
                        .id(SharedString::from(format!("plugins-source-item-{src_id}")))
                        .w_full()
                        .py(tokens.spacing.xs)
                        .border_t_1()
                        .border_color(c.line)
                        .gap(px_to_rems(2.0))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "plugins-source-title-{src_id}"
                                        )),
                                        display_title,
                                    )
                                    .role(tokens.typography.control)
                                    .color(c.ink)
                                    .flex_1(),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "plugins-source-filter-{src_id}"
                                            )))
                                            .ghost()
                                            .small()
                                            .label(if is_filtered {
                                                "显示全部"
                                            } else {
                                                "仅看此源"
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if this.source_filter.as_deref()
                                                    == Some(id_filter.as_str())
                                                {
                                                    this.source_filter = None;
                                                } else {
                                                    this.source_filter = Some(id_filter.clone());
                                                    this.filter = PluginsFilter::Catalog;
                                                }
                                                cx.notify();
                                            })),
                                        )
                                        .child(if is_official {
                                            div()
                                                .px(tokens.spacing.xs)
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child("官方内置")
                                                .into_any_element()
                                        } else {
                                            ZpButton::new(SharedString::from(format!(
                                                "plugins-source-remove-{src_id}"
                                            )))
                                            .ghost()
                                            .small()
                                            .label("移除")
                                            .on_click(move |_, _, cx| {
                                                store_rm.update(cx, |s, cx| {
                                                    let _ = s.remove_plugin_source_flow(
                                                        id_rm.clone(),
                                                        cx,
                                                    );
                                                });
                                            })
                                            .into_any_element()
                                        }),
                                ),
                        )
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("plugins-source-repo-{src_id}")),
                                src.repository,
                            )
                            .role(tokens.typography.mono)
                            .color(c.ink_3)
                            .w_full(),
                        ),
                );
            }
        }

        let mut form_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child("添加自定义订阅源"),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xxs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("订阅源标识"),
                    )
                    .child(ZpInput::new("plugins-add-source-id", &self.source_id_input)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xxs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("GitHub 仓库（https://... 或 owner/repo）"),
                    )
                    .child(ZpInput::new(
                        "plugins-add-source-repo",
                        &self.source_repo_input,
                    )),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xxs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("自定义 registry.json 地址（可选）"),
                    )
                    .child(ZpInput::new(
                        "plugins-add-source-index",
                        &self.source_index_input,
                    )),
            );

        if let Some(ref err) = self.source_form_error {
            form_section = form_section.child(
                div()
                    .text_color(c.err_fg)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(err.clone()),
            );
        }

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("移除订阅源不影响已安装插件"),
            )
            .child(
                ZpButton::new("plugins-add-source-submit")
                    .primary()
                    .small()
                    .fixed_width(px_to_rems(108.0).to_pixels(window.rem_size()))
                    .label("添加并同步")
                    .on_click(cx.listener(|this, _, window, cx| {
                        let id = this.source_id_input.read(cx).value().to_string();
                        let repo = this.source_repo_input.read(cx).value().to_string();
                        let index = this.source_index_input.read(cx).value().to_string();
                        let index_opt = (!index.trim().is_empty()).then_some(index);
                        let res = this.store.update(cx, |s, cx| {
                            s.add_plugin_source_flow(id, repo, index_opt, cx)
                        });
                        match res {
                            Ok(()) => {
                                this.source_form_error = None;
                                this.source_id_input
                                    .update(cx, |st, cx| st.set_value("", window, cx));
                                this.source_repo_input
                                    .update(cx, |st, cx| st.set_value("", window, cx));
                                this.source_index_input
                                    .update(cx, |st, cx| st.set_value("", window, cx));
                            }
                            Err(err) => {
                                this.source_form_error = Some(SharedString::from(err));
                            }
                        }
                        cx.notify();
                    })),
            );

        DetailDrawer::new("plugins-detail-drawer", "插件订阅源")
            .subtitle("管理团队 / 社区索引订阅源")
            .content_key("plugins:sources")
            .presence_progress(presence_progress)
            .closing(closing)
            .footer(footer)
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| s.close_plugin_drawer(cx));
            })
            .child(list_section)
            .child(form_section)
    }
}

fn detail_kv(label: &str, value: String, is_mono: bool, cx: &App) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    h_flex()
        .w_full()
        .min_w_0()
        .items_baseline()
        .justify_between()
        .gap(tokens.spacing.md)
        .child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child(label.to_string()),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(c.ink_2)
                .zp_text(
                    if is_mono {
                        tokens.typography.mono
                    } else {
                        tokens.typography.control
                    },
                    &fonts,
                )
                .zp_tabular_nums()
                .child(value),
        )
}
