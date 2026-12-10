//! 页内可浏览技能库「发现黄页」主视图（`ui/matrix/skills_directory.rs`）。
//!
//! - **打开即有内容（零空白屏）**：挂载时立即触发空查询 `skills-search`，秒出官方精选分类技能推荐；
//! - 支持 6 个主题分类胶囊（`全部 | Rust 与系统 | 前端与界面 | 代码审查 | 测试自动化 | 文档写作`）、`skills.sh` 关键词搜索与 `GitHub 仓库发现`；
//! - **多技能同仓库自动聚合**：同一 `owner/repo` 下的多项技能折叠为一张 **仓库卡片（`选择技能 (N)…`）**；多选清单与静态安全检查弹窗位于 `ui/matrix/skills_repo_sheet.rs`。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tokio::sync::mpsc::unbounded_channel;
use zenpie_agent::skills_discovery as skills;

use super::{MatrixWorkbenchView, WorkbenchProps};
use crate::hub::{Request, Response};
use crate::matrix::Capability;
use crate::matrix::catalog::{
    SkillCatalogEntry, SkillDirectoryCard, SkillTopic, enrich_skill_hit, filter_and_group_skills,
};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{grid_columns, sidebar_collapsed, size, type_scale};
use crate::ui::components::{
    c, empty_state_card, info_pill, scroll_column, shadow_card_hover, shadow_thumb, status_pill,
    subtle_pill, text, weight,
};
use crate::ui::hub_drawer::format_synced_ago;
use crate::ui::motion::{
    ModalSheetSpec, mount_gated_skeleton_cards, presence_modal_sheet, state_layer_hover,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SkillsDiscoverChannel {
    #[default]
    CatalogSearch,
    GitHubRepo,
}

pub(super) struct RepoSelectionModalState {
    pub(super) repository: String,
    pub(super) items: Vec<(String, String, bool)>,
    pub(super) checked: BTreeSet<String>,
    pub(super) repo_discovered: Option<Arc<skills::RepositorySkills>>,
    pub(super) reviews: BTreeMap<String, Arc<skills::Review>>,
    pub(super) previewing_id: Option<String>,
    pub(super) active_file: String,
    pub(super) selected_agents: BTreeSet<String>,
    pub(super) busy: bool,
    pub(super) installing: bool,
    pub(super) error: Option<String>,
}

pub(super) struct SkillsDirectoryView {
    pub(super) props: WorkbenchProps,
    workbench: WeakEntity<MatrixWorkbenchView>,
    channel: SkillsDiscoverChannel,
    topic: SkillTopic,
    search_input: Entity<InputState>,
    repo_input: Entity<InputState>,
    raw_hits: Vec<skills::SearchHit>,
    fetched_at: Option<u64>,
    offline: bool,
    loading: bool,
    pub(super) modal_open: bool,
    pub(super) modal: Option<RepoSelectionModalState>,
    pub(super) notice: Option<String>,
    error: Option<String>,
    pub(super) _task: Option<Task<()>>,
    _sub: Subscription,
}

impl SkillsDirectoryView {
    pub(super) fn new(
        props: WorkbenchProps,
        workbench: WeakEntity<MatrixWorkbenchView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(
                "筛选精选技能，或输入关键词搜索 skills.sh（如 rust、react、playwright）…",
            )
        });
        let repo_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入 GitHub 仓库地址（如 anthropics/skills 或 obra/superpowers）")
        });

        let sub = cx.subscribe_in(
            &search_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change)
                    && this.channel == SkillsDiscoverChannel::CatalogSearch
                {
                    let q = state.read(cx).value().trim().to_string();
                    if q.is_empty() || q.chars().count() >= 2 {
                        this.trigger_search(false, Duration::from_millis(220), window, cx);
                    } else {
                        cx.notify();
                    }
                }
            },
        );

        let mut view = Self {
            props,
            workbench,
            channel: SkillsDiscoverChannel::CatalogSearch,
            topic: SkillTopic::All,
            search_input,
            repo_input,
            raw_hits: Vec::new(),
            fetched_at: None,
            offline: false,
            loading: false,
            modal_open: false,
            modal: None,
            notice: None,
            error: None,
            _task: None,
            _sub: sub,
        };
        view.trigger_search(false, Duration::ZERO, window, cx);
        view
    }

    pub(super) fn sync(&mut self, props: WorkbenchProps, cx: &mut Context<Self>) {
        if self.props != props {
            self.props = props;
            cx.notify();
        }
    }

    pub(super) fn installed_skill_ids(&self) -> BTreeSet<String> {
        self.props
            .rows
            .iter()
            .map(|r| r.assignment.id.clone())
            .collect()
    }

    fn trigger_search(
        &mut self,
        force: bool,
        delay: Duration,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.search_input.read(cx).value().trim().to_string();
        self.loading = true;
        self.error = None;
        let tx = self.props.tx.clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let (reply, mut rx) = unbounded_channel();
            if tx
                .send(Command::Hub {
                    request: Box::new(Request::SkillsSearch { query, force }),
                    reply,
                })
                .is_ok()
            {
                while let Some((done, res)) = rx.recv().await {
                    let _ = this.update_in(cx, |view, _, cx| {
                        view.loading = !done;
                        match res {
                            Ok(Response::SkillsPage(Some(page))) => {
                                view.raw_hits = page.data;
                                view.fetched_at = (page.fetched_at > 0).then_some(page.fetched_at);
                                view.offline = page.offline;
                            }
                            Ok(Response::SkillsPage(None)) if done => {
                                view.raw_hits.clear();
                            }
                            Ok(_) => {}
                            Err(err) => view.error = Some(err),
                        }
                        cx.notify();
                    });
                    if done {
                        return;
                    }
                }
            }
            let _ = this.update_in(cx, |view, _, cx| {
                view.loading = false;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn open_single_skill_review(
        &mut self,
        entry: &SkillCatalogEntry,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let mut checked = BTreeSet::new();
        checked.insert(entry.skill_id.clone());
        self.modal = Some(RepoSelectionModalState {
            repository: entry.repository.clone(),
            items: vec![(entry.skill_id.clone(), entry.name.clone(), entry.installed)],
            checked,
            repo_discovered: None,
            reviews: BTreeMap::new(),
            previewing_id: Some(entry.skill_id.clone()),
            active_file: "SKILL.md".into(),
            selected_agents: BTreeSet::new(),
            busy: true,
            installing: false,
            error: None,
        });
        self.modal_open = true;
        self.discover_into_modal(
            entry.repository.clone(),
            Some(entry.skill_id.clone()),
            window,
            cx,
        );
    }

    fn open_repo_group_sheet(
        &mut self,
        repository: &str,
        skills_list: &[SkillCatalogEntry],
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let mut checked = BTreeSet::new();
        let mut items = Vec::with_capacity(skills_list.len());
        for sk in skills_list {
            if !sk.installed {
                checked.insert(sk.skill_id.clone());
            }
            items.push((sk.skill_id.clone(), sk.name.clone(), sk.installed));
        }
        let first_preview = skills_list.first().map(|s| s.skill_id.clone());
        self.modal = Some(RepoSelectionModalState {
            repository: repository.to_string(),
            items,
            checked,
            repo_discovered: None,
            reviews: BTreeMap::new(),
            previewing_id: first_preview,
            active_file: "SKILL.md".into(),
            selected_agents: BTreeSet::new(),
            busy: true,
            installing: false,
            error: None,
        });
        self.modal_open = true;
        self.discover_into_modal(repository.to_string(), None, window, cx);
    }

    fn discover_arbitrary_repo(&mut self, window: &Window, cx: &mut Context<Self>) {
        let repo = self.repo_input.read(cx).value().trim().to_string();
        if repo.is_empty() {
            self.error = Some("请输入 GitHub 仓库地址（如 anthropics/skills）".into());
            cx.notify();
            return;
        }
        self.modal = Some(RepoSelectionModalState {
            repository: repo.clone(),
            items: Vec::new(),
            checked: BTreeSet::new(),
            repo_discovered: None,
            reviews: BTreeMap::new(),
            previewing_id: None,
            active_file: "SKILL.md".into(),
            selected_agents: BTreeSet::new(),
            busy: true,
            installing: false,
            error: None,
        });
        self.modal_open = true;
        self.discover_into_modal(repo, None, window, cx);
    }

    fn render_skill_or_repo_card(
        &self,
        idx: usize,
        card: &SkillDirectoryCard,
        card_w: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &self.props.palette;
        let hover_shadows = shadow_card_hover(p);

        match card {
            SkillDirectoryCard::Single(entry) => {
                let entry_clone = entry.clone();
                let skill_id_jump = entry.skill_id.clone();
                let wb = self.workbench.clone();
                let gh_href = format!("https://github.com/{}", entry.repository);

                let cta = if entry.installed {
                    Button::new(SharedString::from(format!("sk-card-manage-{idx}")))
                        .label("已添加 · 管理")
                        .outline()
                        .compact()
                        .on_click(move |_, _, cx| {
                            let _ = wb.update(cx, |w, cx| {
                                w.jump_to_assigned_entry(
                                    Capability::Skills,
                                    skill_id_jump.clone(),
                                    cx,
                                );
                            });
                        })
                } else {
                    Button::new(SharedString::from(format!("sk-card-add-{idx}")))
                        .label("审阅并添加…")
                        .primary()
                        .compact()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_single_skill_review(&entry_clone, window, cx);
                        }))
                };

                div()
                    .w(px(card_w))
                    .p(px(16.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.canvas))
                    .border_1()
                    .border_color(c(p.hairline))
                    .hover(move |d| {
                        d.border_color(c(p.border_strong))
                            .shadow(hover_shadows.clone())
                    })
                    .flex()
                    .flex_col()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(
                                text(type_scale::GROUP, p.text_primary, entry.name.clone())
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.))
                                    .when(entry.is_curated, |d| d.child(info_pill(p, "官方精选")))
                                    .child(subtle_pill(p, entry.topic.label()))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("sk-repo-lk-{idx}")))
                                            .cursor_pointer()
                                            .child(text(
                                                type_scale::CAPTION,
                                                p.text_tertiary,
                                                format!("{} ↗", entry.repository),
                                            ))
                                            .on_click(move |_, _, cx| cx.open_url(&gh_href)),
                                    ),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                entry.summary_zh.clone(),
                            )),
                    )
                    .child(div().flex().justify_end().child(cta))
            }
            SkillDirectoryCard::RepoGroup { repository, skills } => {
                let count = skills.len();
                let installed_cnt = skills.iter().filter(|s| s.installed).count();
                let repo_clone = repository.clone();
                let skills_clone = skills.clone();
                let gh_href = format!("https://github.com/{repository}");

                let mut preview_lines = div().flex().flex_col().gap(px(3.));
                for sk in skills.iter().take(3) {
                    preview_lines = preview_lines.child(
                        text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("· {} — {}", sk.name, sk.summary_zh),
                        )
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    );
                }
                if count > 3 {
                    preview_lines = preview_lines.child(text(
                        type_scale::CAPTION,
                        p.text_tertiary,
                        format!("还有 {} 个同仓库技能…", count - 3),
                    ));
                }

                div()
                    .w(px(card_w))
                    .p(px(16.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.canvas))
                    .border_1()
                    .border_color(c(p.hairline))
                    .hover(move |d| {
                        d.border_color(c(p.border_strong))
                            .shadow(hover_shadows.clone())
                    })
                    .flex()
                    .flex_col()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("repo-card-lk-{idx}")))
                                            .cursor_pointer()
                                            .child(
                                                text(
                                                    type_scale::GROUP,
                                                    p.text_primary,
                                                    format!("{repository} ↗"),
                                                )
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis(),
                                            )
                                            .on_click(move |_, _, cx| cx.open_url(&gh_href)),
                                    )
                                    .child(info_pill(p, format!("{count} 个技能"))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(subtle_pill(p, "多技能聚合仓库"))
                                    .when(installed_cnt > 0, |d| {
                                        d.child(status_pill(
                                            p,
                                            Status::Ok,
                                            format!("已添加 {installed_cnt}/{count}"),
                                        ))
                                    }),
                            )
                            .child(preview_lines),
                    )
                    .child(
                        div().flex().justify_end().child(
                            Button::new(SharedString::from(format!("repo-card-open-{idx}")))
                                .label(format!("选择技能 ({count})…"))
                                .primary()
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_repo_group_sheet(
                                        &repo_clone,
                                        &skills_clone,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                    )
            }
        }
    }
}

