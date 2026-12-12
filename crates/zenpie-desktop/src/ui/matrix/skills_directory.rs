//! 页内可浏览技能库「发现黄页」主视图（`ui/matrix/skills_directory.rs`）。
//!
//! - **打开即有内容（零空白屏）**：默认预置精选推荐技能并在挂载时后台同步 `skills.sh`；
//! - **单一发现入口**：一个输入框同时支持筛选精选/`skills.sh` 与直接输入 `owner/repo` / GitHub 仓库地址拉取；
//! - **多技能同仓库自动聚合**：同一 `owner/repo` 下的多项技能折叠为一张 **仓库卡片（`选择技能 (N)…`）**；多选清单与静态安全检查弹窗位于 `ui/matrix/skills_repo_sheet.rs`。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_agent::skills_discovery as skills;

use super::{MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::hub::{Request, Response};
use crate::matrix::Capability;
use crate::matrix::catalog::{
    SkillCatalogEntry, SkillDirectoryCard, SkillTopic, default_curated_skill_hits,
    enrich_skill_hit, filter_and_group_skills,
};
use crate::matrix::paste::{RecognizedPaste, recognize_paste_input};
use crate::pages::Status;
use crate::tokens::{grid_columns, sidebar_collapsed, size, type_scale};
use crate::ui::components::{
    c, empty_state_card, hairline_h, info_pill, label, pointer_on_hover, scroll_column,
    status_pill, subtle_pill,
};
use crate::ui::hub_drawer::{HubStream, format_synced_ago, open_external_url};
use crate::ui::motion::{card_hover_shadow, mount_gated_skeleton_cards};

pub(super) const SKILLS_REPO_SHEET_KEY: &str = "skills-repo-review-sheet";

fn parse_github_repo_query(raw: &str) -> Option<(String, Option<String>)> {
    match recognize_paste_input(raw, Capability::Skills) {
        Ok(RecognizedPaste::SkillRepository { repository, skill }) => Some((repository, skill)),
        _ => None,
    }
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

pub(super) enum SkillsHubOp {
    Search { query_is_empty: bool },
    Discover { installed: BTreeSet<String> },
    Review { item_key: String },
}

pub(super) struct SkillsDirectoryState {
    pub(super) initialized: bool,
    pub(super) query: String,
    pub(super) debounce_deadline: Option<Instant>,
    pub(super) raw_hits: Vec<skills::SearchHit>,
    pub(super) fetched_at: Option<u64>,
    pub(super) offline: bool,
    pub(super) loading: bool,
    pub(super) modal: Option<RepoSelectionModalState>,
    pub(super) notice: Option<String>,
    pub(super) error: Option<String>,
    pub(super) active_stream: Option<(SkillsHubOp, HubStream)>,
    pub(super) batch_install_rx: Option<mpsc::Receiver<(usize, Option<String>)>>,
}

impl Default for SkillsDirectoryState {
    fn default() -> Self {
        Self {
            initialized: false,
            query: String::new(),
            debounce_deadline: None,
            raw_hits: default_curated_skill_hits(),
            fetched_at: None,
            offline: false,
            loading: false,
            modal: None,
            notice: None,
            error: None,
            active_stream: None,
            batch_install_rx: None,
        }
    }
}

impl SkillsDirectoryState {
    pub(super) fn installed_skill_ids(props: &WorkbenchProps) -> BTreeSet<String> {
        props.rows.iter().map(|r| r.assignment.id.clone()).collect()
    }

    pub(super) fn start_search(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps, force: bool) {
        self.debounce_deadline = None;
        let query = self.query.trim().to_string();
        let query_is_empty = query.is_empty();
        self.loading = true;
        self.error = None;
        match HubStream::send(
            &props.tx,
            ui.waker(),
            Request::SkillsSearch { query, force },
        ) {
            Ok(stream) => {
                self.active_stream = Some((SkillsHubOp::Search { query_is_empty }, stream));
            }
            Err(err) => {
                self.loading = false;
                if query_is_empty && self.raw_hits.is_empty() {
                    self.raw_hits = default_curated_skill_hits();
                }
                self.error = Some(err);
            }
        }
    }

    pub(super) fn poll_async(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        if !self.initialized {
            self.initialized = true;
            self.start_search(ui, props, false);
        }

        if let Some(deadline) = self.debounce_deadline {
            let now = Instant::now();
            if now >= deadline {
                self.start_search(ui, props, false);
            } else {
                ui.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }

        if let Some(rx) = &self.batch_install_rx {
            match rx.try_recv() {
                Ok((added_count, last_err)) => {
                    self.batch_install_rx = None;
                    if let Some(m) = &mut self.modal {
                        m.installing = false;
                    }
                    if added_count > 0 {
                        self.modal = None;
                        ui.close_dialog(SKILLS_REPO_SHEET_KEY);
                        self.notice = Some(format!("已成功添加 {added_count} 个技能至技能库"));
                    } else if let Some(err) = last_err
                        && let Some(m) = &mut self.modal
                    {
                        m.error = Some(err);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.batch_install_rx = None;
                    if let Some(m) = &mut self.modal {
                        m.installing = false;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        let Some((op, stream)) = self.active_stream.take() else {
            return;
        };
        let (events, disconnected) = stream.drain();
        let mut finished = false;
        let mut auto_review: Option<(Arc<skills::RepositorySkills>, String)> = None;

        for (done, res) in events {
            if done {
                finished = true;
            }
            match &op {
                SkillsHubOp::Search { query_is_empty } => {
                    self.loading = !done;
                    match res {
                        Ok(Response::SkillsPage(Some(page))) => {
                            self.raw_hits = if *query_is_empty && page.data.is_empty() {
                                default_curated_skill_hits()
                            } else {
                                page.data
                            };
                            self.fetched_at = (page.fetched_at > 0).then_some(page.fetched_at);
                            self.offline = page.offline;
                        }
                        Ok(Response::SkillsPage(None)) if done => {
                            if *query_is_empty {
                                self.raw_hits = default_curated_skill_hits();
                            } else {
                                self.raw_hits.clear();
                            }
                        }
                        Ok(_) => {}
                        Err(err) => {
                            if *query_is_empty && self.raw_hits.is_empty() {
                                self.raw_hits = default_curated_skill_hits();
                            }
                            self.error = Some(err);
                        }
                    }
                }
                SkillsHubOp::Discover { installed } => {
                    if let Some(modal) = &mut self.modal {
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
                                    auto_review = Some((repo_arc, target_id));
                                }
                            }
                            Ok(_) => {}
                            Err(err) => modal.error = Some(err),
                        }
                    }
                }
                SkillsHubOp::Review { item_key } => {
                    if let Some(modal) = &mut self.modal {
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
                }
            }
        }

        if !finished && !disconnected {
            self.active_stream = Some((op, stream));
        } else if disconnected && !finished {
            self.loading = false;
            if let Some(modal) = &mut self.modal {
                modal.busy = false;
            }
        }

        if let Some((repo, target_id)) = auto_review {
            self.load_candidate_review(ui, props, repo, target_id);
        }
    }

    fn open_single_skill_review(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        entry: &SkillCatalogEntry,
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
        ui.open_dialog(SKILLS_REPO_SHEET_KEY);
        self.discover_into_modal(
            ui,
            props,
            entry.repository.clone(),
            Some(entry.skill_id.clone()),
        );
    }

    fn open_repo_group_sheet(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        repository: &str,
        skills_list: &[SkillCatalogEntry],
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
        ui.open_dialog(SKILLS_REPO_SHEET_KEY);
        self.discover_into_modal(ui, props, repository.to_string(), None);
    }

    fn discover_repo_from_input(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        let raw = self.query.trim().to_string();
        let Some((repo, skill_hint)) = parse_github_repo_query(&raw) else {
            self.error = Some("请输入 GitHub 仓库地址（如 anthropics/skills）".into());
            return;
        };
        self.error = None;
        self.modal = Some(RepoSelectionModalState {
            repository: repo.clone(),
            items: Vec::new(),
            checked: BTreeSet::new(),
            repo_discovered: None,
            reviews: BTreeMap::new(),
            previewing_id: skill_hint.clone(),
            active_file: "SKILL.md".into(),
            selected_agents: BTreeSet::new(),
            busy: true,
            installing: false,
            error: None,
        });
        ui.open_dialog(SKILLS_REPO_SHEET_KEY);
        self.discover_into_modal(ui, props, repo, skill_hint);
    }
}

impl MatrixWorkbenchState {
    pub(super) fn render_skills_directory_tab(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        _effects: &mut Vec<MatrixSideEffect>,
    ) {
        self.skills_directory.poll_async(ui, props);

        let p = props.palette;
        let query_val = self.skills_directory.query.trim().to_string();
        let repo_match = parse_github_repo_query(&query_val);
        let sync_note = self.skills_directory.fetched_at.map(|_| {
            let ago = format_synced_ago(self.skills_directory.fetched_at);
            if self.skills_directory.offline {
                format!("离线缓存 · {ago}")
            } else {
                ago
            }
        });

        let mut trigger_discover = false;
        let mut trigger_refresh = false;
        let mut trigger_search_now = false;
        let mut open_single: Option<SkillCatalogEntry> = None;
        let mut open_repo_group: Option<(String, Vec<SkillCatalogEntry>)> = None;
        let mut jump_manage_id: Option<String> = None;

        // Single-row unified search / GitHub owner/repo input bar
        ui.row()
            .w_fill()
            .px(24.0)
            .py(14.0)
            .bg(c(p.surface_container_low))
            .items_center()
            .gap(10.0)
            .children(|ui| {
                let resp = ui
                    .text_input(&mut self.skills_directory.query)
                    .placeholder(
                        "搜索精选或 skills.sh，也可直接输入 owner/repo 或 GitHub 地址拉取…",
                    )
                    .icon(IconName::Search)
                    .clearable()
                    .w_fill()
                    .response();

                if resp.changed() {
                    let q = self.skills_directory.query.trim();
                    if parse_github_repo_query(q).is_none()
                        && (q.is_empty() || q.chars().count() >= 2)
                    {
                        self.skills_directory.debounce_deadline =
                            Some(Instant::now() + Duration::from_millis(220));
                        ui.request_repaint_after(Duration::from_millis(220));
                    }
                }
                if resp.submitted() {
                    let q = self.skills_directory.query.trim();
                    if parse_github_repo_query(q).is_some() {
                        trigger_discover = true;
                    } else {
                        trigger_search_now = true;
                    }
                }

                if let Some(note) = sync_note {
                    label(ui, type_scale::CAPTION, p.text_tertiary, note);
                }

                if repo_match.is_some() && ui.button("查找仓库技能").primary().small().clicked()
                {
                    trigger_discover = true;
                }

                if ui
                    .button("刷新")
                    .icon(IconName::Refresh)
                    .outline()
                    .small()
                    .disabled(self.skills_directory.loading)
                    .clicked()
                {
                    trigger_refresh = true;
                }
            });
        hairline_h(ui, &p);

        // Responsive card width
        let (vp_w, _) = ui.window_size();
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

        let installed = SkillsDirectoryState::installed_skill_ids(props);
        let enriched: Vec<SkillCatalogEntry> = self
            .skills_directory
            .raw_hits
            .iter()
            .map(|h| enrich_skill_hit(h, None, None, &installed))
            .collect();
        let local_q = if repo_match.is_none()
            && (query_val.chars().count() == 1
                || (self.skills_directory.loading && !query_val.is_empty()))
        {
            query_val
        } else {
            String::new()
        };
        let grouped_cards = filter_and_group_skills(&enriched, SkillTopic::All, &local_q);

        #[cfg(test)]
        {
            self.test_probes.skills_dir_card_count = grouped_cards.len();
        }

        scroll_column(ui)
            .px(24.0)
            .pt(16.0)
            .gap(14.0)
            .children(|ui| {
                if let Some(msg) = &self.skills_directory.notice {
                    ui.row().children(|ui| status_pill(ui, &p, Status::Ok, msg));
                }
                if let Some(err) = &self.skills_directory.error {
                    ui.row()
                        .children(|ui| status_pill(ui, &p, Status::Error, err));
                }

                if self.skills_directory.loading && self.skills_directory.raw_hits.is_empty() {
                    mount_gated_skeleton_cards(ui, &p, 6, card_w, true, true);
                } else if grouped_cards.is_empty() {
                    empty_state_card(
                        ui,
                        &p,
                        IconName::FileText,
                        "未找到匹配的技能",
                        "可输入其他关键词搜索，或直接输入 owner/repo / GitHub 仓库地址点击「查找仓库技能」拉取。",
                        |_| {},
                    );
                } else {
                    let (hover_blur, hover_oy, hover_col) = card_hover_shadow(&p);
                    ui.grid_cols(cols as u32)
                        .w_fill()
                        .gap(size::GRID_GAP)
                        .items_stretch()
                        .children(|ui| {
                            for (idx, card) in grouped_cards.iter().enumerate() {
                                ui.key(("skills-dir-card", idx), |ui| match card {
                                    SkillDirectoryCard::Single(entry) => {
                                        let gh_href =
                                            format!("https://github.com/{}", entry.repository);
                                        ui.column()
                                            .w_fill()
                                            .p(16.0)
                                        .rounded(size::CARD_RADIUS)
                                        .bg(c(p.canvas))
                                        .border(1.0, c(p.hairline))
                                        .hover(|s| {
                                            s.border(1.0, c(p.border_strong))
                                                .shadow(hover_blur, hover_oy, hover_col)
                                        })
                                        .justify_between()
                                        .gap(12.0)
                                        .children(|ui| {
                                            ui.column().w_fill().gap(8.0).children(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::GROUP,
                                                    p.text_primary,
                                                    &entry.name,
                                                )
                                                .truncate();
                                                ui.row()
                                                    .w_fill()
                                                    .flex_wrap()
                                                    .items_center()
                                                    .gap(6.0)
                                                    .children(|ui| {
                                                        if entry.is_curated {
                                                            info_pill(ui, &p, "官方精选");
                                                        }
                                                        subtle_pill(ui, &p, entry.topic.label());
                                                        let (_, lk_resp) = ui
                                                            .row()
                                                            .children_with_response(|ui| {
                                                                label(
                                                                    ui,
                                                                    type_scale::CAPTION,
                                                                    p.text_tertiary,
                                                                    format!("{} ↗", entry.repository),
                                                                );
                                                            });
                                                        pointer_on_hover(ui, &lk_resp);
                                                        if lk_resp.clicked() {
                                                            open_external_url(&gh_href);
                                                        }
                                                    });
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    p.text_secondary,
                                                    &entry.summary_zh,
                                                );
                                            });
                                            ui.row().w_fill().justify_end().children(|ui| {
                                                if entry.installed {
                                                    if ui
                                                        .button("已添加 · 管理")
                                                        .outline()
                                                        .small()
                                                        .clicked()
                                                    {
                                                        jump_manage_id = Some(entry.skill_id.clone());
                                                    }
                                                } else if ui
                                                    .button("审阅并添加…")
                                                    .primary()
                                                    .small()
                                                    .clicked()
                                                {
                                                    open_single = Some(entry.clone());
                                                }
                                            });
                                        });
                                }
                                SkillDirectoryCard::RepoGroup { repository, skills } => {
                                    let count = skills.len();
                                    let installed_cnt =
                                        skills.iter().filter(|s| s.installed).count();
                                    let gh_href = format!("https://github.com/{repository}");
                                    ui.column()
                                        .w_fill()
                                        .p(16.0)
                                        .rounded(size::CARD_RADIUS)
                                        .bg(c(p.canvas))
                                        .border(1.0, c(p.hairline))
                                        .hover(|s| {
                                            s.border(1.0, c(p.border_strong))
                                                .shadow(hover_blur, hover_oy, hover_col)
                                        })
                                        .justify_between()
                                        .gap(12.0)
                                        .children(|ui| {
                                            ui.column().w_fill().gap(8.0).children(|ui| {
                                                ui.row()
                                                    .w_fill()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(8.0)
                                                    .children(|ui| {
                                                        let (_, lk_resp) = ui
                                                            .row()
                                                            .w_fill()
                                                            .children_with_response(|ui| {
                                                                label(
                                                                    ui,
                                                                    type_scale::GROUP,
                                                                    p.text_primary,
                                                                    format!("{repository} ↗"),
                                                                )
                                                                .truncate();
                                                            });
                                                        pointer_on_hover(ui, &lk_resp);
                                                        if lk_resp.clicked() {
                                                            open_external_url(&gh_href);
                                                        }
                                                        info_pill(ui, &p, format!("{count} 个技能"));
                                                    });

                                                ui.row()
                                                    .w_fill()
                                                    .flex_wrap()
                                                    .items_center()
                                                    .gap(6.0)
                                                    .children(|ui| {
                                                        subtle_pill(ui, &p, "多技能聚合仓库");
                                                        if installed_cnt > 0 {
                                                            status_pill(
                                                                ui,
                                                                &p,
                                                                Status::Ok,
                                                                format!("已添加 {installed_cnt}/{count}"),
                                                            );
                                                        }
                                                    });

                                                ui.column().w_fill().gap(3.0).children(|ui| {
                                                    for sk in skills.iter().take(3) {
                                                        label(
                                                            ui,
                                                            type_scale::SUB,
                                                            p.text_secondary,
                                                            format!("· {} — {}", sk.name, sk.summary_zh),
                                                        )
                                                        .truncate();
                                                    }
                                                    if count > 3 {
                                                        label(
                                                            ui,
                                                            type_scale::CAPTION,
                                                            p.text_tertiary,
                                                            format!("还有 {} 个同仓库技能…", count - 3),
                                                        );
                                                    }
                                                });
                                            });
                                            ui.row().w_fill().justify_end().children(|ui| {
                                                if ui
                                                    .button(format!("选择技能 ({count})…"))
                                                    .primary()
                                                    .small()
                                                    .clicked()
                                                {
                                                    open_repo_group = Some((
                                                        repository.clone(),
                                                        skills.clone(),
                                                    ));
                                                }
                                            });
                                        });
                                }
                            });
                        }
                    });
                }
            });

        if trigger_discover {
            self.skills_directory.discover_repo_from_input(ui, props);
        } else if trigger_refresh {
            self.skills_directory.start_search(ui, props, true);
        } else if trigger_search_now {
            self.skills_directory.start_search(ui, props, false);
        }

        if let Some(entry) = open_single {
            self.skills_directory
                .open_single_skill_review(ui, props, &entry);
        } else if let Some((repo, list)) = open_repo_group {
            self.skills_directory
                .open_repo_group_sheet(ui, props, &repo, &list);
        }

        if let Some(skill_id) = jump_manage_id {
            self.jump_to_assigned_entry(ui, Capability::Skills, skill_id);
        }

        // Render 520px repo selection & security review sheet if active
        self.skills_directory.render_repo_sheet(ui, props);
    }
}
