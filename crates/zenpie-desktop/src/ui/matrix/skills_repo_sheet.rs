//! 技能黄页「多技能仓库选择 + 静态安全审阅 + `SKILL.md` 预览」`Presence` 弹窗。

use std::sync::Arc;

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tokio::sync::mpsc::unbounded_channel;
use zenpie_agent::skills_discovery as skills;

use super::friendly_tool_label;
use super::skills_directory::SkillsDirectoryView;
use crate::hub::{Request, Response};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{size, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, hairline_h, mono, mono_chip, shadow_overlay, status_pill, text,
    tonal_section, weight,
};
use crate::ui::motion::state_layer_hover;

impl SkillsDirectoryView {
    pub(super) fn discover_into_modal(
        &mut self,
        repository: String,
        skill: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let tx = self.props.tx.clone();
        let installed = self.installed_skill_ids();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply, mut rx) = unbounded_channel();
            if tx
                .send(Command::Hub {
                    request: Box::new(Request::SkillsDiscover { repository, skill }),
                    reply,
                })
                .is_ok()
            {
                while let Some((done, res)) = rx.recv().await {
                    let _ = this.update_in(cx, |view, window, cx| {
                        let Some(modal) = &mut view.modal else {
                            return;
                        };
                        if done {
                            modal.busy = false;
                        }
                        match res {
                            Ok(Response::SkillsReview(rev)) => {
                                let key = rev
                                    .subpath()
                                    .rsplit('/')
                                    .next()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or_else(|| rev.name())
                                    .to_string();
                                if modal.items.is_empty() {
                                    let is_inst = installed.contains(rev.name());
                                    modal.items.push((
                                        key.clone(),
                                        rev.name().to_string(),
                                        is_inst,
                                    ));
                                    if !is_inst {
                                        modal.checked.insert(key.clone());
                                    }
                                }
                                modal.previewing_id = Some(key.clone());
                                modal.reviews.insert(key, rev);
                            }
                            Ok(Response::SkillsCandidates(repo_arc)) => {
                                if modal.items.is_empty() {
                                    for cand in repo_arc.candidates() {
                                        let tail = cand
                                            .rsplit('/')
                                            .next()
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or("root");
                                        let is_inst = installed.contains(tail);
                                        let display = if cand.is_empty() {
                                            "仓库根目录技能".to_string()
                                        } else {
                                            cand.clone()
                                        };
                                        modal.items.push((cand.clone(), display, is_inst));
                                        if !is_inst {
                                            modal.checked.insert(cand.clone());
                                        }
                                    }
                                }
                                let auto_preview = modal
                                    .previewing_id
                                    .clone()
                                    .or_else(|| modal.items.first().map(|(id, _, _)| id.clone()));
                                modal.repo_discovered = Some(repo_arc.clone());
                                if let Some(target_id) = auto_preview {
                                    view.load_candidate_review(repo_arc, target_id, window, cx);
                                }
                            }
                            Ok(_) => {}
                            Err(err) => modal.error = Some(err),
                        }
                        cx.notify();
                    });
                    if done {
                        return;
                    }
                }
            }
        }));
        cx.notify();
    }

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

    fn load_candidate_review(
        &mut self,
        repo: Arc<skills::RepositorySkills>,
        item_key: String,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(subpath) = Self::resolve_candidate_path(&repo, &item_key) else {
            return;
        };
        if let Some(modal) = &mut self.modal {
            modal.previewing_id = Some(item_key.clone());
            modal.active_file = "SKILL.md".into();
            if modal.reviews.contains_key(&item_key) {
                cx.notify();
                return;
            }
            modal.busy = true;
            modal.error = None;
        }
        let tx = self.props.tx.clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply, mut rx) = unbounded_channel();
            if tx
                .send(Command::Hub {
                    request: Box::new(Request::SkillsReview {
                        repository: repo,
                        path: subpath,
                    }),
                    reply,
                })
                .is_ok()
            {
                while let Some((done, res)) = rx.recv().await {
                    let _ = this.update_in(cx, |view, _, cx| {
                        if let Some(modal) = &mut view.modal {
                            if done {
                                modal.busy = false;
                            }
                            match res {
                                Ok(Response::SkillsReview(rev)) => {
                                    modal.reviews.insert(item_key.clone(), rev);
                                }
                                Ok(_) => {}
                                Err(err) => modal.error = Some(err),
                            }
                        }
                        cx.notify();
                    });
                    if done {
                        return;
                    }
                }
            }
        }));
        cx.notify();
    }

    fn confirm_checked_skills(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(modal) = &mut self.modal else {
            return;
        };
        let keys: Vec<String> = modal.checked.iter().cloned().collect();
        if keys.is_empty() {
            modal.error = Some("请至少勾选 1 个要添加的技能".into());
            cx.notify();
            return;
        }
        modal.installing = true;
        modal.error = None;
        let existing_reviews = modal.reviews.clone();
        let repo_opt = modal.repo_discovered.clone();
        let agents: Vec<String> = modal.selected_agents.iter().cloned().collect();
        let plugin = self.props.plugin_id.clone();
        let tx = self.props.tx.clone();

        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let mut added_count = 0usize;
            let mut last_err: Option<String> = None;

            for key in keys {
                let review_arc = if let Some(rev) = existing_reviews.get(&key).cloned() {
                    Some(rev)
                } else if let Some(repo) = &repo_opt
                    && let Some(subpath) = Self::resolve_candidate_path(repo, &key)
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
                        while let Some((done, res)) = r_rx.recv().await {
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
                    while let Some((done, res)) = c_rx.recv().await {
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

            let _ = this.update_in(cx, |view, _, cx| {
                if let Some(m) = &mut view.modal {
                    m.installing = false;
                }
                if added_count > 0 {
                    view.modal_open = false;
                    view.notice = Some(format!("已成功添加 {added_count} 个技能至本机技能库"));
                } else if let Some(err) = last_err
                    && let Some(m) = &mut view.modal
                {
                    m.error = Some(err);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn build_repo_modal_card(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &self.props.palette;
        let Some(modal) = &self.modal else {
            return div().w(px(520.));
        };

        let mut checklist = div().flex().flex_col().gap(px(6.));
        if modal.items.len() > 1 {
            let all_keys: Vec<String> = modal
                .items
                .iter()
                .filter(|(_, _, inst)| !*inst)
                .map(|(k, _, _)| k.clone())
                .collect();
            checklist = checklist.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!("勾选要添加的技能（已选 {} 项）", modal.checked.len()),
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                Button::new("repo-chk-all")
                                    .label("全选未安装")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(m) = &mut this.modal {
                                            m.checked = all_keys.iter().cloned().collect();
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("repo-chk-clear")
                                    .label("清空")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(m) = &mut this.modal {
                                            m.checked.clear();
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        for (idx, (key, title, is_installed)) in modal.items.iter().enumerate() {
            let is_checked = modal.checked.contains(key);
            let is_previewing = modal.previewing_id.as_deref() == Some(key.as_str());
            let key_toggle = key.clone();
            let key_preview = key.clone();
            let repo_opt = modal.repo_discovered.clone();

            checklist = checklist.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(if is_previewing {
                        c(p.primary_container).opacity(0.55)
                    } else {
                        c(p.surface_container)
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Checkbox::new(SharedString::from(format!("repo-sk-chk-{idx}")))
                                    .checked(is_checked)
                                    .disabled(*is_installed || modal.installing)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Some(m) = &mut this.modal {
                                            if *checked {
                                                m.checked.insert(key_toggle.clone());
                                            } else {
                                                m.checked.remove(&key_toggle);
                                            }
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                text(type_scale::BODY, p.text_primary, title.clone())
                                    .font_weight(weight(500))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .when(*is_installed, |d| {
                                d.child(status_pill(p, Status::Ok, "已添加"))
                            }),
                    )
                    .child(
                        Button::new(SharedString::from(format!("repo-sk-prev-{idx}")))
                            .label(if is_previewing {
                                "正在预览"
                            } else {
                                "预览与安全检查"
                            })
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(repo) = &repo_opt {
                                    this.load_candidate_review(
                                        repo.clone(),
                                        key_preview.clone(),
                                        window,
                                        cx,
                                    );
                                } else if let Some(m) = &mut this.modal {
                                    m.previewing_id = Some(key_preview.clone());
                                    cx.notify();
                                }
                            })),
                    ),
            );
        }

        let mut body = bounded_scroll_box("skills-repo-modal-scroll", 480.0)
            .p(px(20.))
            .gap(px(12.))
            .child(checklist);

        if let Some(prev_key) = &modal.previewing_id
            && let Some(review) = modal.reviews.get(prev_key)
        {
            let clean = review.findings().is_empty();
            let mut rev_box = tonal_section(p)
                .p(px(12.))
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            text(
                                type_scale::BODY,
                                p.text_primary,
                                format!("{} · 静态安全审阅", review.name()),
                            )
                            .font_weight(weight(600)),
                        )
                        .child(status_pill(
                            p,
                            if clean { Status::Ok } else { Status::Warn },
                            if clean {
                                "安全检查通过".to_string()
                            } else {
                                format!("{} 条风险提示", review.findings().len())
                            },
                        )),
                )
                .child(div().flex().gap(px(6.)).child(mono_chip(
                    p,
                    format!("提交 {}", &review.commit()[..10.min(review.commit().len())]),
                    cx,
                )));

            for f in review.findings().iter().take(6) {
                let ln = f.line.map(|l| format!(":{l}")).unwrap_or_default();
                rev_box = rev_box.child(text(
                    type_scale::SUB,
                    p.warn,
                    format!("• {}{ln} — {}", f.path, f.reason),
                ));
            }

            let mut file_tabs = div().flex().flex_wrap().gap(px(6.));
            for (fi, path) in review.paths().enumerate() {
                let p_str = path.to_string();
                let active = modal.active_file == p_str;
                file_tabs = file_tabs.child(
                    Button::new(SharedString::from(format!("repo-rev-f-{fi}")))
                        .label(p_str.clone())
                        .when(active, |b| b.primary())
                        .when(!active, |b| b.outline())
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(m) = &mut this.modal {
                                m.active_file = p_str.clone();
                            }
                            cx.notify();
                        })),
                );
            }
            rev_box = rev_box.child(file_tabs);

            if let Some(content) = review.file(&modal.active_file) {
                let safe_slice: String = skills::review_text(content).chars().take(6_000).collect();
                rev_box = rev_box.child(
                    bounded_scroll_box("repo-rev-md-content", 180.0)
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(c(p.surface_container_low))
                        .border_1()
                        .border_color(c(p.hairline))
                        .child(mono(p.text_primary, safe_slice, cx)),
                );
            }
            body = body.child(rev_box);
        } else if modal.busy {
            body = body.child(text(
                type_scale::SUB,
                p.text_secondary,
                "正在拉取固定提交并执行静态安全扫描…",
            ));
        }

        if !self.props.agent_columns.is_empty() {
            let mut pills = div().flex().flex_wrap().gap(px(6.));
            for col in self
                .props
                .agent_columns
                .iter()
                .filter(|c| !c.stale_uninstalled)
            {
                let id = col.id.clone();
                let on = modal.selected_agents.contains(&id);
                let hover_bg = state_layer_hover(p, on);
                pills = pills.child(
                    div()
                        .id(SharedString::from(format!("repo-agent-pill-{id}")))
                        .h(px(28.))
                        .px(px(11.))
                        .rounded(px(size::COMPACT_TRACK_RADIUS))
                        .cursor_pointer()
                        .bg(if on {
                            c(p.primary_container)
                        } else {
                            c(p.surface_container_high)
                        })
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .when(on, |d| {
                            d.child(
                                Icon::new(IconName::Check)
                                    .size(px(11.))
                                    .text_color(c(p.on_primary_container)),
                            )
                        })
                        .child(
                            text(
                                type_scale::SUB,
                                if on {
                                    p.on_primary_container
                                } else {
                                    p.text_primary
                                },
                                friendly_tool_label(&id),
                            )
                            .font_weight(weight(if on {
                                600
                            } else {
                                500
                            })),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(m) = &mut this.modal
                                && !m.selected_agents.remove(&id)
                            {
                                m.selected_agents.insert(id.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            body = body
                .child(hairline_h(p))
                .child(text(
                    type_scale::SUB,
                    p.text_primary,
                    "启用到哪些 AI 工具（不选则默认全部可用）",
                ))
                .child(pills);
        }

        if let Some(err) = &modal.error {
            body = body.child(
                div()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(c(p.error_soft))
                    .child(text(type_scale::SUB, p.error, err.clone())),
            );
        }

        let checked_cnt = modal.checked.len();
        div()
            .debug_selector(|| "skills-repo-review-card".to_string())
            .w(px(520.))
            .max_h(px(640.))
            .rounded(px(size::SHEET_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .shadow(shadow_overlay(p))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(20.))
                    .py(px(14.))
                    .border_b_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        format!("{} · 选择技能与安全审阅", modal.repository),
                    ))
                    .child(
                        Button::new("repo-modal-close")
                            .icon(IconName::Close)
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.modal_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(body)
            .child(
                div()
                    .px(px(20.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("repo-modal-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.modal_open = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("repo-modal-confirm")
                            .label(if modal.installing {
                                "正在审阅并写入…".to_string()
                            } else {
                                format!("确认添加已选 ({checked_cnt})")
                            })
                            .primary()
                            .disabled(modal.installing || checked_cnt == 0)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_checked_skills(window, cx);
                            })),
                    ),
            )
    }
}
