use super::paste_import::{PasteImportState, SheetStep};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    bounded_scroll_box, c, hairline_h, label, mono_chip, mono_text, status_pill, tonal_section,
    weight,
};
use cpui::Ui;
use desktop_model::hub::Request;
use desktop_model::matrix::skills_catalog::review_text;
use desktop_model::pages::Status;
use desktop_model::tokens::{Palette, type_scale};
use std::sync::Arc;
use zenpie_api::{RepositorySkillsDto, SkillReviewDto};

impl PasteImportState {
    pub fn render_skill_candidates(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        repo: &Arc<RepositorySkillsDto>,
    ) -> Option<Request> {
        let short_sha: String = repo.commit.chars().take(10).collect();
        let mut chosen_req = None;
        let mut go_back = false;

        ui.column().w_fill().gap(8.0).show(|ui| {
            label(ui, type_scale::BODY, p.text_primary, &repo.repository).font_weight(weight(600));
            ui.row().show(|ui| {
                mono_chip(ui, p, format!("锁定提交 {short_sha}"));
            });

            for path in &repo.candidates {
                let display = if path.is_empty() {
                    "仓库根目录 (SKILL.md)".to_string()
                } else {
                    path.clone()
                };
                tonal_section(ui, p).p(10.0).show(|ui| {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .show(|ui| {
                            ui.column().w_fill().min_w(180.0).show(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, &display).w_fill();
                            });
                            if ui
                                .button("安全审阅")
                                .outline()
                                .disabled(self.busy)
                                .clicked()
                            {
                                chosen_req = Some(Request::SkillsReview {
                                    discovery_id: repo.session_id.clone(),
                                    path: path.clone(),
                                });
                            }
                        });
                });
            }

            ui.row().w_fill().justify_end().show(|ui| {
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

    pub fn render_skill_review(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        review: &Arc<SkillReviewDto>,
    ) -> Option<Request> {
        let clean = review.findings.is_empty();
        let mut confirm_req = None;
        let mut go_back = false;

        ui.column().w_fill().gap(10.0).show(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .show(|ui| {
                    label(ui, type_scale::BODY, p.text_primary, &review.name)
                        .font_weight(weight(600));
                    status_pill(
                        ui,
                        p,
                        if clean { Status::Ok } else { Status::Warn },
                        if clean {
                            "安全检查通过".to_string()
                        } else {
                            format!("发现 {} 项提示", review.findings.len())
                        },
                    );
                });

            let commit = review.commit.as_str();
            let sha256 = review.sha256.as_str();
            mono_text(
                ui,
                p.text_tertiary,
                format!(
                    "提交 {} · SHA-256 {}",
                    &commit[..commit.floor_char_boundary(10.min(commit.len()))],
                    &sha256[..sha256.floor_char_boundary(12.min(sha256.len()))]
                ),
            );

            for f in review.findings.iter().take(6) {
                let line = f.line.map(|l| format!(":{l}")).unwrap_or_default();
                label(
                    ui,
                    type_scale::SUB,
                    p.warn,
                    format!("• {}{line} — {}", f.path, f.reason),
                )
                .w_fill();
            }

            ui.row().w_fill().flex_wrap().gap(6.0).show(|ui| {
                for path in &review.paths {
                    let active = self.active_file == *path;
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

            if let Some(body) = review.files.get(&self.active_file) {
                let preview_slice: String = review_text(body).chars().take(6_000).collect();
                bounded_scroll_box(ui, 200.0)
                    .p(10.0)
                    .rounded(8.0)
                    .bg(c(p.surface_container_low))
                    .border(1.0, c(p.hairline))
                    .show(|ui| {
                        mono_text(ui, p.text_primary, &preview_slice)
                            .w_fill()
                            .selectable();
                    });
            }

            hairline_h(ui, p);
            let skills_plugin = self.plugin.clone();
            ui.row().w_fill().justify_end().gap(8.0).show(|ui| {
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
                        plugin: Some(skills_plugin.clone()),
                        review_id: review.session_id.clone(),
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