impl Render for SkillsDirectoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.props.palette;
        let thumb = shadow_thumb(&p);

        let channel_switch = div()
            .flex()
            .p(px(size::TRACK_PADDING))
            .gap(px(2.))
            .rounded(px(size::COMPACT_TRACK_RADIUS))
            .bg(c(p.segment_track))
            .children(
                [
                    ("精选推荐与 skills.sh", SkillsDiscoverChannel::CatalogSearch),
                    ("GitHub 仓库发现", SkillsDiscoverChannel::GitHubRepo),
                ]
                .into_iter()
                .enumerate()
                .map(|(idx, (lbl, ch))| {
                    let active = self.channel == ch;
                    let shadows = thumb.clone();
                    div()
                        .id(SharedString::from(format!("skills-dir-ch-{idx}")))
                        .h(px(26.))
                        .px(px(11.))
                        .rounded(px(size::COMPACT_CONTROL_RADIUS))
                        .cursor_pointer()
                        .when(active, move |d| d.bg(c(p.segment_thumb)).shadow(shadows))
                        .flex()
                        .items_center()
                        .child(
                            text(
                                type_scale::SUB,
                                if active {
                                    p.text_primary
                                } else {
                                    p.text_secondary
                                },
                                lbl,
                            )
                            .font_weight(weight(if active {
                                600
                            } else {
                                500
                            })),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.channel = ch;
                            if ch == SkillsDiscoverChannel::CatalogSearch
                                && this.raw_hits.is_empty()
                            {
                                this.trigger_search(false, Duration::ZERO, window, cx);
                            }
                            cx.notify();
                        }))
                }),
            );

        let mut topic_chips = div().flex().flex_wrap().items_center().gap(px(6.));
        for tp in SkillTopic::ALL {
            let active = self.topic == tp;
            let hover_bg = state_layer_hover(&p, active);
            topic_chips = topic_chips.child(
                div()
                    .id(SharedString::from(format!("skills-topic-{}", tp.code())))
                    .debug_selector({
                        let code = tp.code();
                        move || format!("skills-topic-{code}")
                    })
                    .h(px(28.))
                    .px(px(12.))
                    .rounded(px(size::COMPACT_TRACK_RADIUS))
                    .cursor_pointer()
                    .bg(if active {
                        c(p.primary_container)
                    } else {
                        c(p.surface_container)
                    })
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .child(
                        text(
                            type_scale::SUB,
                            if active {
                                p.on_primary_container
                            } else {
                                p.text_secondary
                            },
                            tp.label(),
                        )
                        .font_weight(weight(if active {
                            600
                        } else {
                            500
                        })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.topic = tp;
                        cx.notify();
                    })),
            );
        }

        let input_row = if self.channel == SkillsDiscoverChannel::GitHubRepo {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(div().flex_1().child(Input::new(&self.repo_input)))
                .child(
                    Button::new("skills-gh-discover-btn")
                        .label("查找仓库技能")
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.discover_arbitrary_repo(window, cx);
                        })),
                )
        } else {
            let sync_note = self.fetched_at.map(|_| {
                let ago = format_synced_ago(self.fetched_at);
                if self.offline {
                    format!("离线缓存 · {ago}")
                } else {
                    ago
                }
            });
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(div().flex_1().child(Input::new(&self.search_input)))
                .when_some(sync_note, |d, note| {
                    d.child(text(type_scale::CAPTION, p.text_tertiary, note))
                })
                .child(
                    Button::new("skills-dir-refresh")
                        .label("刷新")
                        .icon(IconName::RefreshCw)
                        .outline()
                        .compact()
                        .disabled(self.loading)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.trigger_search(true, Duration::ZERO, window, cx);
                        })),
                )
        };

        let header = div()
            .w_full()
            .flex_shrink_0()
            .px(px(24.))
            .py(px(14.))
            .border_b_1()
            .border_color(c(p.hairline))
            .bg(c(p.surface_container_low))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(channel_switch),
            )
            .child(input_row)
            .when(self.channel == SkillsDiscoverChannel::CatalogSearch, |d| {
                d.child(topic_chips)
            });

        let vp_w = f32::from(window.viewport_size().width);
        let sb_w = if sidebar_collapsed(vp_w) {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let avail = (vp_w - sb_w - 58.0).max(340.0);
        let mut cols = grid_columns(vp_w).clamp(1, 3);
        let calc_w = |n: usize| ((avail - size::GRID_GAP * (n as f32 - 1.0)) / n as f32).floor();
        while cols > 1 && calc_w(cols) < 280.0 {
            cols -= 1;
        }
        let card_w = calc_w(cols);

        let installed = self.installed_skill_ids();
        let enriched: Vec<SkillCatalogEntry> = self
            .raw_hits
            .iter()
            .map(|h| enrich_skill_hit(h, None, None, &installed))
            .collect();
        let local_q = if self.search_input.read(cx).value().trim().chars().count() == 1 {
            self.search_input.read(cx).value().trim().to_string()
        } else {
            String::new()
        };
        let grouped_cards = filter_and_group_skills(&enriched, self.topic, &local_q);

        let mut content = scroll_column("skills-directory-scroll")
            .px(px(24.))
            .pt(px(16.))
            .gap(px(14.));

        if let Some(msg) = &self.notice {
            content = content.child(status_pill(&p, Status::Ok, msg.clone()));
        }
        if let Some(err) = &self.error {
            content = content.child(status_pill(&p, Status::Error, err.clone()));
        }

        if let Some(skel) =
            mount_gated_skeleton_cards(&p, 6, card_w, self.loading, self.raw_hits.is_empty())
        {
            content = content.child(skel);
        } else if grouped_cards.is_empty() {
            content = content.child(empty_state_card(
                &p,
                IconName::BookOpen,
                "未找到匹配的技能",
                "可切换上方主题标签，或切至「GitHub 仓库发现」直接输入 owner/repo 拉取任意开源技能仓库。",
                None,
            ));
        } else {
            let mut grid = div().w_full().flex().flex_wrap().gap(px(size::GRID_GAP));
            for (idx, card) in grouped_cards.iter().enumerate() {
                grid = grid.child(self.render_skill_or_repo_card(idx, card, card_w, cx));
            }
            content = content.child(grid);
        }

        let repo_modal = presence_modal_sheet(
            ModalSheetSpec {
                presence_id: "skills-repo-review-sheet",
                backdrop_id: "skills-repo-review-backdrop",
                is_open: self.modal_open,
                top_pad: 40.0,
                palette: &p,
            },
            window,
            cx,
            |this, _, _, cx| {
                this.modal_open = false;
                cx.notify();
            },
            |window, cx| self.build_repo_modal_card(window, cx),
        );

        div()
            .debug_selector(|| "skills-yellow-pages-root".to_string())
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(content)
            .when_some(repo_modal, |d, el| d.child(el))
    }
}
