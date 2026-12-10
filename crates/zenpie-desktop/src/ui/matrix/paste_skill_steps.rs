//! 粘贴导入弹窗内的 GitHub 技能候选列表与静态安全审阅子步骤。

use std::sync::Arc;

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::*;
use zenpie_agent::skills_discovery as skills;

use super::paste_import::{PasteImportView, SheetStep};
use crate::hub::Request;
use crate::matrix::Capability;
use crate::pages::Status;
use crate::tokens::type_scale;
use crate::ui::components::{
    bounded_scroll_box, c, hairline_h, mono, mono_chip, status_pill, text, tonal_section, weight,
};

impl PasteImportView {
    pub(super) fn render_skill_candidates(
        &self,
        repo: &Arc<skills::RepositorySkills>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &self.palette;
        let short_sha: String = repo.commit().chars().take(10).collect();
        let mut list = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                text(type_scale::BODY, p.text_primary, repo.repository()).font_weight(weight(600)),
            )
            .child(
                div()
                    .flex()
                    .child(mono_chip(p, format!("锁定提交 {short_sha}"), cx)),
            );

        for (i, path) in repo.candidates().iter().enumerate() {
            let repo_arc = repo.clone();
            let sel = path.clone();
            let display = if path.is_empty() {
                "仓库根目录 (SKILL.md)".to_string()
            } else {
                path.clone()
            };
            list = list.child(
                tonal_section(p)
                    .p(px(10.))
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(text(type_scale::SUB, p.text_primary, display))
                    .child(
                        Button::new(SharedString::from(format!("paste-cand-{i}")))
                            .label("安全审阅")
                            .outline()
                            .compact()
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.send_hub(
                                    Request::SkillsReview {
                                        repository: repo_arc.clone(),
                                        path: sel.clone(),
                                    },
                                    window,
                                    cx,
                                );
                            })),
                    ),
            );
        }
        list.child(
            div().flex().justify_end().child(
                Button::new("paste-cand-back")
                    .label("返回")
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.step = SheetStep::Compose;
                        cx.notify();
                    })),
            ),
        )
    }

    pub(super) fn render_skill_review(
        &self,
        review: &Arc<skills::Review>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &self.palette;
        let clean = review.findings().is_empty();
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        text(type_scale::BODY, p.text_primary, review.name().to_string())
                            .font_weight(weight(600)),
                    )
                    .child(status_pill(
                        p,
                        if clean { Status::Ok } else { Status::Warn },
                        if clean {
                            "安全检查通过".to_string()
                        } else {
                            format!("发现 {} 项提示", review.findings().len())
                        },
                    )),
            )
            .child(mono(
                p.text_tertiary,
                format!(
                    "提交 {} · SHA-256 {}",
                    &review.commit()[..10.min(review.commit().len())],
                    &review.sha256()[..12.min(review.sha256().len())]
                ),
                cx,
            ));

        for f in review.findings().iter().take(6) {
            let line = f.line.map(|l| format!(":{l}")).unwrap_or_default();
            col = col.child(text(
                type_scale::SUB,
                p.warn,
                format!("• {}{line} — {}", f.path, f.reason),
            ));
        }

        if let Some(body) = review.file(&self.active_file) {
            let preview_slice: String = skills::review_text(body).chars().take(6000).collect();
            col = col.child(
                bounded_scroll_box("paste-skill-md-preview", 200.0)
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(c(p.surface_container_low))
                    .border_1()
                    .border_color(c(p.hairline))
                    .child(mono(p.text_primary, preview_slice, cx)),
            );
        }

        let rev_confirm = review.clone();
        let skills_plugin = if self.capability == Capability::Skills {
            self.plugin.clone()
        } else {
            "skills-hub".to_string()
        };
        col.child(hairline_h(p)).child(
            div()
                .flex()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("paste-rev-back")
                        .label("返回")
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.step = SheetStep::Compose;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("paste-rev-confirm")
                        .label("确认并添加技能")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.send_hub(
                                Request::SkillsConfirm {
                                    plugin: skills_plugin.clone(),
                                    review: rev_confirm.clone(),
                                    agents: this.selected_agents.iter().cloned().collect(),
                                },
                                window,
                                cx,
                            );
                        })),
                ),
        )
    }
}
