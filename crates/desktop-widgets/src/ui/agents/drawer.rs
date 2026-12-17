use super::{AgentUiAction, friendly_tool_name};
use crate::agent_sync::AgentOwnershipMode;
use crate::session::AgentPreviewIntent;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, diff_line_row, hairline_h, label, mono_text, pointer_on_hover, scroll_column,
    state_layer_hover, tonal_section, weight,
};
use crate::ui::state::LiveMatrix;
use crate::ui::state::preview_cache::{
    AgentPreviewState, CachedFileDiff, ConfigPreviewItem, DIFF_PREVIEW_COLLAPSED_LINES,
    DIFF_PREVIEW_EXPANDED_MAX_LINES, FileDiffLoadState, SkillBundlePreviewItem,
    SkillFilePreviewItem, format_change_size_summary,
};
use cpui::Ui;
use cpui_icons::IconName;
use zenpie_agent::{ChangeKind, KeychainChange, LauncherPlanOp};

#[derive(Debug, Clone, Default)]
pub struct PreviewDrawerProbe {
    pub header_rect: Option<cpui::Rect>,
    pub footer_rect: Option<cpui::Rect>,
    pub max_diff_row_w: f32,
    pub max_diff_row_h: f32,
    pub skill_card_rects: std::collections::BTreeMap<(String, bool), cpui::Rect>,
    pub skill_file_rects: std::collections::BTreeMap<String, cpui::Rect>,
}

std::thread_local! {
    pub static LAST_PREVIEW_DRAWER_PROBE: std::cell::RefCell<PreviewDrawerProbe> =
        std::cell::RefCell::new(PreviewDrawerProbe::default());
}

