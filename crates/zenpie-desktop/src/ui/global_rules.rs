//! Dedicated built-in `PageId::GlobalRules` (`工具与技能 · 全局规则`) page.
//!
//! Provides a flat, in-page `AGENTS.md` editor with template insertion, direct save,
//! and multi-device sync status without side drawers or vertical page scrollbars.

use cpui::Ui;
use cpui_icons::IconName;

use super::ShellView;
use super::components::{
    c, c_alpha, dot, hairline_h, label, mono_chip, padded_page, page_header_bar, status_pill,
    subtle_pill, tonal_section,
};
use super::state::format_bytes;
use crate::pages::Status;
use crate::session::{Command, WorkspaceTarget};
use crate::tokens::{size, type_scale};

const GLOBAL_RULES_STATE_KEY: &str = "global-rules-page-state";

#[cfg(test)]
thread_local! {
    static LAST_GLOBAL_RULES_CARD_RECT: std::cell::RefCell<Option<cpui::Rect>> =
        const { std::cell::RefCell::new(None) };
}

/// Default starter template inserted by the `"填入常用模板"` action.
pub(super) const AGENTS_MD_TEMPLATE: &str = "\
# Global Agent Instructions

- Prefer concise, verifiable edits and run relevant local tests before finishing.
- Keep secrets, API keys, and tokens out of source code, logs, and commits.
- Preserve unrelated local changes in the workspace.
";

#[derive(Debug, Clone, Default)]
struct GlobalRulesPageState {
    initialized: bool,
    workspace: Option<WorkspaceTarget>,
    synced_source: String,
    draft: String,
    just_saved: bool,
}

impl GlobalRulesPageState {
    fn sync_from_live(&mut self, workspace: &WorkspaceTarget, live_content: &str) {
        let workspace_changed = self.workspace.as_ref() != Some(workspace);
        if !self.initialized || workspace_changed {
            self.initialized = true;
            self.workspace = Some(workspace.clone());
            self.synced_source = live_content.to_string();
            self.draft = live_content.to_string();
            self.just_saved = false;
            return;
        }
        if live_content != self.synced_source {
            let user_clean = self.draft == self.synced_source || self.just_saved;
            self.synced_source = live_content.to_string();
            if user_clean {
                self.draft = live_content.to_string();
                self.just_saved = false;
            }
        }
    }
}

fn compact_rules_path(path: &std::path::Path, home: Option<&std::path::Path>) -> String {
    if path.as_os_str().is_empty() {
        return "~/.zenpie/config/AGENTS.md".to_string();
    }
    if let Some(h) = home
        && let Ok(rel) = path.strip_prefix(h)
    {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.is_empty() {
            return "~".to_string();
        }
        return format!("~/{}", rel_str.trim_start_matches('/'));
    }
    path.display().to_string()
}

fn apply_template_to_draft(draft: &mut String) -> bool {
    let trimmed = draft.trim();
    if trimmed.is_empty() {
        *draft = AGENTS_MD_TEMPLATE.to_string();
        return true;
    }
    let tpl_trimmed = AGENTS_MD_TEMPLATE.trim();
    if trimmed.contains(tpl_trimmed) {
        return false;
    }
    if !draft.ends_with('\n') {
        draft.push('\n');
    }
    draft.push('\n');
    draft.push_str(AGENTS_MD_TEMPLATE);
    true
}

