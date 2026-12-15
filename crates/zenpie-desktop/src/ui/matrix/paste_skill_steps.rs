//! 粘贴导入弹窗内的 GitHub 技能候选列表与静态安全审阅子步骤。

use std::sync::Arc;

use cpui::Ui;
use zenpie_agent::skills_discovery as skills;

use super::paste_import::{PasteImportState, SheetStep};
use crate::hub::Request;
use crate::pages::Status;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, hairline_h, label, mono_chip, mono_text, status_pill, tonal_section,
    weight,
};

impl PasteImportState {
    pub(super) fn render_skill_candidates(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        repo: &Arc<skills::RepositorySkills>,
    ) -> Option<Request> {
        let short_sha: String = repo.commit().chars().take(10).collect();
        let mut chosen_req = None;
        let mut go_back = false;

        ui.column().w_fill().gap(8.0).children(|ui| {
            label(ui, type_scale::BODY, p.text_primary, repo.repository()).font_weight(weight(600));
            ui.row().children(|ui| {
                mono_chip(ui, p, format!("锁定提交 {short_sha}"));
            });

            for path in repo.candidates() {
                let display = if path.is_empty() {
                    "仓库根目录 (SKILL.md)".to_string()
                } else {
                    path.clone()
                };
                tonal_section(ui, p).p(10.0).children(|ui| {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            ui.column().w_fill().min_w(180.0).children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, &display).w_fill();
                            });
                            if ui
                                .button("安全审阅")
                                .outline()
                                .disabled(self.busy)
                                .clicked()
                            {
                                chosen_req = Some(Request::SkillsReview {
                                    repository: repo.clone(),
                                    path: path.clone(),
                                });
                            }
                        });
                });
            }

            ui.row().w_fill().justify_end().children(|ui| {
                if ui.button("返回").ghost().clicked() {
                    go_back = true;
                }
            });
        });

        if go_back {
            self.step = SheetStep::Compose;
        }
        chosen_req
    }

    pub(super) fn render_skill_review(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        review: &Arc<skills::Review>,
    ) -> Option<Request> {
        let clean = review.findings().is_empty();
        let mut confirm_req = None;
        let mut go_back = false;

        ui.column().w_fill().gap(10.0).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    label(ui, type_scale::BODY, p.text_primary, review.name())
                        .font_weight(weight(600));
                    status_pill(
                        ui,
                        p,
                        if clean { Status::Ok } else { Status::Warn },
                        if clean {
                            "安全检查通过".to_string()
                        } else {
                            format!("发现 {} 项提示", review.findings().len())
                        },
                    );
                });

            let commit = review.commit();
            let sha256 = review.sha256();
            mono_text(
                ui,
                p.text_tertiary,
                format!(
                    "提交 {} · SHA-256 {}",
                    &commit[..commit.floor_char_boundary(10.min(commit.len()))],
                    &sha256[..sha256.floor_char_boundary(12.min(sha256.len()))]
                ),
            );

            for f in review.findings().iter().take(6) {
                let line = f.line.map(|l| format!(":{l}")).unwrap_or_default();
                label(
                    ui,
                    type_scale::SUB,
                    p.warn,
                    format!("• {}{line} — {}", f.path, f.reason),
                )
                .w_fill();
            }

            ui.row().w_fill().flex_wrap().gap(6.0).children(|ui| {
                for path in review.paths() {
                    let active = self.active_file == path;
                    let btn = ui.button(path);
                    let clicked = if active {
                        btn.primary().clicked()
                    } else {
                        btn.outline().clicked()
                    };
                    if clicked {
                        self.active_file = path.to_string();
                    }
                }
            });

            if let Some(body) = review.file(&self.active_file) {
                let preview_slice: String = skills::review_text(body).chars().take(6_000).collect();
                bounded_scroll_box(ui, 200.0)
                    .p(10.0)
                    .rounded(8.0)
                    .bg(c(p.surface_container_low))
                    .border(1.0, c(p.hairline))
                    .children(|ui| {
                        mono_text(ui, p.text_primary, &preview_slice)
                            .w_fill()
                            .selectable();
                    });
            }

            hairline_h(ui, p);
            let skills_plugin = self.plugin.clone();
            ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                if ui.button("返回").ghost().clicked() {
                    go_back = true;
                }
                if ui
                    .button("确认并添加技能")
                    .primary()
                    .disabled(self.busy)
                    .clicked()
                {
                    confirm_req = Some(Request::SkillsConfirm {
                        plugin: skills_plugin.clone(),
                        review: review.clone(),
                        agents: self.selected_agents.iter().cloned().collect(),
                    });
                }
            });
        });

        if go_back {
            self.step = SheetStep::Compose;
        }
        confirm_req
    }
}