pub fn render_agent_preview_drawer(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    state: &AgentPreviewState,
    actions: &mut Vec<AgentUiAction>,
) {
    #[cfg(any(test, feature = "test-probes"))]
    LAST_PREVIEW_DRAWER_PROBE.with(|slot| *slot.borrow_mut() = PreviewDrawerProbe::default());

    let pid = state.plugin_id.as_str();
    let preview = state.preview.as_ref();
    let has_changes = !state.is_empty();
    let row_opt = live.agent_rows.iter().find(|r| r.plugin_id == pid);
    let display_name = row_opt
        .map(|r| friendly_tool_name(&r.plugin_id, &r.name))
        .unwrap_or_else(|| friendly_tool_name(pid, pid));
    let drawer_title = match &state.intent {
        AgentPreviewIntent::StartTakeover { .. } => format!("{display_name} · 开始接管"),
        AgentPreviewIntent::SyncUpdate { .. } => format!("{display_name} · 预览变更"),
        AgentPreviewIntent::StopTakeover => format!("{display_name} · 停止接管"),
    };
    let (confirm_label, allow_empty_confirm) = match &state.intent {
        AgentPreviewIntent::StartTakeover { .. } => ("确认接管", true),
        AgentPreviewIntent::SyncUpdate { .. } => ("保存并写入配置", false),
        AgentPreviewIntent::StopTakeover => ("确认停止接管", true),
    };

    ui.column()
        .fill()
        .min_w(0.0)
        .overflow_hidden()
        .children(|ui| {
            let (_, header_resp) = ui
                .row()
                .w_fill()
                .min_w(0.0)
                .px(20.0)
                .py(14.0)
                .items_center()
                .justify_between()
                .gap(12.0)
                .children_with_response(|ui| {
                    ui.column().w_fill().min_w(0.0).children(|ui| {
                        label(ui, type_scale::GROUP, p.text_primary, &drawer_title).w_fill();
                    });
                    if ui
                        .button("关闭")
                        .icon(IconName::Close)
                        .icon_only()
                        .tooltip("关闭预览")
                        .ghost()
                        .clicked()
                    {
                        actions.push(AgentUiAction::ClosePreview);
                    }
                });
            #[cfg(any(test, feature = "test-probes"))]
            LAST_PREVIEW_DRAWER_PROBE.with(|slot| {
                slot.borrow_mut().header_rect = Some(header_resp.rect());
            });
            #[cfg(not(any(test, feature = "test-probes")))]
            let _ = header_resp;

            hairline_h(ui, p);

            scroll_column(ui)
                .min_w(0.0)
                .px(20.0)
                .pt(16.0)
                .pb(16.0)
                .gap(12.0)
                .children(|ui| {
                    if !has_changes {
                        render_empty_preview_card(ui, p, &state.intent);
                    } else {
                        if let Some(summary) = build_preview_summary_copy(state) {
                            label(ui, type_scale::SUB, p.text_secondary, summary).w_fill();
                        }

                        for kc in &preview.keychain {
                            render_keychain_card(ui, p, kc);
                        }

                        if let Some(op) = &preview.launcher {
                            render_launcher_card(ui, p, op);
                        }

                        let has_configs = !state.config_items.is_empty();
                        let has_skills = !state.skill_bundles.is_empty();

                        if has_configs {
                            if has_skills {
                                render_tier_heading(
                                    ui,
                                    p,
                                    format!("核心配置（{}）", state.config_items.len()),
                                    Some("默认展开对比"),
                                    |_| {},
                                );
                            }
                            for item in &state.config_items {
                                render_config_change_card(ui, p, state, item, actions);
                            }
                        }

                        if has_skills {
                            let skill_count = state.skill_bundles.len();
                            let file_count = state.total_skill_file_count();
                            let any_expanded = state.any_skill_expanded();
                            render_tier_heading(
                                ui,
                                p,
                                format!("受管技能（{skill_count} 个技能 · {file_count} 个文件）"),
                                None,
                                |ui| {
                                    if skill_count >= 2 {
                                        let toggle_label = if any_expanded {
                                            "全部折叠"
                                        } else {
                                            "全部展开"
                                        };
                                        if ui.button(toggle_label).ghost().clicked() {
                                            actions.push(
                                                AgentUiAction::SetAllPreviewSkillsExpanded(
                                                    !any_expanded,
                                                ),
                                            );
                                        }
                                    }
                                },
                            );

                            for bundle in &state.skill_bundles {
                                render_skill_bundle_card(ui, p, state, bundle, actions);
                            }
                        }
                    }
                });

            hairline_h(ui, p);

            let hover_bg = state_layer_hover(p, false);
            let active_takeover_mode = match &state.intent {
                AgentPreviewIntent::StartTakeover { policy }
                | AgentPreviewIntent::SyncUpdate { policy } => Some(policy.mode),
                AgentPreviewIntent::StopTakeover => None,
            };
            let (_, footer_resp) = ui
                .row()
                .w_fill()
                .min_w(0.0)
                .px(20.0)
                .py(14.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(10.0)
                .children_with_response(|ui| {
                    ui.row().items_center().children(|ui| {
                        if let Some(cur_mode) = active_takeover_mode {
                            let mode_idx =
                                usize::from(cur_mode == AgentOwnershipMode::FullTakeover);
                            ui.row()
                                .p(2.0)
                                .gap(2.0)
                                .rounded(9.0)
                                .bg(c(p.surface_container_high()))
                                .items_center()
                                .children(|ui| {
                                    for (idx, opt_label) in
                                        ["合并本地", "覆盖本地"].iter().enumerate()
                                    {
                                        let active = idx == mode_idx;
                                        let (_, resp) = ui
                                            .row()
                                            .min_h(28.0)
                                            .px(11.0)
                                            .py(3.0)
                                            .rounded(7.0)
                                            .items_center()
                                            .when(active, |d| {
                                                d.bg(c(p.primary_container()))
                                                    .border(1.0, c(p.accent))
                                            })
                                            .when(!active, |d| d.hover(|h| h.bg(hover_bg)))
                                            .children_with_response(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::CAPTION,
                                                    if active {
                                                        p.accent_text()
                                                    } else {
                                                        p.text_secondary
                                                    },
                                                    *opt_label,
                                                )
                                                .font_weight(weight(if active {
                                                    600
                                                } else {
                                                    500
                                                }));
                                            });
                                        pointer_on_hover(ui, &resp);
                                        if resp.clicked() && !active {
                                            let next_mode = if idx == 1 {
                                                AgentOwnershipMode::FullTakeover
                                            } else {
                                                AgentOwnershipMode::Merge
                                            };
                                            actions.push(AgentUiAction::SwitchPreviewMode {
                                                plugin_id: pid.to_string(),
                                                mode: next_mode,
                                            });
                                        }
                                    }
                                });
                        }
                    });
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui.button("取消").ghost().clicked() {
                            actions.push(AgentUiAction::ClosePreview);
                        }
                        if (has_changes || allow_empty_confirm)
                            && ui
                                .button(confirm_label)
                                .primary()
                                .disabled(state.reloading)
                                .clicked()
                        {
                            actions.push(AgentUiAction::ApplySync {
                                plugin_id: pid.to_string(),
                            });
                        }
                    });
                });
            #[cfg(any(test, feature = "test-probes"))]
            LAST_PREVIEW_DRAWER_PROBE.with(|slot| {
                slot.borrow_mut().footer_rect = Some(footer_resp.rect());
            });
            #[cfg(not(any(test, feature = "test-probes")))]
            let _ = footer_resp;
        });
}

