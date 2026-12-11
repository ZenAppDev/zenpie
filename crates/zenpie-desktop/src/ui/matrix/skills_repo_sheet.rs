//! 技能黄页「多技能仓库选择 + 静态安全审阅 + `SKILL.md` 预览」弹窗。

use std::sync::{Arc, mpsc};

use cpui::{Side, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::unbounded_channel;
use zenpie_agent::skills_discovery as skills;

use super::WorkbenchProps;
use super::skill_meta::friendly_tool_label;
use super::skills_directory::{SKILLS_REPO_SHEET_KEY, SkillsDirectoryState, SkillsHubOp};
use crate::hub::{Request, Response};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{size, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, c_alpha, hairline_h, label, mono_chip, mono_text, pointer_on_hover,
    state_layer_hover, status_pill, tonal_section, weight,
};
use crate::ui::hub_drawer::HubStream;

fn resolve_candidate_path(repo: &skills::RepositorySkills, id_or_path: &str) -> Option<String> {
    if let Some(exact) = repo.candidates().iter().find(|c| c.as_str() == id_or_path) {
        return Some(exact.clone());
    }
    repo.candidates()
        .iter()
        .find(|c| {
            c.rsplit('/')
                .next()
                .is_some_and(|tail| tail.eq_ignore_ascii_case(id_or_path))
        })
        .cloned()
}

impl SkillsDirectoryState {
    pub(super) fn discover_into_modal(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        repository: String,
        skill: Option<String>,
    ) {
        let installed = Self::installed_skill_ids(props);
        match HubStream::send(
            &props.tx,
            ui.waker(),
            Request::SkillsDiscover { repository, skill },
        ) {
            Ok(stream) => {
                self.active_stream = Some((SkillsHubOp::Discover { installed }, stream));
            }
            Err(err) => {
                if let Some(m) = &mut self.modal {
                    m.busy = false;
                    m.error = Some(err);
                }
            }
        }
    }

    pub(super) fn load_candidate_review(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        repo: Arc<skills::RepositorySkills>,
        item_key: String,
    ) {
        let Some(subpath) = resolve_candidate_path(&repo, &item_key) else {
            return;
        };
        if let Some(modal) = &mut self.modal {
            modal.previewing_id = Some(item_key.clone());
            modal.active_file = "SKILL.md".into();
            if modal.reviews.contains_key(&item_key) {
                return;
            }
            modal.busy = true;
            modal.error = None;
        }
        match HubStream::send(
            &props.tx,
            ui.waker(),
            Request::SkillsReview {
                repository: repo,
                path: subpath,
            },
        ) {
            Ok(stream) => {
                self.active_stream = Some((SkillsHubOp::Review { item_key }, stream));
            }
            Err(err) => {
                if let Some(m) = &mut self.modal {
                    m.busy = false;
                    m.error = Some(err);
                }
            }
        }
    }

    fn confirm_checked_skills(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        let Some(modal) = &mut self.modal else {
            return;
        };
        let keys: Vec<String> = modal.checked.iter().cloned().collect();
        if keys.is_empty() {
            modal.error = Some("请至少勾选 1 个要添加的技能".into());
            return;
        }
        modal.installing = true;
        modal.error = None;

        let existing_reviews = modal.reviews.clone();
        let repo_opt = modal.repo_discovered.clone();
        let agents: Vec<String> = modal.selected_agents.iter().cloned().collect();
        let plugin = props.plugin_id.clone();
        let tx = props.tx.clone();
        let waker = ui.waker();
        let (done_tx, done_rx) = mpsc::channel();
        self.batch_install_rx = Some(done_rx);

        std::thread::spawn(move || {
            let mut added_count = 0usize;
            let mut last_err: Option<String> = None;

            for key in keys {
                let review_arc = if let Some(rev) = existing_reviews.get(&key).cloned() {
                    Some(rev)
                } else if let Some(repo) = &repo_opt
                    && let Some(subpath) = resolve_candidate_path(repo, &key)
                {
                    let (r_tx, mut r_rx) = unbounded_channel();
                    let mut fetched = None;
                    if tx
                        .send(Command::Hub {
                            request: Box::new(Request::SkillsReview {
                                repository: repo.clone(),
                                path: subpath,
                            }),
                            reply: r_tx,
                        })
                        .is_ok()
                    {
                        while let Some((done, res)) = r_rx.blocking_recv() {
                            match res {
                                Ok(Response::SkillsReview(rev)) => fetched = Some(rev),
                                Err(e) => last_err = Some(e),
                                _ => {}
                            }
                            if done {
                                break;
                            }
                        }
                    }
                    fetched
                } else {
                    None
                };

                let Some(rev) = review_arc else {
                    continue;
                };
                let (c_tx, mut c_rx) = unbounded_channel();
                if tx
                    .send(Command::Hub {
                        request: Box::new(Request::SkillsConfirm {
                            plugin: plugin.clone(),
                            review: rev,
                            agents: agents.clone(),
                        }),
                        reply: c_tx,
                    })
                    .is_ok()
                {
                    while let Some((done, res)) = c_rx.blocking_recv() {
                        match res {
                            Ok(Response::Added(_)) => added_count += 1,
                            Err(e) => last_err = Some(e),
                            _ => {}
                        }
                        if done {
                            break;
                        }
                    }
                }
            }

            let _ = done_tx.send((added_count, last_err));
            waker.wake();
        });
    }

    pub(super) fn render_repo_sheet(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        if ui.dialog_dismissed(SKILLS_REPO_SHEET_KEY) {
            self.modal = None;
            return;
        }
        if self.modal.is_none() {
            return;
        }

        let p = &props.palette;
        let title = self
            .modal
            .as_ref()
            .map(|m| format!("{} · 选择技能与安全审阅", m.repository))
            .unwrap_or_default();

        let mut close_now = false;
        let mut confirm_now = false;
        let mut load_review_req: Option<(Arc<skills::RepositorySkills>, String)> = None;

        ui.sheet(SKILLS_REPO_SHEET_KEY)
            .title(&title)
            .side(Side::Right)
            .size(520.0)
            .children(|ui| {
                let Some(modal) = self.modal.as_mut() else {
                    return;
                };
                let checked_cnt = modal.checked.len();
                let installing = modal.installing;

                ui.column().fill().gap(12.0).children(|ui| {
                    bounded_scroll_box(ui, 520.0).gap(12.0).children(|ui| {
                        // Checklist header for multi-skill repos
                        if modal.items.len() > 1 {
                            let all_uninstalled: Vec<String> = modal
                                .items
                                .iter()
                                .filter(|(_, _, inst)| !*inst)
                                .map(|(k, _, _)| k.clone())
                                .collect();
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .children(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!(
                                            "勾选要添加的技能（已选 {} 项）",
                                            modal.checked.len()
                                        ),
                                    );
                                    ui.row().gap(6.0).children(|ui| {
                                        if ui.button("全选未安装").ghost().small().clicked() {
                                            modal.checked =
                                                all_uninstalled.iter().cloned().collect();
                                        }
                                        if ui.button("清空").ghost().small().clicked() {
                                            modal.checked.clear();
                                        }
                                    });
                                });
                        }

                        // Skill checklist items
                        for (idx, (key, item_title, is_installed)) in modal.items.iter().enumerate()
                        {
                            let mut is_checked = modal.checked.contains(key);
                            let is_previewing =
                                modal.previewing_id.as_deref() == Some(key.as_str());
                            ui.key(("repo-item", idx), |ui| {
                                ui.row()
                                    .w_fill()
                                    .px(10.0)
                                    .py(8.0)
                                    .rounded(8.0)
                                    .bg(if is_previewing {
                                        c_alpha(p.primary_container, 0.55)
                                    } else {
                                        c(p.surface_container)
                                    })
                                    .items_center()
                                    .justify_between()
                                    .gap(8.0)
                                    .children(|ui| {
                                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                            if ui
                                                .checkbox(&mut is_checked, "")
                                                .disabled(*is_installed || installing)
                                                .changed()
                                            {
                                                if is_checked {
                                                    modal.checked.insert(key.clone());
                                                } else {
                                                    modal.checked.remove(key);
                                                }
                                            }
                                            label(ui, type_scale::BODY, p.text_primary, item_title)
                                                .w_fill()
                                                .font_weight(weight(500))
                                                .truncate();
                                            if *is_installed {
                                                status_pill(ui, p, Status::Ok, "已添加");
                                            }
                                        });
                                        if ui
                                            .button(if is_previewing {
                                                "正在预览"
                                            } else {
                                                "预览与安全检查"
                                            })
                                            .outline()
                                            .small()
                                            .clicked()
                                        {
                                            if let Some(repo) = &modal.repo_discovered {
                                                load_review_req = Some((repo.clone(), key.clone()));
                                            } else {
                                                modal.previewing_id = Some(key.clone());
                                            }
                                        }
                                    });
                            });
                        }

                        // Static security review & file preview panel
                        if let Some(prev_key) = modal.previewing_id.clone()
                            && let Some(review) = modal.reviews.get(&prev_key).cloned()
                        {
                            let clean = review.findings().is_empty();
                            tonal_section(ui, p).p(12.0).gap(8.0).children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(8.0)
                                    .children(|ui| {
                                        label(
                                            ui,
                                            type_scale::BODY,
                                            p.text_primary,
                                            format!("{} · 静态安全审阅", review.name()),
                                        )
                                        .font_weight(weight(600));
                                        status_pill(
                                            ui,
                                            p,
                                            if clean { Status::Ok } else { Status::Warn },
                                            if clean {
                                                "安全检查通过".to_string()
                                            } else {
                                                format!("{} 条风险提示", review.findings().len())
                                            },
                                        );
                                    });

                                ui.row().gap(6.0).children(|ui| {
                                    mono_chip(
                                        ui,
                                        p,
                                        format!(
                                            "提交 {}",
                                            &review.commit()[..10.min(review.commit().len())]
                                        ),
                                    );
                                });

                                for f in review.findings().iter().take(6) {
                                    let ln = f.line.map(|l| format!(":{l}")).unwrap_or_default();
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.warn,
                                        format!("• {}{ln} — {}", f.path, f.reason),
                                    );
                                }

                                ui.row().w_fill().flex_wrap().gap(6.0).children(|ui| {
                                    for path in review.paths() {
                                        let active = modal.active_file == path;
                                        let btn = ui.button(path).small();
                                        let clicked = if active {
                                            btn.primary().clicked()
                                        } else {
                                            btn.outline().clicked()
                                        };
                                        if clicked {
                                            modal.active_file = path.to_string();
                                        }
                                    }
                                });

                                if let Some(content) = review.file(&modal.active_file) {
                                    let safe_slice: String =
                                        skills::review_text(content).chars().take(6_000).collect();
                                    bounded_scroll_box(ui, 180.0)
                                        .p(10.0)
                                        .rounded(8.0)
                                        .bg(c(p.surface_container_low))
                                        .border(1.0, c(p.hairline))
                                        .children(|ui| {
                                            mono_text(ui, p.text_primary, &safe_slice);
                                        });
                                }
                            });
                        } else if modal.busy {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "正在拉取固定提交并执行静态安全扫描…",
                            );
                        }

                        // Target agents pills
                        let active_cols: Vec<_> = props
                            .agent_columns
                            .iter()
                            .filter(|c| !c.stale_uninstalled)
                            .collect();
                        if !active_cols.is_empty() {
                            hairline_h(ui, p);
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                "启用到哪些 AI 工具（不选则默认全部可用）",
                            );
                            ui.row().w_fill().flex_wrap().gap(6.0).children(|ui| {
                                for col in active_cols {
                                    let on = modal.selected_agents.contains(&col.id);
                                    let hover_bg = state_layer_hover(p, on);
                                    let (_, resp) = ui
                                        .row()
                                        .h(28.0)
                                        .px(11.0)
                                        .rounded(size::COMPACT_TRACK_RADIUS)
                                        .bg(c(if on {
                                            p.primary_container
                                        } else {
                                            p.surface_container_high
                                        }))
                                        .hover(|s| s.bg(hover_bg))
                                        .items_center()
                                        .gap(5.0)
                                        .children_with_response(|ui| {
                                            if on {
                                                ui.icon(IconName::Check)
                                                    .size(11.0)
                                                    .text_color(c(p.on_primary_container));
                                            }
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                if on {
                                                    p.on_primary_container
                                                } else {
                                                    p.text_primary
                                                },
                                                friendly_tool_label(&col.id),
                                            )
                                            .font_weight(weight(if on { 600 } else { 500 }));
                                        });
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() && !modal.selected_agents.remove(&col.id) {
                                        modal.selected_agents.insert(col.id.clone());
                                    }
                                }
                            });
                        }

                        if let Some(err) = &modal.error {
                            ui.row()
                                .w_fill()
                                .p(10.0)
                                .rounded(8.0)
                                .bg(c(p.error_soft))
                                .children(|ui| {
                                    label(ui, type_scale::SUB, p.error, err);
                                });
                        }
                    });

                    ui.spacer();
                    hairline_h(ui, p);
                    ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                        if ui.button("取消").ghost().clicked() {
                            close_now = true;
                        }
                        if ui
                            .button(if installing {
                                "正在审阅并写入…".to_string()
                            } else {
                                format!("确认添加已选 ({checked_cnt})")
                            })
                            .primary()
                            .disabled(installing || checked_cnt == 0)
                            .clicked()
                        {
                            confirm_now = true;
                        }
                    });
                });
            });

        if let Some((repo, key)) = load_review_req {
            self.load_candidate_review(ui, props, repo, key);
        }
        if close_now {
            self.modal = None;
            ui.close_dialog(SKILLS_REPO_SHEET_KEY);
        } else if confirm_now {
            self.confirm_checked_skills(ui, props);
        }
    }
}
