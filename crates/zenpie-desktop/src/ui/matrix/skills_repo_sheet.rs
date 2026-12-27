use super::WorkbenchProps;
use super::mcp_guided_sheet::render_agent_selection_section;
use super::skills_directory::{SkillsDirectoryState, SkillsHubOp};
use crate::ui::components::{
    ContainerDynExt, bounded_scroll_box, c, c_alpha, label, modal_footer_bar, modal_header_bar,
    modal_window_sized, mono_chip, mono_text, scroll_column, status_pill, tonal_section, weight,
};
use crate::ui::hub_drawer::HubStream;
use crate::ui::key_sheet::{sheet_cancel_save, sheet_error_box};
use crate::ui::motion::modal_progress;
use cpui::Ui;
use desktop_model::hub::Request;
use desktop_model::pages::Status;
use desktop_model::session::Command;
use desktop_model::tokens::type_scale;
use std::sync::Arc;
use zenpie_api::RepositorySkillsDto;

pub fn resolve_candidate_path(repo: &RepositorySkillsDto, id_or_path: &str) -> Option<String> {
    repo.candidates
        .iter()
        .find(|c| c.as_str() == id_or_path)
        .or_else(|| {
            repo.candidates.iter().find(|c| {
                c.rsplit('/')
                    .next()
                    .is_some_and(|tail| tail.eq_ignore_ascii_case(id_or_path))
            })
        })
        .or_else(|| (repo.candidates.len() == 1).then(|| &repo.candidates[0]))
        .cloned()
}

impl SkillsDirectoryState {
    pub fn discover_into_modal(
        &mut self,
        _ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        repository: String,
        skill: Option<String>,
    ) {
        let installed = Self::installed_skill_ids(props);
        match HubStream::send(&props.tx, Request::SkillsDiscover { repository, skill }) {
            Ok(stream) => self.active_stream = Some((SkillsHubOp::Discover { installed }, stream)),
            Err(err) => {
                if let Some(m) = &mut self.modal {
                    m.busy = false;
                    m.error = Some(err);
                }
            }
        }
    }