pub fn render_empty_preview_card(ui: &mut Ui<'_>, p: &Palette, intent: &AgentPreviewIntent) {
    let (heading, body) = match intent {
        AgentPreviewIntent::StartTakeover { .. } => (
            "本机配置已与当前设置一致",
            "点击「确认接管」即可开启持续自动同步，后续变更将自动同步到该工具。",
        ),
        AgentPreviewIntent::SyncUpdate { .. } => (
            "配置已是最新，无需改动",
            "该工具的模型、MCPs、技能与全局规则已和当前设置一致。",
        ),
        AgentPreviewIntent::StopTakeover => (
            "本机配置已无 ZenPie 写入项",
            "点击「确认停止接管」后将切回未接管状态，不再同步任何变更。",
        ),
    };
    tonal_section(ui, p)
        .min_w(0.0)
        .p(16.0)
        .gap(6.0)
        .children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, heading);
            label(ui, type_scale::SUB, p.text_secondary, body).w_fill();
        });
}

pub fn build_preview_summary_copy(state: &AgentPreviewState) -> Option<String> {
    let cfg_n = state.config_items.len();
    let skill_n = state.skill_bundles.len();
    let skill_files_n = state.total_skill_file_count();
    if matches!(state.intent, AgentPreviewIntent::StopTakeover) {
        return match (cfg_n, skill_n) {
            (0, 0) if state.preview.launcher.is_some() => {
                Some("即将移除终端自动启动登记，确认后停止接管该工具。".to_string())
            }
            (0, 0) => None,
            (c, 0) => Some(format!(
                "即将清理并还原 {c} 个配置文件，确认后停止接管该工具。"
            )),
            (0, s) => Some(format!(
                "即将移除或还原 {s} 个技能（共 {skill_files_n} 个文件），确认后停止接管该工具。"
            )),
            (c, s) => Some(format!(
                "即将清理并还原 {c} 个核心配置及 {s} 个技能（共 {skill_files_n} 个文件），确认后停止接管该工具。"
            )),
        };
    }
    match (cfg_n, skill_n) {
        (0, 0) if state.preview.launcher.is_some() => {
            Some("即将更新终端自动启动登记，写入后新开终端立即生效，随时可撤销。".to_string())
        }
        (0, 0) => None,
        (c, 0) => Some(format!(
            "即将修改 {c} 个文件，写入前会自动备份原文件，随时可撤销。"
        )),
        (0, s) => Some(format!(
            "即将同步 {s} 个技能（共 {skill_files_n} 个文件），写入前会自动备份原文件，随时可撤销。"
        )),
        (c, s) => Some(format!(
            "即将修改 {c} 个核心配置、同步 {s} 个技能（共 {skill_files_n} 个文件），写入前会自动备份原文件，随时可撤销。"
        )),
    }
}

