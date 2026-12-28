use super::catalog_ui::{
    MarketplaceCardSpec, catalog_grid_metrics, category_icon, directory_status_banners,
    marketplace_section_header, render_marketplace_card,
};
use super::{MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    empty_state_card, info_pill, label, scroll_column, status_pill, subtle_pill, tonal_section,
    weight,
};
use crate::ui::motion::mount_gated_skeleton_cards;
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::hub::{Request, Response};
use desktop_model::matrix::Capability;
use desktop_model::matrix::catalog::{
    SkillCatalogEntry, SkillDirectoryCard, default_curated_skill_hits, enrich_skill_hit,
    filter_and_group_skills,
};
use desktop_model::matrix::paste::looks_like_paste_shortcut;
use desktop_model::pages::Status;
use desktop_model::session::{HubStream, PendingReply};
use desktop_model::tokens::{Palette, size, type_scale};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;
use zenpie_api::{RepositorySkillsDto, SearchHit, SkillReviewDto, SkillsBatchInstallResponse};

pub struct RepoSelectionModalState {
    pub repository: String,
    pub items: Vec<(String, String, bool)>,
    pub checked: BTreeSet<String>,
    pub repo_discovered: Option<Arc<RepositorySkillsDto>>,
    pub reviews: BTreeMap<String, Arc<SkillReviewDto>>,
    pub previewing_id: Option<String>,
    pub active_file: String,
    pub selected_agents: BTreeSet<String>,
    pub busy: bool,
    pub installing: bool,
    pub error: Option<String>,
}

pub enum SkillsActionOp {
    Discover { installed: BTreeSet<String> },
    Review { item_key: String },
    Confirm,
}

#[derive(Default)]
pub struct SkillsDirectoryState {
    pub initialized: bool,
    pub query: String,
    pub topic_code: String,
    pub hide_installed: bool,
    pub visible_limit: usize,
    pub debounce_deadline: Option<Instant>,
    pub raw_hits: Vec<SearchHit>,
    pub fetched_at: Option<u64>,
    pub offline: bool,
    pub loading: bool,
    pub modal: Option<RepoSelectionModalState>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub search_stream: Option<(bool, HubStream)>,
    pub action_stream: Option<(SkillsActionOp, HubStream)>,
    pub batch_install_rx: Option<PendingReply<Result<SkillsBatchInstallResponse, String>>>,
}

impl SkillsDirectoryState {
    pub fn has_pending_stream(&self) -> bool {
        self.search_stream.is_some()
            || self.action_stream.is_some()
            || self.batch_install_rx.is_some()
    }

    pub fn installed_skill_ids(props: &WorkbenchProps) -> BTreeSet<String> {
        props.rows.iter().map(|r| r.assignment.id.clone()).collect()
    }

    pub fn start_search(&mut self, _ui: &mut Ui<'_>, props: &WorkbenchProps, force: bool) {
        self.debounce_deadline = None;
        let query = self.query.trim().to_string();
        let query_is_empty = query.is_empty();
        self.loading = true;
        self.error = None;
        match props.tx.hub(Request::SkillsSearch { query, force }) {
            Ok(stream) => {
                self.search_stream = Some((query_is_empty, stream));
            }
            Err(err) => {
                self.loading = false;
                if query_is_empty && self.raw_hits.is_empty() {
                    self.raw_hits = default_curated_skill_hits(&props.skills_curated_meta);
                }
                self.error = Some(err);
            }
        }
    }