    pub fn load_candidate_review(
        &mut self,
        _ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        repo: Arc<RepositorySkillsDto>,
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
            Request::SkillsReview {
                discovery_id: repo.session_id.clone(),
                path: subpath,
            },
        ) {
            Ok(stream) => self.active_stream = Some((SkillsHubOp::Review { item_key }, stream)),
            Err(err) => {
                if let Some(m) = &mut self.modal {
                    m.busy = false;
                    m.error = Some(err);
                }
            }
        }
    }

    pub fn confirm_checked_skills(&mut self, _ui: &mut Ui<'_>, props: &WorkbenchProps) {
        let Some(modal) = &mut self.modal else {
            return;
        };
        let keys: Vec<String> = modal.checked.iter().cloned().collect();
        if keys.is_empty() {
            modal.error = Some("请至少勾选 1 个要添加的技能".into());
            return;
        }
        let agents: Vec<String> = modal.selected_agents.iter().cloned().collect();
        let plugin = Some(props.plugin_id.clone());
        if let Some(repo) = modal.repo_discovered.clone() {
            let paths: Vec<String> = keys
                .iter()
                .filter_map(|k| resolve_candidate_path(&repo, k))
                .collect();
            if paths.is_empty() {
                modal.error = Some("未找到可安装的技能路径".into());
                return;
            }
            modal.installing = true;
            modal.error = None;
            let discovery_id = repo.session_id.clone();
            self.batch_install_rx = Some(props.tx.request(|reply| Command::SkillsBatchInstall {
                plugin,
                discovery_id,
                paths,
                agents,
                reply,
            }));
            return;
        }
        let single_review = keys
            .iter()
            .find_map(|k| modal.reviews.get(k))
            .or_else(|| {
                modal
                    .previewing_id
                    .as_ref()
                    .and_then(|k| modal.reviews.get(k))
            })
            .cloned();
        let Some(review) = single_review else {
            modal.error = Some("尚未完成仓库扫描，请稍候重试".into());
            return;
        };
        modal.installing = true;
        modal.error = None;
        match HubStream::send(
            &props.tx,
            Request::SkillsConfirm {
                plugin,
                review_id: review.session_id.clone(),
                agents,
            },
        ) {
            Ok(stream) => self.active_stream = Some((SkillsHubOp::Confirm, stream)),
            Err(err) => {
                if let Some(m) = &mut self.modal {
                    m.installing = false;
                    m.error = Some(err);
                }
            }
        }
    }

    pub fn render_repo_sheet(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        let is_open = self.modal.is_some();
        let progress = modal_progress(
            ui,
            "skills-repo-review-drawer",
            is_open,
            props.reduce_motion,
        );
        if !is_open || progress <= 0.0 {
            return;
        }
        let p = &props.palette;
        let title = self
            .modal
            .as_ref()
            .map(|m| format!("{} · 选择技能与安全审阅", m.repository))
            .unwrap_or_default();
        let (mut close_now, mut confirm_now) = (false, false);
        let mut load_review_req = None;

        let modal =
            modal_window_sized(ui, p, 600.0, 660.0, progress, !props.key_sheet_open, |ui| {
                close_now |= modal_header_bar(ui, p, &title, None).clicked();
                let Some(modal) = self.modal.as_mut() else {
                    return;
                };
                let (checked_cnt, installing) = (modal.checked.len(), modal.installing);

                scroll_column(ui).px(20.0).py(16.0).gap(12.0).show(|ui| {
                    if modal.items.len() > 1 {
                        let all_uninstalled: Vec<String> = modal
                            .items
                            .iter()
                            .filter(|(_, _, inst)| !*inst)
                            .map(|(k, _, _)| k.clone())
                            .collect();
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .show(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!("勾选要添加的技能（已选 {checked_cnt} 项）"),
                                );
                                ui.row().gap(6.0).show(|ui| {
                                    if ui.button("全选未安装").ghost().clicked() {
                                        modal.checked = all_uninstalled.iter().cloned().collect();
                                    }
                                    if ui.button("清空").ghost().clicked() {
                                        modal.checked.clear();
                                    }
                                });
                            });
                    }

                    for (idx, (key, item_title, is_installed)) in modal.items.iter().enumerate() {
                        let mut is_checked = modal.checked.contains(key);
                        let is_previewing = modal.previewing_id.as_deref() == Some(key.as_str());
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
                                .show(|ui| {
                                    ui.row().w_fill().min_w(0.0).items_center().gap(8.0).show(
                                        |ui| {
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
                                            ui.column().w_fill().min_w(0.0).show(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::BODY,
                                                    p.text_primary,
                                                    item_title,
                                                )
                                                .w_fill()
                                                .font_weight(weight(500));
                                            });
                                            if *is_installed {
                                                status_pill(ui, p, Status::Ok, "已添加");
                                            }
                                        },
                                    );
                                    if ui
                                        .button(if is_previewing {
                                            "正在预览"
                                        } else {
                                            "预览与安全检查"
                                        })
                                        .outline()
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

                    if let Some(prev_key) = modal.previewing_id.clone()
                        && let Some(review) = modal.reviews.get(&prev_key).cloned()
                    {
                        let clean = review.findings.is_empty();
                        tonal_section(ui, p).p(12.0).gap(8.0).show(|ui| {
                            ui.row()
                                .w_fill()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .show(|ui| {
                                    label(
                                        ui,
                                        type_scale::BODY,
                                        p.text_primary,
                                        format!("{} · 静态安全审阅", review.name),
                                    )
                                    .font_weight(weight(600));
                                    status_pill(
                                        ui,
                                        p,
                                        if clean { Status::Ok } else { Status::Warn },
                                        if clean {
                                            "安全检查通过".into()
                                        } else {
                                            format!("{} 条风险提示", review.findings.len())
                                        },
                                    );
                                });
                            let commit = review.commit.as_str();
                            ui.row().items_center().gap(6.0).show(|ui| {
                                mono_chip(
                                    ui,
                                    p,
                                    format!(
                                        "提交 {}",
                                        &commit[..commit.floor_char_boundary(10.min(commit.len()))]
                                    ),
                                );
                            });
                            for f in review.findings.iter().take(6) {
                                let ln = f.line.map(|l| format!(":{l}")).unwrap_or_default();
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.warn,
                                    format!("• {}{ln} — {}", f.path, f.reason),
                                )
                                .w_fill();
                            }
                            ui.row().w_fill().flex_wrap().gap(6.0).show(|ui| {
                                for path in &review.paths {
                                    let btn = ui.button(path);
                                    let clicked = if modal.active_file == *path {
                                        btn.primary().clicked()
                                    } else {
                                        btn.outline().clicked()
                                    };
                                    if clicked {
                                        modal.active_file = path.to_string();
                                    }
                                }
                            });
                            if let Some(content) = review.files.get(&modal.active_file) {
                                let safe_slice: String =
                                    desktop_model::matrix::skills_catalog::review_text(content)
                                        .chars()
                                        .take(6_000)
                                        .collect();
                                bounded_scroll_box(ui, 180.0)
                                    .p(10.0)
                                    .rounded(8.0)
                                    .bg(c(p.surface_container_low))
                                    .border(1.0, c(p.hairline))
                                    .show(|ui| {
                                        mono_text(ui, p.text_primary, &safe_slice)
                                            .w_fill()
                                            .selectable();
                                    });
                            }
                        });
                    } else if modal.busy {
                        ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                            ui.spinner().size(13.0);
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "正在拉取固定提交并执行静态安全扫描…",
                            );
                        });
                    }

                    render_agent_selection_section(
                        ui,
                        p,
                        props.agent_columns.iter().map(|c| c.id.as_str()),
                        &mut modal.selected_agents,
                    );
                    if let Some(err) = &modal.error {
                        sheet_error_box(ui, p, err);
                    }
                });

                modal_footer_bar(ui, p, |ui| {
                    let save_lbl = if installing {
                        "正在审阅并写入…".to_string()
                    } else {
                        format!("确认添加已选 ({checked_cnt})")
                    };
                    let (c, s) = sheet_cancel_save(ui, installing || checked_cnt == 0, &save_lbl);
                    close_now |= c;
                    confirm_now |= s;
                });
            });

        close_now |= modal.should_close();
        if let Some((repo, key)) = load_review_req {
            self.load_candidate_review(ui, props, repo, key);
        }
        if close_now {
            self.modal = None;
        } else if confirm_now {
            self.confirm_checked_skills(ui, props);
        }
    }
}