pub fn render_tier_heading(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: impl std::fmt::Display,
    hint: Option<&str>,
    right: impl FnOnce(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .min_w(0.0)
        .pt(2.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .children(|ui| {
            label(ui, type_scale::CAPTION, p.text_tertiary, title)
                .font_weight(weight(600))
                .truncate();
            ui.row().items_center().gap(6.0).children(|ui| {
                if let Some(h) = hint {
                    label(ui, type_scale::CAPTION, p.text_tertiary, h);
                }
                right(ui);
            });
        });
}

pub fn render_keychain_card(ui: &mut Ui<'_>, p: &Palette, kc: &KeychainChange) {
    let (kind_label, kind_color, detail) = if kc.value.is_some() {
        (
            "写入钥匙串",
            p.ok,
            format!(
                "API Key 写入系统钥匙串（账号 {}），工具直接读取，无需手动粘贴；一键还原不会撤回这一项。",
                kc.account
            ),
        )
    } else {
        (
            "删除钥匙串条目",
            p.error,
            format!("删除 ZenPie 写入的系统钥匙串条目（账号 {}）。", kc.account),
        )
    };
    tonal_section(ui, p)
        .min_w(0.0)
        .p(12.0)
        .gap(3.0)
        .children(|ui| {
            ui.row()
                .w_fill()
                .min_w(0.0)
                .items_start()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).children(|ui| {
                        mono_text(ui, p.text_primary, &kc.service)
                            .w_fill()
                            .selectable();
                    });
                    label(ui, type_scale::SUB, kind_color, kind_label);
                });
            label(ui, type_scale::SUB, p.text_secondary, detail).w_fill();
        });
}

fn render_launcher_card(ui: &mut Ui<'_>, p: &Palette, op: &LauncherPlanOp) {
    let (title, kind_label, kind_color, detail) = match op {
        LauncherPlanOp::Upsert(entry) => (
            format!("终端启动登记 · {}", entry.binary),
            "写入启动器",
            p.ok,
            format!(
                "写入 ~/.zenpie/data/agent-launchers.json（仅保存非敏感启动参数，新开终端运行 {} 自动接入 ZenPie；密钥仍独立保存在 desktop-agent-keys.json）。",
                entry.binary
            ),
        ),
        LauncherPlanOp::Remove { agent_id } => (
            format!("终端启动登记 · {agent_id}"),
            "移除启动器",
            p.error,
            "从 ~/.zenpie/data/agent-launchers.json 移除该工具的自动启动条目，之后在终端运行将直接调用原工具。"
                .to_string(),
        ),
    };
    tonal_section(ui, p)
        .min_w(0.0)
        .p(12.0)
        .gap(3.0)
        .children(|ui| {
            ui.row()
                .w_fill()
                .min_w(0.0)
                .items_start()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).children(|ui| {
                        mono_text(ui, p.text_primary, &title).w_fill().selectable();
                    });
                    label(ui, type_scale::SUB, kind_color, kind_label);
                });
            label(ui, type_scale::SUB, p.text_secondary, detail).w_fill();
        });
}

pub fn render_config_change_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &AgentPreviewState,
    item: &ConfigPreviewItem,
    actions: &mut Vec<AgentUiAction>,
) {
    let (kind_label, kind_color) = file_change_kind_meta(p, item.kind);
    ui.key(("preview-cfg", item.path.as_str()), |ui| {
        tonal_section(ui, p)
            .min_w(0.0)
            .p(12.0)
            .gap(4.0)
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .pb(2.0)
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        mono_text(ui, p.text_primary, &item.path)
                            .w_fill()
                            .truncate()
                            .selectable();
                        ui.row().items_center().gap(6.0).children(|ui| {
                            if let FileDiffLoadState::Ready(cached) = &item.diff
                                && !cached.is_binary
                                && (cached.added_count > 0 || cached.removed_count > 0)
                            {
                                render_diff_stat_inline(ui, p, cached);
                            }
                            label(ui, type_scale::SUB, kind_color, kind_label);
                        });
                    });

                match &item.diff {
                    FileDiffLoadState::NotLoaded => {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .children(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format_change_size_summary(
                                        item.kind,
                                        item.before_bytes,
                                        item.after_bytes,
                                    ),
                                );
                                if ui.button("加载差异").ghost().clicked() {
                                    actions.push(AgentUiAction::RequestPreviewConfigDiff(
                                        item.path.clone(),
                                    ));
                                }
                            });
                    }
                    FileDiffLoadState::Loading => {
                        render_diff_loading_row(ui, p);
                    }
                    FileDiffLoadState::Error(err) => {
                        render_diff_error_row(ui, p, &item.path, err, actions);
                    }
                    FileDiffLoadState::Ready(cached) => {
                        let expanded_full = state.full_diff_paths.contains(&item.path);
                        render_cached_diff_body(
                            ui,
                            p,
                            &item.path,
                            item.kind,
                            cached,
                            expanded_full,
                            actions,
                        );
                    }
                }
            });
    });
}