    pub fn poll_async(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        if self.raw_hits.is_empty()
            && self.query.trim().is_empty()
            && !props.skills_curated_meta.entries.is_empty()
        {
            self.raw_hits = default_curated_skill_hits(&props.skills_curated_meta);
        }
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

        if let Some(outcome) = self.batch_install_rx.as_ref().and_then(PendingReply::poll) {
            self.batch_install_rx = None;
            if let Some(m) = &mut self.modal {
                m.installing = false;
            }
            match outcome {
                Ok(Ok(res)) => {
                    let added_count = res.installed.len();
                    let last_err = res.failed.first().cloned();
                    if added_count > 0 {
                        self.modal = None;
                        self.notice = Some(format!("已成功安装 {added_count} 个技能至技能库"));
                    } else if let Some(err) = last_err
                        && let Some(m) = &mut self.modal
                    {
                        m.error = Some(err);
                    }
                }
                Ok(Err(err)) => {
                    if let Some(m) = &mut self.modal {
                        m.error = Some(err);
                    }
                }
                Err(()) => {}
            }
        }

        if let Some((query_is_empty, stream)) = self.search_stream.take() {
            let (events, disconnected) = stream.drain();
            let mut finished = false;
            for (done, res) in events {
                if done {
                    finished = true;
                }
                self.loading = !done;
                match res {
                    Ok(Response::SkillsPage(Some(page))) => {
                        self.raw_hits = if query_is_empty && page.data.is_empty() {
                            default_curated_skill_hits(&props.skills_curated_meta)
                        } else {
                            page.data
                        };
                        self.fetched_at = (page.fetched_at > 0).then_some(page.fetched_at);
                        self.offline = page.offline;
                    }
                    Ok(Response::SkillsPage(None)) if done => {
                        if query_is_empty {
                            self.raw_hits = default_curated_skill_hits(&props.skills_curated_meta);
                        } else {
                            self.raw_hits.clear();
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        if query_is_empty && self.raw_hits.is_empty() {
                            self.raw_hits = default_curated_skill_hits(&props.skills_curated_meta);
                        }
                        self.error = Some(err);
                    }
                }
            }
            if !finished && !disconnected {
                self.search_stream = Some((query_is_empty, stream));
            } else if disconnected && !finished {
                self.loading = false;
            }
        }

        let Some((op, stream)) = self.action_stream.take() else {
            return;
        };
        let (events, disconnected) = stream.drain();
        let mut finished = false;
        let mut auto_review: Option<(Arc<RepositorySkillsDto>, String)> = None;

        for (done, res) in events {
            if done {
                finished = true;
            }
            match &op {
                SkillsActionOp::Discover { installed } => {
                    if let Some(modal) = &mut self.modal {
                        if done {
                            modal.busy = false;
                        }
                        match res {
                            Ok(Response::SkillsReview(rev)) => {
                                let derived_key = rev
                                    .subpath
                                    .rsplit('/')
                                    .next()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(&rev.name)
                                    .to_string();
                                let key = if modal.items.len() == 1 {
                                    modal.items[0].0.clone()
                                } else {
                                    if modal.items.is_empty() {
                                        let is_inst = installed.contains(&rev.name);
                                        modal.items.push((
                                            derived_key.clone(),
                                            rev.name.clone(),
                                            is_inst,
                                        ));
                                        if !is_inst {
                                            modal.checked.insert(derived_key.clone());
                                        }
                                    }
                                    derived_key
                                };
                                modal.previewing_id = Some(key.clone());
                                modal.reviews.insert(key, Arc::new(rev));
                            }
                            Ok(Response::SkillsCandidates(repo_arc)) => {
                                if modal.items.is_empty() {
                                    for cand in &repo_arc.candidates {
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
                                let repo_arc = Arc::new(repo_arc);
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
                SkillsActionOp::Review { item_key } => {
                    if let Some(modal) = &mut self.modal {
                        if done {
                            modal.busy = false;
                        }
                        match res {
                            Ok(Response::SkillsReview(rev)) => {
                                modal.reviews.insert(item_key.clone(), Arc::new(rev));
                            }
                            Ok(_) => {}
                            Err(err) => modal.error = Some(err),
                        }
                    }
                }
                SkillsActionOp::Confirm => {
                    if let Some(modal) = &mut self.modal
                        && done
                    {
                        modal.installing = false;
                    }
                    match res {
                        Ok(Response::Added(msg)) => {
                            self.modal = None;
                            self.notice = Some(msg);
                        }
                        Ok(_) => {}
                        Err(err) => {
                            if let Some(modal) = &mut self.modal {
                                modal.error = Some(err);
                            } else {
                                self.error = Some(err);
                            }
                        }
                    }
                }
            }
        }

        if !finished && !disconnected {
            self.action_stream = Some((op, stream));
        } else if disconnected
            && !finished
            && let Some(modal) = &mut self.modal
        {
            modal.busy = false;
            modal.installing = false;
        }

        if let Some((repo, target_id)) = auto_review {
            self.load_candidate_review(ui, props, repo, target_id);
        }
    }

    pub fn open_single_skill_review(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        entry: &SkillCatalogEntry,
    ) {
        let mut checked = BTreeSet::new();
        if !entry.installed {
            checked.insert(entry.skill_id.clone());
        }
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
        self.discover_into_modal(
            ui,
            props,
            entry.repository.clone(),
            Some(entry.skill_id.clone()),
        );
    }

    pub fn open_repo_group_sheet(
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
        self.discover_into_modal(ui, props, repository.to_string(), None);
    }
}

fn matches_skill_filters(entry: &SkillCatalogEntry, topic_code: &str, query: &str) -> bool {
    if !topic_code.is_empty()
        && !topic_code.eq_ignore_ascii_case("all")
        && !entry.topic_code.eq_ignore_ascii_case(topic_code)
    {
        return false;
    }
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();
    if tokens.is_empty() {
        return true;
    }
    let hay = format!(
        "{} {} {} {} {}",
        entry.name.to_lowercase(),
        entry.skill_id.to_lowercase(),
        entry.repository.to_lowercase(),
        entry.topic_label.to_lowercase(),
        entry.summary_zh.to_lowercase()
    );
    tokens.iter().all(|t| hay.contains(t))
}

fn render_single_skill_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    entry: &SkillCatalogEntry,
    jump_manage_id: &mut Option<String>,
    open_single: &mut Option<SkillCatalogEntry>,
) {
    let gh_href = format!("https://github.com/{}", entry.repository);
    render_marketplace_card(
        ui,
        p,
        MarketplaceCardSpec {
            icon: category_icon(Capability::Skills, &entry.topic_code),
            emphasized_icon: entry.is_curated || entry.installed,
            title: &entry.name,
            subtitle: Some(&entry.repository),
            subtitle_href: Some(&gh_href),
            description: &entry.summary_zh,
            featured: entry.is_curated,
            installed_badge: entry.installed.then_some("已安装"),
        },
        |_| {},
        |_| {},
        |ui| {
            subtle_pill(ui, p, &entry.topic_label);
            if !entry.is_curated {
                subtle_pill(ui, p, "GitHub");
            }
        },
        |ui| {
            if entry.installed {
                if ui.button("管理").outline().clicked() {
                    *jump_manage_id = Some(entry.skill_id.clone());
                }
            } else if ui.button("审阅安装").primary().clicked() {
                *open_single = Some(entry.clone());
            }
        },
    );
}

fn render_repo_group_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    repository: &str,
    skills: &[SkillCatalogEntry],
    open_repo_group: &mut Option<(String, Vec<SkillCatalogEntry>)>,
) {
    let count = skills.len();
    let installed_cnt = skills.iter().filter(|s| s.installed).count();
    let gh_href = format!("https://github.com/{repository}");
    let all_installed = installed_cnt == count && count > 0;
    let preview_desc = skills
        .first()
        .map(|s| s.summary_zh.as_str())
        .unwrap_or("多技能开源仓库，可按需挑选单个或多个技能审阅并批量安装。");

    render_marketplace_card(
        ui,
        p,
        MarketplaceCardSpec {
            icon: IconName::Layers,
            emphasized_icon: installed_cnt > 0,
            title: repository,
            subtitle: Some("github.com"),
            subtitle_href: Some(&gh_href),
            description: preview_desc,
            featured: false,
            installed_badge: all_installed.then_some("已全部安装"),
        },
        |ui| {
            if installed_cnt > 0 && !all_installed {
                status_pill(ui, p, Status::Ok, format!("已装 {installed_cnt}/{count}"));
            }
        },
        |ui| {
            ui.row().w_fill().flex_wrap().gap(5.0).show(|ui| {
                for sk in skills.iter().take(3) {
                    subtle_pill(ui, p, &sk.name);
                }
                if count > 3 {
                    subtle_pill(ui, p, format!("+{}", count - 3));
                }
            });
        },
        |ui| {
            info_pill(ui, p, format!("{count} 个技能"));
            subtle_pill(ui, p, "多技能仓库");
        },
        |ui| {
            if ui.button(format!("挑选技能 ({count})")).primary().clicked() {
                *open_repo_group = Some((repository.to_string(), skills.to_vec()));
            }
        },
    );
}

impl MatrixWorkbenchState {
    pub fn render_skills_directory_tab(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        _effects: &mut Vec<MatrixSideEffect>,
    ) {
        self.skills_directory.poll_async(ui, props);

        let p = props.palette;
        let query_val = self.skills_directory.query.trim().to_string();
        let hide_installed = self.skills_directory.hide_installed;
        let repo_shortcut =
            props.plugin_ui.is_some() && looks_like_paste_shortcut(&query_val, Capability::Skills);

        let mut open_single: Option<SkillCatalogEntry> = None;
        let mut open_repo_group: Option<(String, Vec<SkillCatalogEntry>)> = None;
        let mut jump_manage_id: Option<String> = None;
        let mut reset_filters = false;
        let mut expand_more = false;
        let mut open_manual: Option<Option<String>> = None;

        let (cols, card_w) = catalog_grid_metrics(ui);
        let (_, vp_h) = ui.window_size();
        let default_cap = ((vp_h / 180.0).ceil().max(4.0) as usize * cols as usize * 2).max(24);
        let visible_limit = self.skills_directory.visible_limit.max(default_cap);

        let installed = SkillsDirectoryState::installed_skill_ids(props);
        let enriched: Vec<SkillCatalogEntry> = self
            .skills_directory
            .raw_hits
            .iter()
            .map(|h| enrich_skill_hit(&props.skills_curated_meta, h, None, None, &installed))
            .collect();
        let local_q = if !repo_shortcut
            && (query_val.chars().count() == 1
                || (self.skills_directory.loading && !query_val.is_empty()))
        {
            query_val.as_str()
        } else {
            ""
        };
        let topic_code = if self.skills_directory.topic_code.is_empty() {
            "all"
        } else {
            self.skills_directory.topic_code.as_str()
        };

        let curated_entries: Vec<SkillCatalogEntry> = enriched
            .iter()
            .filter(|e| {
                e.is_curated
                    && (!hide_installed || !e.installed)
                    && matches_skill_filters(e, topic_code, local_q)
            })
            .cloned()
            .collect();

        let community_entries: Vec<SkillCatalogEntry> = enriched
            .into_iter()
            .filter(|e| !e.is_curated && (!hide_installed || !e.installed))
            .collect();
        let community_cards = filter_and_group_skills(&community_entries, topic_code, local_q);
        let shown_community = community_cards.len().min(visible_limit);
        let hidden_community = community_cards.len().saturating_sub(shown_community);

        let loading_note =
            if self.skills_directory.loading && !self.skills_directory.raw_hits.is_empty() {
                Some(if query_val.is_empty() {
                    "正在同步社区技能目录…".to_string()
                } else {
                    format!("正在在线检索「{query_val}」…")
                })
            } else {
                None
            };
        let has_active_filters =
            !query_val.is_empty() || !topic_code.eq_ignore_ascii_case("all") || hide_installed;

        scroll_column(ui).pt(4.0).gap(18.0).show(|ui| {
            directory_status_banners(
                ui,
                &p,
                self.skills_directory.notice.as_deref(),
                self.skills_directory.error.as_deref(),
                loading_note.as_deref(),
            );

            if repo_shortcut {
                tonal_section(ui, &p).p(14.0).show(|ui| {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .show(|ui| {
                            ui.column().w_fill().min_w(220.0).gap(2.0).show(|ui| {
                                label(
                                    ui,
                                    type_scale::BODY,
                                    p.text_primary,
                                    format!("直接审阅并导入仓库「{query_val}」"),
                                )
                                .font_weight(weight(600));
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    "将拉取固定提交、列出全部 SKILL.md 并执行静态安全检查。",
                                );
                            });
                            if ui.button("立即查找技能").primary().clicked() {
                                open_manual = Some(Some(query_val.clone()));
                            }
                        });
                });
            }

            if self.skills_directory.loading && self.skills_directory.raw_hits.is_empty() {
                mount_gated_skeleton_cards(ui, &p, 6, card_w, true, true);
            } else if curated_entries.is_empty() && community_cards.is_empty() {
                empty_state_card(
                    ui,
                    &p,
                    IconName::FileText,
                    "未找到匹配的技能",
                    "可重置主题筛选或搜索关键词，也可以点击「手动添加」直接输入 owner/repo 或 GitHub 仓库地址。",
                    |ui| {
                        ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                            if has_active_filters && ui.button("重置筛选").outline().clicked() {
                                reset_filters = true;
                            }
                            if ui.button("手动添加").primary().clicked() {
                                open_manual = Some(None);
                            }
                        });
                    },
                );
            } else {
                if !curated_entries.is_empty() {
                    ui.column().w_fill().gap(10.0).show(|ui| {
                        let sub = if query_val.is_empty() {
                            Some("高频工程、前端与文档工作流，安装前支持静态安全审阅")
                        } else {
                            None
                        };
                        marketplace_section_header(
                            ui,
                            &p,
                            IconName::Sparkle,
                            "精选技能",
                            curated_entries.len(),
                            sub,
                            |_| {},
                        );
                        ui.grid_cols(cols)
                            .w_fill()
                            .gap(size::GRID_GAP)
                            .items_stretch()
                            .show(|ui| {
                                for (idx, entry) in curated_entries.iter().enumerate() {
                                    ui.key(
                                        (
                                            "skills-curated",
                                            (idx, entry.repository.as_str(), entry.skill_id.as_str()),
                                        ),
                                        |ui| {
                                            render_single_skill_card(
                                                ui,
                                                &p,
                                                entry,
                                                &mut jump_manage_id,
                                                &mut open_single,
                                            );
                                        },
                                    );
                                }
                            });
                    });
                }

                if !community_cards.is_empty() {
                    ui.column().w_fill().gap(10.0).show(|ui| {
                        let title = if query_val.is_empty() {
                            "社区技能目录"
                        } else {
                            "在线搜索结果"
                        };
                        let sub = if query_val.is_empty() {
                            Some("来自 GitHub 与开源社区的公开技能仓库")
                        } else {
                            None
                        };
                        marketplace_section_header(
                            ui,
                            &p,
                            IconName::Globe,
                            title,
                            community_cards.len(),
                            sub,
                            |_| {},
                        );
                        ui.grid_cols(cols)
                            .w_fill()
                            .gap(size::GRID_GAP)
                            .items_stretch()
                            .show(|ui| {
                                for (idx, card) in
                                    community_cards[..shown_community].iter().enumerate()
                                {
                                    ui.key(("skills-community", idx), |ui| match card {
                                        SkillDirectoryCard::Single(entry) => {
                                            render_single_skill_card(
                                                ui,
                                                &p,
                                                entry,
                                                &mut jump_manage_id,
                                                &mut open_single,
                                            );
                                        }
                                        SkillDirectoryCard::RepoGroup { repository, skills } => {
                                            render_repo_group_card(
                                                ui,
                                                &p,
                                                repository,
                                                skills,
                                                &mut open_repo_group,
                                            );
                                        }
                                    });
                                }
                            });
                        if hidden_community > 0 {
                            ui.row().w_fill().pt(4.0).justify_center().show(|ui| {
                                if ui
                                    .button(format!("展开更多（剩余 {hidden_community} 项）"))
                                    .outline()
                                    .clicked()
                                {
                                    expand_more = true;
                                }
                            });
                        }
                    });
                }
            }
        });

        if expand_more {
            self.skills_directory.visible_limit = visible_limit.saturating_add(48);
        }

        if reset_filters {
            let need_reload = !self.skills_directory.query.trim().is_empty();
            self.skills_directory.query.clear();
            self.skills_directory.topic_code = "all".into();
            self.skills_directory.hide_installed = false;
            if need_reload {
                self.skills_directory.start_search(ui, props, false);
            }
        }
        if let Some(prefill) = open_manual {
            if prefill.is_some() {
                self.skills_directory.query.clear();
            }
            self.open_paste_sheet(ui, props, prefill);
        } else if let Some(entry) = open_single {
            self.skills_directory
                .open_single_skill_review(ui, props, &entry);
        } else if let Some((repo, list)) = open_repo_group {
            self.skills_directory
                .open_repo_group_sheet(ui, props, &repo, &list);
        }

        if let Some(skill_id) = jump_manage_id {
            self.jump_to_assigned_entry(ui, Capability::Skills, skill_id);
        }
    }
}
