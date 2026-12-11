//! 顶层插件页右侧抽屉：权限确认面板（Stage 0）、插件详情、内置核心组件详情与订阅源管理。
//!
//! 插件详情按 `DESIGN.md` 对象抽屉排列：待处理（固定在顶部）→ 运行 → 配置 → 高级，页脚只放卸载。

use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div,
};
use serde_json::Value;
use zenpie_api::PluginUpdateStatus;
use zenpie_decl::{ActionStyle, FieldKind, StatusTone as DeclStatusTone};

use super::{
    PluginsView, builtin_core_id, drawer_section, format_slots_label, plugin_icon_path,
    plugin_kind_label, plugin_source_label, slot_display_label,
};
use crate::plugins::{ApprovalDialogModel, ExclusiveSlotRow, InstalledPluginRow, PluginHost};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, OverflowTooltipText, SegmentItem, SegmentedUnderline, SettingRow, StatusTone,
    ZpButton, ZpInput, smart_truncate_path, truncate_sha_safe,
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
        let plugin_id = plugin.id.clone();
        let host = plugin.host;
        let danger = DangerAction::RemovePlugin {
            id: plugin_id.clone(),
            host,
        };
        let armed = self.store.read(cx).model().is_danger_armed(&danger);
        let store_close = self.store.clone();
        let store_remove = self.store.clone();

        // 抽屉分区顺序：待处理（固定在顶部）→ 运行 → 配置 → 高级（DESIGN.md 对象抽屉）。
        let mut sections: Vec<AnyElement> = Vec::new();
        if let Some(pending) = self.render_pending_section(plugin, cx) {
            sections.push(pending);
        }
        let runtime = self.runtime_rows(&plugin_id, &plugin.slots, Some(plugin), cx);
        sections.push(drawer_section(Some("运行"), runtime, cx));
        if let Some(config) = self.render_config_section(plugin, window, cx) {
            sections.push(config);
        }
        sections.push(self.render_advanced_section(&plugin_id, Some(plugin), host, cx));

        // 页脚只放不可逆的危险操作，不放说明句（The Silent Footer Rule）。
        let footer = h_flex().w_full().justify_end().child(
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
                let outcome =
                    store_remove.update(cx, |s, cx| s.trigger_danger_action(danger.clone(), cx));
                if matches!(outcome, DangerClickOutcome::Confirmed(_)) {
                    store_remove.update(cx, |s, cx| s.close_plugin_drawer(cx));
                }
            }),
        );

        let mut drawer = DetailDrawer::new("plugins-detail-drawer", plugin.name.clone())
            .subtitle(format!("{} · v{}", plugin.id, plugin.version))
            .icon_path(plugin_icon_path(&plugin.id, &plugin.slots))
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

    /// 没有独立插件包的内置核心组件（如 `router-core`）：只有运行设置与只读信息，不能卸载。
    pub(super) fn render_builtin_drawer(
        &self,
        slot: &ExclusiveSlotRow,
        closing: bool,
        presence_progress: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let key = builtin_core_id(slot);
        let slots = vec![slot.slot.clone()];
        let store_close = self.store.clone();
        let runtime = self.runtime_rows(&key, &slots, None, cx);
        let advanced = self.render_advanced_section(&key, None, slot.host, cx);
        DetailDrawer::new(
            "plugins-detail-drawer",
            slot_display_label(&slot.slot).to_string(),
        )
        .subtitle(format!("{key} · 内置"))
        .icon_path(plugin_icon_path(&key, &slots))
        .content_key(format!("core:{key}"))
        .presence_progress(presence_progress)
        .closing(closing)
        .on_close(move |_, _, cx| {
            store_close.update(cx, |s, cx| s.close_plugin_drawer(cx));
        })
        .child(drawer_section(Some("运行"), runtime, cx))
        .child(advanced)
    }

    /// 抽屉顶部的待处理事项：加载失败、待确认信任、可更新。问题在哪里显示，就在哪里解决。
    fn render_pending_section(
        &self,
        plugin: &InstalledPluginRow,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let pid = plugin.id.clone();
        let host = plugin.host;
        let store = self.store.clone();

        let failed = matches!(
            plugin.state_label.as_str(),
            "加载失败" | "已隔离" | "已拒绝"
        );
        let (title, detail, tone_fg, button): (String, Option<String>, _, ZpButton) = if failed {
            let id = pid.clone();
            (
                plugin.state_label.clone(),
                None,
                c.err_fg,
                ZpButton::new(SharedString::from(format!("plugins-pending-reload-{pid}")))
                    .small()
                    .label("重新加载")
                    .on_click(move |_, _, cx| {
                        store.update(cx, |s, cx| s.reload_plugin_flow(id.clone(), host, cx));
                    }),
            )
        } else if !plugin.pending_reasons.is_empty() {
            let sha = plugin.sha256.clone()?;
            let id = pid.clone();
            (
                "待确认信任".to_string(),
                Some(plugin.pending_reasons.join("；")),
                c.warn_fg,
                ZpButton::new(SharedString::from(format!("plugins-drawer-trust-{pid}")))
                    .primary()
                    .small()
                    .label("确认信任")
                    .on_click(move |_, _, cx| {
                        store.update(cx, |s, cx| {
                            s.confirm_pending_plugin_flow(id.clone(), host, sha.clone(), cx);
                        });
                    }),
            )
        } else if let Some(PluginUpdateStatus::UpdateAvailable {
            latest, summary, ..
        }) = &plugin.update
        {
            let id = pid.clone();
            (
                format!("可更新到 v{latest}"),
                summary.clone(),
                c.warn_fg,
                ZpButton::new(SharedString::from(format!("plugins-drawer-update-{pid}")))
                    .primary()
                    .small()
                    .label("查看权限并更新")
                    .on_click(move |_, _, cx| {
                        store.update(cx, |s, cx| {
                            s.preview_plugin_update_flow(id.clone(), host, cx);
                        });
                    }),
            )
        } else {
            return None;
        };

        Some(
            v_flex()
                .id(SharedString::from(format!("plugins-pending-{pid}")))
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .gap(tokens.spacing.xs)
                .border_b_1()
                .border_color(c.line)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(tokens.spacing.md)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(tone_fg)
                                .zp_text(tokens.typography.name, &fonts)
                                .child(title),
                        )
                        .child(button),
                )
                .when_some(detail, |el, text| {
                    el.child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(text),
                    )
                })
                .into_any_element(),
        )
    }

    /// 「配置」分区：声明式插件（zenpie-decl 1.1）的状态与配置表单。
    /// 开关和分段改动立即保存，输入框回车或失焦时保存，没有分区保存按钮。
    fn render_config_section(
        &self,
        plugin: &InstalledPluginRow,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tokens = zp_tokens(cx);
        let plugin_id = plugin.id.clone();
        let entry = self.store.read(cx).model().plugin_ui(&plugin_id).cloned()?;
        let mut rows: Vec<AnyElement> = Vec::new();

        if entry.loading {
            rows.push(
                SettingRow::new(
                    SharedString::from(format!("plugins-pui-loading-{plugin_id}")),
                    "状态",
                )
                .status("正在读取…", StatusTone::Neutral)
                .into_any_element(),
            );
            return Some(drawer_section(Some("配置"), rows, cx));
        }
        if let Some(err) = entry.error {
            rows.push(
                SettingRow::new(
                    SharedString::from(format!("plugins-pui-error-{plugin_id}")),
                    "状态",
                )
                .status(err, StatusTone::Err)
                .into_any_element(),
            );
            return Some(drawer_section(Some("配置"), rows, cx));
        }

        let describe = entry.describe.clone();
        let status_view = entry
            .status_view
            .clone()
            .or_else(|| describe.as_ref().and_then(|d| d.status.clone()));
        if let Some(sv) = status_view {
            if let Some(summary) = sv.summary {
                let tone = match sv.tone {
                    DeclStatusTone::Warn => StatusTone::Warn,
                    DeclStatusTone::Error => StatusTone::Err,
                    _ => StatusTone::Neutral,
                };
                rows.push(
                    SettingRow::new(
                        SharedString::from(format!("plugins-pui-summary-{plugin_id}")),
                        "状态",
                    )
                    .status(summary, tone)
                    .into_any_element(),
                );
            }
            for (ix, item) in sv.items.into_iter().enumerate() {
                rows.push(
                    SettingRow::new(
                        SharedString::from(format!("plugins-pui-item-{plugin_id}-{ix}")),
                        item.label,
                    )
                    .status(item.value, StatusTone::Neutral)
                    .into_any_element(),
                );
            }
        }

        if let Some(schema) = describe.as_ref().and_then(|d| d.config_schema.as_ref()) {
            for field in &schema.fields {
                let fkey = field.key.clone();
                let flabel = if field.label.is_empty() {
                    field.key.clone()
                } else {
                    field.label.clone()
                };
                let mk = (plugin_id.clone(), fkey.clone());
                let row_id = SharedString::from(format!("plugins-pui-row-{plugin_id}-{fkey}"));
                let pid_commit = plugin_id.clone();
                let row = match &field.kind {
                    FieldKind::Bool => {
                        let checked = self
                            .plugin_ui_bool_drafts
                            .get(&mk)
                            .copied()
                            .unwrap_or(false);
                        SettingRow::new(row_id, flabel.clone()).control(
                            Switch::new(SharedString::from(format!(
                                "plugins-pui-bool-{plugin_id}-{fkey}"
                            )))
                            .small()
                            .checked(checked)
                            .accessibility_label(flabel)
                            .on_change(cx.listener(
                                move |this, &next, window, cx| {
                                    this.plugin_ui_bool_drafts.insert(mk.clone(), next);
                                    this.commit_plugin_ui(&pid_commit, window, cx);
                                },
                            )),
                        )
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
                        SettingRow::new(row_id, flabel).control(
                            SegmentedUnderline::new(
                                SharedString::from(format!("plugins-pui-sel-{plugin_id}-{fkey}")),
                                seg_items,
                                active_val,
                            )
                            .on_select(cx.listener(
                                move |this, sel: &SharedString, window, cx| {
                                    this.plugin_ui_str_drafts
                                        .insert(mk.clone(), sel.to_string());
                                    this.commit_plugin_ui(&pid_commit, window, cx);
                                },
                            )),
                        )
                    }
                    _ => {
                        let Some(inp) = self.plugin_ui_text_inputs.get(&mk) else {
                            continue;
                        };
                        SettingRow::new(row_id, flabel).control(div().w(px_to_rems(220.0)).child(
                            ZpInput::new(
                                SharedString::from(format!("plugins-pui-in-{plugin_id}-{fkey}")),
                                inp,
                            ),
                        ))
                    }
                };
                rows.push(row.into_any_element());
            }
        }

        // 声明式动作按钮：危险动作两次点击确认。
        let mut actions_all = Vec::new();
        if let Some(desc) = describe.as_ref() {
            if let Some(schema) = &desc.config_schema {
                actions_all.extend(schema.actions.clone());
            }
            actions_all.extend(desc.actions.clone());
        }
        if !actions_all.is_empty() {
            let mut row = h_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.sm)
                .flex_wrap()
                .gap(tokens.spacing.sm);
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
            rows.push(row.into_any_element());
        }

        if rows.is_empty() {
            return None;
        }
        Some(drawer_section(Some("配置"), rows, cx))
    }

    /// 把声明式配置的当前草稿整体写回插件。密钥字段只在填了新值时提交，提交后清空输入框。
    pub(super) fn commit_plugin_ui(
        &mut self,
        plugin_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (host, schema) = {
            let model = self.store.read(cx).model();
            let host = model
                .local_plugins()
                .installed
                .iter()
                .find(|p| p.id == plugin_id)
                .map(|p| p.host);
            let schema = model
                .plugin_ui(plugin_id)
                .and_then(|e| e.describe.as_ref())
                .and_then(|d| d.config_schema.clone());
            (host, schema)
        };
        let (Some(host), Some(schema)) = (host, schema) else {
            return;
        };
        let module = schema
            .module
            .clone()
            .unwrap_or_else(|| "default".to_string());
        let mut map = serde_json::Map::new();
        let mut secrets = Vec::new();
        for f in &schema.fields {
            let mk = (plugin_id.to_string(), f.key.clone());
            match f.kind {
                FieldKind::Bool => {
                    let val = self
                        .plugin_ui_bool_drafts
                        .get(&mk)
                        .copied()
                        .unwrap_or(false);
                    map.insert(f.key.clone(), Value::Bool(val));
                }
                FieldKind::Select { .. } => {
                    if let Some(val) = self.plugin_ui_str_drafts.get(&mk) {
                        map.insert(f.key.clone(), Value::String(val.clone()));
                    }
                }
                FieldKind::Secret { .. } => {
                    if let Some(inp) = self.plugin_ui_text_inputs.get(&mk) {
                        let s = inp.read(cx).value().trim().to_string();
                        if !s.is_empty() {
                            map.insert(f.key.clone(), Value::String(s));
                            secrets.push(inp.clone());
                        }
                    }
                }
                _ => {
                    if let Some(inp) = self.plugin_ui_text_inputs.get(&mk) {
                        map.insert(
                            f.key.clone(),
                            Value::String(inp.read(cx).value().to_string()),
                        );
                    }
                }
            }
        }
        let pid = plugin_id.to_string();
        self.store.update(cx, |s, cx| {
            s.save_plugin_ui_settings(pid, host, module, Value::Object(map), cx);
        });
        for inp in secrets {
            inp.update(cx, |st, cx| st.set_value("", window, cx));
        }
        cx.notify();
    }

    /// 「高级」分区（默认收起）：版本、来源、校验值与低频的版本操作。
    fn render_advanced_section(
        &self,
        key: &str,
        plugin: Option<&InstalledPluginRow>,
        host: PluginHost,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let open = self.advanced_open_for.as_deref() == Some(key);
        let key_toggle = key.to_string();

        let toggle = h_flex()
            .id(SharedString::from(format!("plugins-advanced-toggle-{key}")))
            .w_full()
            .h(tokens.height.dense_row)
            .px(tokens.spacing.xl)
            .items_center()
            .gap(tokens.spacing.sm)
            .hover(move |s| s.bg(c.hover_on(c.slab)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.advanced_open_for = if this.advanced_open_for.as_deref() == Some(&key_toggle) {
                    None
                } else {
                    Some(key_toggle.clone())
                };
                cx.notify();
            }))
            .child(
                Icon::new(if open {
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
            )
            .child(
                div()
                    .ml_auto()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(if plugin.is_some() {
                        "版本操作、来源与校验值"
                    } else {
                        "运行位置与来源"
                    }),
            );

        let mut body = v_flex()
            .w_full()
            .border_b_1()
            .border_color(c.line)
            .child(toggle);
        if open {
            let mut kv = v_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .pb(tokens.spacing.md)
                .gap(tokens.spacing.xs)
                .child(detail_kv("运行位置", host.label().to_string(), false, cx));
            match plugin {
                Some(p) => {
                    kv = kv
                        .child(detail_kv("作用", format_slots_label(&p.slots), false, cx))
                        .child(detail_kv(
                            "执行形态",
                            plugin_kind_label(&p.kind).to_string(),
                            false,
                            cx,
                        ))
                        .child(detail_kv(
                            "来源",
                            plugin_source_label(&p.source).to_string(),
                            !matches!(p.source.as_str(), "official" | "local" | "builtin"),
                            cx,
                        ))
                        .when_some(p.sha256.clone(), |el, sha| {
                            el.child(detail_kv(
                                "校验值（SHA-256）",
                                truncate_sha_safe(&sha),
                                true,
                                cx,
                            ))
                        });
                    let pid = p.id.clone();
                    let pinned = p.pinned;
                    let (s_pin, s_reload, s_rollback) =
                        (self.store.clone(), self.store.clone(), self.store.clone());
                    let (id_pin, id_reload, id_rollback) = (pid.clone(), pid.clone(), pid.clone());
                    kv = kv.child(
                        h_flex()
                            .w_full()
                            .pt(tokens.spacing.xs)
                            .gap(tokens.spacing.xs)
                            .child(
                                ZpButton::new(SharedString::from(format!(
                                    "plugins-drawer-pin-{pid}"
                                )))
                                .small()
                                .label(if pinned {
                                    "解锁版本"
                                } else {
                                    "锁定版本"
                                })
                                .on_click(move |_, _, cx| {
                                    s_pin.update(cx, |s, cx| {
                                        s.set_plugin_pinned_flow(id_pin.clone(), host, !pinned, cx);
                                    });
                                }),
                            )
                            .child(
                                ZpButton::new(SharedString::from(format!(
                                    "plugins-drawer-reload-{pid}"
                                )))
                                .small()
                                .label("重新加载")
                                .on_click(move |_, _, cx| {
                                    s_reload.update(cx, |s, cx| {
                                        s.reload_plugin_flow(id_reload.clone(), host, cx);
                                    });
                                }),
                            )
                            .when(p.can_rollback, |el| {
                                el.child(
                                    ZpButton::new(SharedString::from(format!(
                                        "plugins-drawer-rollback-{pid}"
                                    )))
                                    .small()
                                    .label("回退上一版本")
                                    .on_click(
                                        move |_, _, cx| {
                                            s_rollback.update(cx, |s, cx| {
                                                s.rollback_plugin_flow(
                                                    id_rollback.clone(),
                                                    host,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                )
                            }),
                    );
                }
                None => {
                    kv = kv.child(detail_kv("来源", "核心内置".to_string(), false, cx));
                }
            }
            body = body.child(kv);
        }
        body.into_any_element()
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
                            .child(format!("已配置订阅源 {}", sources.len())),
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
                                                }
                                                // 筛选结果在目录里看，所以回到目录抽屉。
                                                this.store.update(cx, |s, cx| {
                                                    s.open_plugin_catalog_drawer(cx)
                                                });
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

        let submit_row = h_flex().w_full().pt(tokens.spacing.xs).justify_end().child(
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
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| s.close_plugin_drawer(cx));
            })
            .child(list_section)
            .child(form_section.child(submit_row))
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