pub fn render_skill_bundle_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &AgentPreviewState,
    bundle: &SkillBundlePreviewItem,
    actions: &mut Vec<AgentUiAction>,
) {
    let is_expanded = state.expanded_skills.contains(&bundle.key);
    let hover_bg = state_layer_hover(p, false);
    let size_summary = format_change_size_summary(
        bundle.kind,
        bundle.total_before_bytes,
        bundle.total_after_bytes,
    );
    let meta_copy = if bundle.dynamic {
        format!("按需技能 · {} 个文件 · {size_summary}", bundle.file_count)
    } else {
        format!("{} 个文件 · {size_summary}", bundle.file_count)
    };

    ui.key(
        ("preview-skill", (bundle.skill.as_str(), bundle.dynamic)),
        |ui| {
            let (_, card_resp) = tonal_section(ui, p)
                .min_w(0.0)
                .p(10.0)
                .gap(6.0)
                .children_with_response(|ui| {
                    let (_, hdr_resp) = ui
                        .row()
                        .w_fill()
                        .min_w(0.0)
                        .px(4.0)
                        .py(3.0)
                        .rounded(size::COMPACT_CONTROL_RADIUS)
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .hover(|s| s.bg(hover_bg))
                        .children_with_response(|ui| {
                            ui.row()
                                .w_fill()
                                .min_w(0.0)
                                .items_center()
                                .gap(8.0)
                                .children(|ui| {
                                    ui.icon(if is_expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .size(14.0)
                                    .text_color(c(p.text_tertiary));
                                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                                        label(ui, type_scale::BODY, p.text_primary, &bundle.skill)
                                            .font_weight(weight(600))
                                            .truncate();
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            &meta_copy,
                                        )
                                        .truncate();
                                    });
                                });
                            render_skill_kind_badge(ui, p, bundle.kind);
                        });
                    pointer_on_hover(ui, &hdr_resp);
                    if hdr_resp.clicked() {
                        actions.push(AgentUiAction::TogglePreviewSkill(bundle.key.clone()));
                    }

                    if is_expanded {
                        hairline_h(ui, p);
                        ui.column()
                            .w_fill()
                            .min_w(0.0)
                            .pt(2.0)
                            .gap(4.0)
                            .children(|ui| {
                                for file in &bundle.files {
                                    render_skill_file_row(ui, p, state, file, actions);
                                }
                            });
                    }
                });
            #[cfg(any(test, feature = "test-probes"))]
            LAST_PREVIEW_DRAWER_PROBE.with(|slot| {
                slot.borrow_mut()
                    .skill_card_rects
                    .insert(bundle.key.clone(), card_resp.rect());
            });
            #[cfg(not(any(test, feature = "test-probes")))]
            let _ = card_resp;
        },
    );
}