impl ShellView {
    /// Flat in-page `全局规则 (AGENTS.md)` editor fitting cleanly on a single screen.
    pub(super) fn live_global_rules(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();

        let Some(live) = self.live.as_ref() else {
            padded_page(ui).gap(16.0).children(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "全局规则",
                    Some("集中编写所有 AI 工具共享的全局规则（AGENTS.md），按需同步到各编程工具"),
                    |_| {},
                );
                tonal_section(ui, &p).p(20.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                });
            });
            return;
        };

        let is_local = live.active_workspace.is_local();
        let workspace = live.active_workspace.clone();
        let rules_exists = live.global_rules.exists;
        let path_display = compact_rules_path(
            &live.global_rules.path,
            zenpie_x::dirs::home_dir().as_deref(),
        );
        let sync_enabled = live
            .sync
            .as_ref()
            .is_some_and(|s| s.enabled && s.config.sync_agents_md);
        let synced_agents_count = live
            .agent_rows
            .iter()
            .filter(|r| r.active && r.detected && r.policy.sync_rules)
            .count();

        let mut state: GlobalRulesPageState = ui.local_mut(
            GLOBAL_RULES_STATE_KEY,
            GlobalRulesPageState::default,
            std::mem::take,
        );
        state.sync_from_live(&workspace, &live.global_rules.content);

        let is_dirty = state.draft != live.global_rules.content;
        let has_saved_content = rules_exists && !live.global_rules.content.trim().is_empty();
        let draft_lines = if state.draft.is_empty() {
            0
        } else {
            state.draft.lines().count()
        };
        let draft_bytes = state.draft.len();

        let (file_status, file_status_text) = if is_dirty {
            (Status::Warn, "有未保存修改")
        } else if has_saved_content {
            (Status::Ok, "已保存")
        } else if rules_exists {
            (Status::Idle, "空文件")
        } else {
            (Status::Idle, "尚未创建")
        };

        let (sync_status, sync_status_text) = if sync_enabled {
            (Status::Ok, "已开启备份与同步")
        } else if is_local {
            (Status::Idle, "仅保存在本机")
        } else {
            (Status::Ok, "保存在当前远程服务器")
        };

        let subtitle = if is_local {
            "集中编写所有 AI 工具共享的全局规则（AGENTS.md）"
        } else {
            "正在编辑当前远程服务器的全局规则（AGENTS.md），保存后将在该服务器生效"
        };

        let card_alpha = if p.is_translucent() { 0.78 } else { 1.0 };

        let mut save_content: Option<String> = None;
        let mut reset_draft = false;
        let mut insert_template = false;

        padded_page(ui)
            .pb(size::CONTENT_PAD.0)
            .gap(14.0)
            .children(|ui| {
                page_header_bar(ui, &p, "全局规则", Some(subtitle), |_| {});

                // Unified focus document card (integrated top toolbar + unframed h_fill editor + quiet status bar).
                // `.h_fill()` gives the clipping card an explicit main-axis extent inside `padded_page`,
                // while `.p(1.0)` prevents the inner elevated editor band from painting over the 1px outer border.
                let (_, card_resp) = ui
                    .column()
                    .w_fill()
                    .h_fill()
                    .min_h(260.0)
                    .p(1.0)
                    .rounded(size::CARD_RADIUS)
                    .bg(c_alpha(p.surface_container_low, card_alpha))
                    .border(
                        1.0,
                        c_alpha(p.hairline, if p.is_dark() { 0.85 } else { 0.9 }),
                    )
                    .overflow_hidden()
                    .children_with_response(|ui| {
                        // Integrated top toolbar: path + save status + synced tools | actions
                        ui.row()
                            .w_fill()
                            .px(16.0)
                            .py(11.0)
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .children(|ui| {
                                ui.row()
                                    .min_w(0.0)
                                    .flex_wrap()
                                    .items_center()
                                    .gap(8.0)
                                    .children(|ui| {
                                        mono_chip(ui, &p, &path_display);
                                        status_pill(ui, &p, file_status, file_status_text);
                                        if synced_agents_count > 0 {
                                            subtle_pill(
                                                ui,
                                                &p,
                                                format!("{synced_agents_count} 款工具已同步"),
                                            );
                                        }
                                    });

                                ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                                    if is_dirty && ui.button("放弃修改").ghost().clicked() {
                                        reset_draft = true;
                                    }
                                    if ui.button("填入常用模板").outline().clicked() {
                                        insert_template = true;
                                    }
                                    if ui
                                        .button("保存规则")
                                        .primary()
                                        .disabled(!is_dirty && rules_exists)
                                        .clicked()
                                    {
                                        save_content = Some(state.draft.clone());
                                    }
                                });
                            });

                        hairline_h(ui, &p);

                        // Distraction-free unframed monospace AGENTS.md body filling remaining card height
                        ui.column()
                            .w_fill()
                            .h_fill()
                            .min_h(160.0)
                            .px(18.0)
                            .py(16.0)
                            .bg(c_alpha(
                                p.elevated,
                                if p.is_translucent() { 0.72 } else { 1.0 },
                            ))
                            .children(|ui| {
                                ui.textarea(&mut state.draft)
                                    .w_fill()
                                    .h_fill()
                                    .mono()
                                    .unframed()
                                    .placeholder(
                                        "在这里输入所有 AI 工具通用的协作习惯、代码规范与安全约束（支持 Markdown）…",
                                    );
                            });

                        hairline_h(ui, &p);

                        // Quiet bottom status bar: safety hint | line/byte stats + sync status
                        ui.row()
                            .w_fill()
                            .px(16.0)
                            .py(10.0)
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .min_w(220.0)
                                    .items_center()
                                    .gap(6.0)
                                    .children(|ui| {
                                        ui.icon(IconName::Info)
                                            .size(13.0)
                                            .text_color(c(p.text_tertiary));
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            "保存后不会直接改动本机配置，前往「AI 工具」预览确认后写入",
                                        )
                                        .w_fill();
                                    });

                                ui.row().items_center().gap(12.0).children(|ui| {
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        format!(
                                            "{draft_lines} 行 · {}",
                                            format_bytes(draft_bytes as u64)
                                        ),
                                    )
                                    .tabular_nums(true);
                                    ui.row().items_center().gap(6.0).children(|ui| {
                                        dot(ui, &p, sync_status);
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            sync_status_text,
                                        );
                                    });
                                });
                            });
                    });
                #[cfg(test)]
                LAST_GLOBAL_RULES_CARD_RECT.with(|slot| {
                    *slot.borrow_mut() = Some(card_resp.rect());
                });
                #[cfg(not(test))]
                let _ = card_resp;
            });

        if reset_draft {
            if let Some(live) = &self.live {
                state.draft = live.global_rules.content.clone();
            }
            state.just_saved = false;
        }
        if insert_template && !apply_template_to_draft(&mut state.draft) {
            self.push_toast("当前内容已包含常用模板", false);
        }
        if let Some(content) = save_content {
            state.just_saved = true;
            if let Some(live) = &self.live {
                let _ = live.tx.send(Command::SaveGlobalRules { content });
            }
        }

        ui.local_mut(
            GLOBAL_RULES_STATE_KEY,
            GlobalRulesPageState::default,
            |slot| {
                *slot = state;
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::PageId;
    use crate::tokens::{AccentPreset, AppearanceMode, Palette, ThemeMode, ThemePreset, size};
    use crate::ui::theme_sync::{build_font_set, palette_to_cpui_theme};

    #[test]
    fn template_helper_fills_empty_and_avoids_duplicate_insert() {
        let mut draft = String::new();
        assert!(apply_template_to_draft(&mut draft));
        assert_eq!(draft, AGENTS_MD_TEMPLATE);
        assert!(!apply_template_to_draft(&mut draft));

        let mut custom = "# My Rules\n- Keep commits atomic.".to_string();
        assert!(apply_template_to_draft(&mut custom));
        assert!(custom.contains("# My Rules"));
        assert!(custom.contains("# Global Agent Instructions"));
        assert!(!apply_template_to_draft(&mut custom));
    }

    #[test]
    fn global_rules_page_renders_offscreen_in_light_and_dark() {
        let fonts = build_font_set(None, None);
        for (preset, app_mode, mode) in [
            (
                ThemePreset::GraphiteLight,
                AppearanceMode::Light,
                ThemeMode::Light,
            ),
            (
                ThemePreset::GraphiteDark,
                AppearanceMode::Dark,
                ThemeMode::Dark,
            ),
        ] {
            let pal = Palette::for_preset(preset, AccentPreset::Graphite);
            let mut shell = ShellView::new(PageId::GlobalRules, mode, false)
                .with_preview_live()
                .with_preview_appearance(preset, app_mode, AccentPreset::Graphite, true);
            let mut target = cpui::Offscreen::with_fonts(
                size::DEFAULT_WINDOW.0,
                size::DEFAULT_WINDOW.1,
                1.0,
                &fonts,
            )
            .expect("offscreen");
            let mut ctx = cpui::Context::new(palette_to_cpui_theme(&pal, true));
            ctx.set_locale(cpui::Locale::zh_cn());
            ctx.frame(&mut target, &mut shell);
            ctx.frame(&mut target, &mut shell);
            assert!(!target.snapshot().pixels.is_empty());
            let rect = LAST_GLOBAL_RULES_CARD_RECT
                .with(|slot| *slot.borrow())
                .expect("unified global rules card must lay out");
            assert!(
                rect.w > 400.0 && rect.h > 300.0,
                "unified global rules card must not collapse: {rect:?}"
            );
        }

        // Also verify the empty / not-yet-created state renders the full document card (no blank page).
        let pal = Palette::for_preset(ThemePreset::GraphiteLight, AccentPreset::Graphite);
        let (mut live, _rx) = crate::ui::state::LiveMatrix::new_for_test();
        live.global_rules = crate::agent_sync::GlobalRulesSnapshot::default();
        let mut shell = ShellView::new(PageId::GlobalRules, ThemeMode::Light, false)
            .with_preview_appearance(
                ThemePreset::GraphiteLight,
                AppearanceMode::Light,
                AccentPreset::Graphite,
                true,
            );
        shell.live = Some(live);
        let mut target = cpui::Offscreen::with_fonts(
            size::DEFAULT_WINDOW.0,
            size::DEFAULT_WINDOW.1,
            1.0,
            &fonts,
        )
        .expect("offscreen");
        let mut ctx = cpui::Context::new(palette_to_cpui_theme(&pal, true));
        ctx.set_locale(cpui::Locale::zh_cn());
        ctx.frame(&mut target, &mut shell);
        ctx.frame(&mut target, &mut shell);
        let rect = LAST_GLOBAL_RULES_CARD_RECT
            .with(|slot| *slot.borrow())
            .expect("not-created global rules card must lay out");
        assert!(
            rect.w > 400.0 && rect.h > 300.0,
            "not-created global rules card must not collapse: {rect:?}"
        );
    }
}
