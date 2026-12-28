use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;

use super::ShellView;
use super::components::{
    c, dot, hairline_h, label, mono_chip, padded_page, page_header_bar, status_pill, subtle_pill,
    surface_card,
};
use super::state::format_bytes;
use desktop_model::pages::Status;
use desktop_model::session::{Command, WorkspaceTarget};
use desktop_model::tokens::{size, type_scale};

const GLOBAL_RULES_STATE_KEY: &str = "global-rules-page-state";

const AGENTS_MD_TEMPLATE: &str = "\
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
    pending_save: Option<String>,
}

impl GlobalRulesPageState {
    fn sync_from_live(&mut self, workspace: &WorkspaceTarget, live_content: &str) {
        if !self.initialized || self.workspace.as_ref() != Some(workspace) {
            *self = Self {
                initialized: true,
                workspace: Some(workspace.clone()),
                synced_source: live_content.to_string(),
                draft: live_content.to_string(),
                pending_save: None,
            };
        } else if live_content != self.synced_source {
            let matches_pending = self.pending_save.as_deref() == Some(self.draft.as_str());
            let clean = self.draft == self.synced_source || matches_pending;
            self.synced_source = live_content.to_string();
            if clean {
                self.draft = live_content.to_string();
            }
            if self.pending_save.as_deref() == Some(live_content) || clean {
                self.pending_save = None;
            }
        }
    }
}

fn compact_rules_path(path: &std::path::Path, home: Option<&std::path::Path>) -> String {
    if path.as_os_str().is_empty() {
        return "~/.zenpie/config/AGENTS.md".into();
    }
    if let Some(h) = home
        && let Ok(rel) = path.strip_prefix(h)
    {
        let rel = rel.to_string_lossy().replace('\\', "/");
        return if rel.is_empty() {
            "~".into()
        } else {
            format!("~/{}", rel.trim_start_matches('/'))
        };
    }
    path.display().to_string()
}

fn apply_template_to_draft(draft: &mut String) -> bool {
    let trimmed = draft.trim();
    if trimmed.is_empty() {
        *draft = AGENTS_MD_TEMPLATE.into();
        return true;
    }
    if trimmed.contains(AGENTS_MD_TEMPLATE.trim()) {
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
    pub(super) fn live_global_rules(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();
        let Some(live) = self.live.as_ref() else {
            padded_page(ui).gap(16.0).show(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "全局规则",
                    Some("集中编写所有 AI 工具共享的全局规则（AGENTS.md），按需同步到各 AI 工具"),
                    |_| {},
                );
                surface_card(ui, &p).p(20.0).show(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                });
            });
            return;
        };

        let is_local = live.active_workspace.is_local();
        let rules_exists = live.global_rules.exists;
        let path_display = compact_rules_path(
            &live.global_rules.path,
            desktop_model::util::home_dir().as_deref(),
        );
        let sync_enabled = live
            .sync
            .as_ref()
            .is_some_and(|s| s.enabled && s.config.sync_agents_md);
        let synced_agents = live
            .agent_rows
            .iter()
            .filter(|r| r.active && r.detected && r.policy.sync_rules)
            .count();

        let mut state: GlobalRulesPageState = ui.local_mut(
            GLOBAL_RULES_STATE_KEY,
            GlobalRulesPageState::default,
            std::mem::take,
        );
        state.sync_from_live(&live.active_workspace, &live.global_rules.content);

        let is_dirty = state.draft != live.global_rules.content;
        let draft_lines = if state.draft.is_empty() {
            0
        } else {
            state.draft.lines().count()
        };
        let (file_status, file_text) = if is_dirty {
            (Status::Warn, "有未保存修改")
        } else if rules_exists && !live.global_rules.content.trim().is_empty() {
            (Status::Ok, "已保存")
        } else if rules_exists {
            (Status::Idle, "空文件")
        } else {
            (Status::Idle, "尚未创建")
        };
        let (sync_status, sync_text) = if sync_enabled {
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

        let mut save_content = None;
        let mut reset_draft = false;
        let mut insert_template = false;

        padded_page(ui)
            .pb(size::CONTENT_PAD.0)
            .gap(14.0)
            .show(|ui| {
                page_header_bar(ui, &p, "全局规则", Some(subtitle), |_| {});

                surface_card(ui, &p)
                    .h_fill()
                    .min_h(260.0)
                    .overflow_hidden()
                    .show(|ui| {
                        ui.row()
                            .w_fill()
                            .px(16.0)
                            .py(11.0)
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .show(|ui| {
                                ui.row()
                                    .min_w(0.0)
                                    .flex_wrap()
                                    .items_center()
                                    .gap(8.0)
                                    .show(|ui| {
                                        mono_chip(ui, &p, &path_display);
                                        status_pill(ui, &p, file_status, file_text);
                                        if synced_agents > 0 {
                                            subtle_pill(ui, &p, format!("{synced_agents} 个 AI 工具已同步"));
                                        }
                                    });
                                ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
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

                        ui.column()
                            .w_fill()
                            .h_fill()
                            .min_h(160.0)
                            .px(18.0)
                            .py(16.0)
                            .bg(c(p.elevated))
                            .show(|ui| {
                                ui.textarea(&mut state.draft)
                                    .w_fill()
                                    .h_fill()
                                    .mono()
                                    .unframed()
                                    .placeholder("在这里输入所有 AI 工具通用的协作习惯、代码规范与安全约束（支持 Markdown）…");
                            });

                        hairline_h(ui, &p);

                        ui.row()
                            .w_fill()
                            .px(16.0)
                            .py(10.0)
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .show(|ui| {
                                ui.row().w_fill().min_w(220.0).items_center().gap(6.0).show(|ui| {
                                    ui.icon(IconName::Info).size(13.0).text_color(c(p.text_tertiary));
                                    label(ui, type_scale::CAPTION, p.text_secondary, "保存后自动同步到已接管的 AI 工具").w_fill();
                                });
                                ui.row().items_center().gap(12.0).show(|ui| {
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        format!("{draft_lines} 行 · {}", format_bytes(state.draft.len() as u64)),
                                    )
                                    .tabular_nums(true);
                                    ui.row().items_center().gap(6.0).show(|ui| {
                                        dot(ui, &p, sync_status);
                                        label(ui, type_scale::CAPTION, p.text_secondary, sync_text);
                                    });
                                });
                            });
                    });
            });

        if reset_draft {
            if let Some(live) = &self.live {
                state.draft = live.global_rules.content.clone();
            }
            state.pending_save = None;
        }
        if insert_template && !apply_template_to_draft(&mut state.draft) {
            self.push_toast("当前内容已包含常用模板", false);
        }
        if let Some(content) = save_content {
            state.pending_save = Some(content.clone());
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