pub fn render_skill_file_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &AgentPreviewState,
    file: &SkillFilePreviewItem,
    actions: &mut Vec<AgentUiAction>,
) {
    let is_expanded = state.expanded_files.contains(&file.path);
    let hover_bg = state_layer_hover(p, false);
    let (kind_label, kind_color) = file_change_kind_meta(p, file.kind);
    let size_label = format_change_size_summary(file.kind, file.before_bytes, file.after_bytes);

    ui.key(("preview-skill-file", file.path.as_str()), |ui| {
        ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
            let (_, row_resp) = ui
                .row()
                .w_fill()
                .min_w(0.0)
                .px(6.0)
                .py(5.0)
                .rounded(size::COMPACT_CONTROL_RADIUS)
                .items_center()
                .justify_between()
                .gap(8.0)
                .hover(|s| s.bg(hover_bg))
                .children_with_response(|ui| {
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .items_center()
                        .gap(6.0)
                        .children(|ui| {
                            ui.icon(if is_expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(12.0)
                            .text_color(c(p.text_tertiary));
                            ui.icon(IconName::FileText)
                                .size(12.0)
                                .text_color(c(p.text_secondary));
                            mono_text(ui, p.text_primary, &file.rel_path)
                                .w_fill()
                                .truncate();
                        });
                    ui.row().items_center().gap(6.0).children(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, &size_label);
                        label(ui, type_scale::CAPTION, kind_color, kind_label);
                    });
                });
            pointer_on_hover(ui, &row_resp);
            #[cfg(any(test, feature = "test-probes"))]
            LAST_PREVIEW_DRAWER_PROBE.with(|slot| {
                slot.borrow_mut()
                    .skill_file_rects
                    .insert(file.path.clone(), row_resp.rect());
            });
            if row_resp.clicked() {
                actions.push(AgentUiAction::TogglePreviewSkillFile(file.path.clone()));
            }

            if is_expanded {
                let bg_alpha = if p.is_translucent() { 0.85 } else { 1.0 };
                ui.column()
                    .w_fill()
                    .min_w(0.0)
                    .p(8.0)
                    .gap(3.0)
                    .rounded(size::COMPACT_CONTROL_RADIUS)
                    .bg(c_alpha(p.canvas, bg_alpha))
                    .border(1.0, c(p.hairline))
                    .children(|ui| match state.diff_state_for_skill_file(&file.path) {
                        Some(FileDiffLoadState::Ready(cached)) => {
                            let expanded_full = state.full_diff_paths.contains(&file.path);
                            render_cached_diff_body(
                                ui,
                                p,
                                &file.path,
                                file.kind,
                                cached,
                                expanded_full,
                                actions,
                            );
                        }
                        Some(FileDiffLoadState::Error(err)) => {
                            render_diff_error_row(ui, p, &file.path, err, actions);
                        }
                        Some(FileDiffLoadState::Loading | FileDiffLoadState::NotLoaded) | None => {
                            render_diff_loading_row(ui, p);
                        }
                    });
            }
        });
    });
}

pub fn render_cached_diff_body(
    ui: &mut Ui<'_>,
    p: &Palette,
    path: &str,
    kind: ChangeKind,
    cached: &CachedFileDiff,
    expanded_full: bool,
    actions: &mut Vec<AgentUiAction>,
) {
    if cached.is_binary {
        let size_text = format_change_size_summary(kind, cached.before_bytes, cached.after_bytes);
        label(
            ui,
            type_scale::SUB,
            p.text_secondary,
            format!("二进制文件（{size_text}），暂不支持按行对比。"),
        )
        .w_fill();
        return;
    }

    if cached.truncated {
        label(
            ui,
            type_scale::CAPTION,
            p.warn,
            "文件单侧体积超过 512 KiB，仅展示前段内容对比。",
        )
        .w_fill();
    }

    if cached.lines.is_empty() {
        mono_text(ui, p.text_secondary, "  （内容无变动）");
        return;
    }

    let limit = if expanded_full {
        DIFF_PREVIEW_EXPANDED_MAX_LINES
    } else {
        DIFF_PREVIEW_COLLAPSED_LINES
    };
    for dl in cached.lines.iter().take(limit) {
        #[cfg(any(test, feature = "test-probes"))]
        {
            let (_, resp) = ui
                .column()
                .w_fill()
                .min_w(0.0)
                .children_with_response(|ui| {
                    diff_line_row(ui, p, dl.kind, &dl.text);
                });
            let r = resp.rect();
            LAST_PREVIEW_DRAWER_PROBE.with(|slot| {
                let mut probe = slot.borrow_mut();
                probe.max_diff_row_w = probe.max_diff_row_w.max(r.w);
                probe.max_diff_row_h = probe.max_diff_row_h.max(r.h);
            });
        }
        #[cfg(not(any(test, feature = "test-probes")))]
        diff_line_row(ui, p, dl.kind, &dl.text);
    }

    let total = cached.lines.len();
    if total > DIFF_PREVIEW_COLLAPSED_LINES {
        ui.row()
            .w_fill()
            .min_w(0.0)
            .pt(4.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                if expanded_full {
                    let omitted = total.saturating_sub(DIFF_PREVIEW_EXPANDED_MAX_LINES);
                    let note = if omitted > 0 {
                        format!(
                            "已展示前 {DIFF_PREVIEW_EXPANDED_MAX_LINES} 行，其余 {omitted} 行已省略"
                        )
                    } else {
                        format!("已展示全部 {total} 行")
                    };
                    mono_text(ui, p.text_secondary, note).truncate();
                    if ui.button("收起").ghost().clicked() {
                        actions.push(AgentUiAction::TogglePreviewFullDiff(path.to_string()));
                    }
                } else {
                    mono_text(
                        ui,
                        p.text_secondary,
                        format!("… 其余 {} 行已省略", total - DIFF_PREVIEW_COLLAPSED_LINES),
                    )
                    .truncate();
                    if ui.button("展开更多").ghost().clicked() {
                        actions.push(AgentUiAction::TogglePreviewFullDiff(path.to_string()));
                    }
                }
            });
    }
}

pub fn render_diff_loading_row(ui: &mut Ui<'_>, p: &Palette) {
    ui.row()
        .w_fill()
        .min_w(0.0)
        .py(4.0)
        .items_center()
        .gap(6.0)
        .children(|ui| {
            ui.icon(IconName::Loader)
                .size(13.0)
                .text_color(c(p.text_secondary));
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "正在按需加载文件差异…",
            );
        });
}

pub fn render_diff_error_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    path: &str,
    err: &str,
    actions: &mut Vec<AgentUiAction>,
) {
    ui.row()
        .w_fill()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .children(|ui| {
            label(ui, type_scale::SUB, p.error, format!("加载差异失败：{err}")).w_fill();
            if ui.button("重试").ghost().clicked() {
                actions.push(AgentUiAction::RetryPreviewFileDiff(path.to_string()));
            }
        });
}

pub fn render_diff_stat_inline(ui: &mut Ui<'_>, p: &Palette, cached: &CachedFileDiff) {
    ui.row().items_center().gap(4.0).children(|ui| {
        if cached.added_count > 0 {
            mono_text(ui, p.ok, format!("+{}", cached.added_count));
        }
        if cached.removed_count > 0 {
            mono_text(ui, p.error, format!("-{}", cached.removed_count));
        }
    });
}

pub fn render_skill_kind_badge(ui: &mut Ui<'_>, p: &Palette, kind: ChangeKind) {
    let (text, fg, bg) = match kind {
        ChangeKind::Create => ("新建", p.ok, p.ok_soft),
        ChangeKind::Update => ("更新", p.info, p.info_soft),
        ChangeKind::Delete => ("删除", p.error, p.error_soft),
    };
    ui.row()
        .px(8.0)
        .py(2.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(bg))
        .items_center()
        .children(|ui| {
            ui.text(text)
                .text_size(11.5)
                .font_semibold()
                .line_height(15.0)
                .text_color(c(fg));
        });
}

pub fn file_change_kind_meta(p: &Palette, kind: ChangeKind) -> (&'static str, u32) {
    match kind {
        ChangeKind::Create => ("新建", p.ok),
        ChangeKind::Delete => ("删除", p.error),
        ChangeKind::Update => ("修改", p.text_secondary),
    }
}
