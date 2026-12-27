use super::app_grid::DisplayGridRow;
use super::catalog_ui::{
    inline_search_box, render_hide_installed_toggle, render_source_filter_strip,
};
use super::mcp_directory::default_curated_mcp_listings;
use super::skills_directory::SkillsDirectoryState;
use super::{MatrixPageTab, MatrixWorkbenchState, WorkbenchProps};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    c, filter_chip, label, pointer_on_hover, segmented_control, state_layer_hover, weight,
};
use crate::ui::hub_drawer::format_synced_ago;
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::hub::find_installed_mcp_server;
use desktop_model::matrix::catalog::{
    default_curated_skill_hits, enrich_skill_hit, filter_mcp_listings, resolve_mcp_category,
};
use desktop_model::matrix::paste::looks_like_paste_shortcut;
use desktop_model::matrix::{Capability, MatrixFilter};
use desktop_model::tokens::{Palette, size, type_scale};
use std::time::{Duration, Instant};

pub struct MatrixHeaderActions {
    pub open_paste: Option<Option<String>>,
    pub open_external_skills: bool,
    pub trigger_skills_update: bool,
    pub toggle_auto_update_skills: Option<bool>,
    pub switch_mcp_source: Option<String>,
    pub trigger_refresh: bool,
    pub trigger_search_now: bool,
}

pub fn render_arrow_link(ui: &mut Ui<'_>, p: &Palette, text: &str) -> bool {
    let hover_bg = state_layer_hover(p, false);
    let (_, resp) = ui
        .row()
        .h(30.0)
        .items_center()
        .px(8.0)
        .gap(4.0)
        .rounded(size::COMPACT_CONTROL_RADIUS)
        .hover(|s| s.bg(hover_bg))
        .show_with_response(|ui| {
            label(ui, type_scale::SUB, p.accent_text(), text).font_weight(weight(500));
            ui.icon(IconName::ArrowRight)
                .size(13.0)
                .text_color(c(p.accent_text()));
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

impl MatrixWorkbenchState {
    fn live_market_count(&self, props: &WorkbenchProps) -> usize {
        match props.capability {
            Capability::Mcp => {
                if !self.mcp_directory.page.items.is_empty() {
                    self.mcp_directory.page.items.len()
                } else {
                    props.mcp_curated_meta.entries.len()
                }
            }
            Capability::Skills => {
                if !self.skills_directory.raw_hits.is_empty() {
                    self.skills_directory.raw_hits.len()
                } else {
                    props.skills_curated_meta.entries.len()
                }
            }
        }
    }

    pub fn render_matrix_page_header(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        assigned_rows: &[DisplayGridRow],
    ) -> MatrixHeaderActions {
        let p = props.palette;
        let cap = props.capability;
        let active_tab = self.active_tab(cap);
        let entry_count = props.rows.len();
        let market_count = self.live_market_count(props);

        let (loading, sync_status) = match cap {
            Capability::Mcp => {
                let meta = &props.mcp_curated_meta;
                if self.mcp_directory.source_id.is_empty() {
                    self.mcp_directory.source_id = "all".into();
                }
                if self.mcp_directory.category_code.is_empty()
                    || !meta.has_category(&self.mcp_directory.category_code)
                {
                    self.mcp_directory.category_code = "all".into();
                }
                let note = if self.mcp_directory.loading {
                    Some("正在同步市场目录…".to_string())
                } else {
                    self.mcp_directory.page.fetched_at.map(|_| {
                        let ago = format_synced_ago(self.mcp_directory.page.fetched_at);
                        if self.mcp_directory.page.offline {
                            format!("离线缓存 · {ago}")
                        } else {
                            ago
                        }
                    })
                };
                (self.mcp_directory.loading, note)
            }
            Capability::Skills => {
                let meta = &props.skills_curated_meta;
                if self.skills_directory.topic_code.is_empty()
                    || !meta.has_topic(&self.skills_directory.topic_code)
                {
                    self.skills_directory.topic_code = "all".into();
                }
                let note = if self.skills_directory.loading {
                    Some("正在同步技能目录…".to_string())
                } else {
                    self.skills_directory.fetched_at.map(|_| {
                        let ago = format_synced_ago(self.skills_directory.fetched_at);
                        if self.skills_directory.offline {
                            format!("离线缓存 · {ago}")
                        } else {
                            ago
                        }
                    })
                };
                (self.skills_directory.loading, note)
            }
        };

        let mut actions = MatrixHeaderActions {
            open_paste: None,
            open_external_skills: false,
            trigger_skills_update: false,
            toggle_auto_update_skills: None,
            switch_mcp_source: None,
            trigger_refresh: false,
            trigger_search_now: false,
        };
        let mut next_tab: Option<MatrixPageTab> = None;
        let mut open_sources = false;

        let remote_mcp = cap == Capability::Mcp && !props.workspace_is_local;
        let (refresh_tooltip, subtitle, assigned_label) = match cap {
            Capability::Mcp if remote_mcp => (
                "刷新 MCP 精选市场",
                "管理远程服务器上的 MCP 服务，或从精选市场发现并一键接入",
                format!("已配置 ({entry_count})"),
            ),
            Capability::Mcp => (
                "刷新 MCP 精选市场",
                "统一管理已配置的 MCP 服务与 AI 工具分发，或从精选市场一键接入",
                format!("已配置 ({entry_count})"),
            ),
            Capability::Skills => (
                "刷新技能精选市场",
                "统一管理已安装的技能与 AI 工具分发，或从精选市场审阅并安装",
                format!("已安装 ({entry_count})"),
            ),
        };
        let market_label = if market_count > 0 {
            format!("精选市场 ({market_count})")
        } else {
            "精选市场".to_string()
        };

        ui.column().w_fill().gap(12.0).show(|ui| {
            ui.row()
                .w_fill()
                .pb(6.0)
                .items_center()
                .justify_between()
                .gap(16.0)
                .show(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(3.0).show(|ui| {
                        ui.row().items_center().gap(6.0).show(|ui| {
                            label(ui, type_scale::H1, p.text_primary, cap.page_title());
                            if ui
                                .button(refresh_tooltip)
                                .icon(IconName::Refresh)
                                .ghost()
                                .icon_only()
                                .tooltip(refresh_tooltip)
                                .disabled(loading)
                                .clicked()
                            {
                                actions.trigger_refresh = true;
                            }
                        });
                        label(ui, type_scale::SUB, p.text_secondary, subtitle).w_fill();
                    });

                    ui.row().items_center().justify_end().gap(8.0).show(|ui| {
                        if let Some(note) = &sync_status {
                            ui.row().pr(4.0).items_center().show(|ui| {
                                label(ui, type_scale::CAPTION, p.text_tertiary, note);
                            });
                        }
                        if cap == Capability::Mcp {
                            if ui
                                .button("管理来源")
                                .icon(IconName::Settings)
                                .outline()
                                .clicked()
                            {
                                open_sources = true;
                            }
                        } else if props.workspace_is_local {
                            let upd_lbl = if props.skills_updating {
                                "更新中…"
                            } else {
                                "检查技能更新"
                            };
                            if ui
                                .button(upd_lbl)
                                .icon(IconName::Refresh)
                                .outline()
                                .loading(props.skills_updating)
                                .clicked()
                            {
                                actions.trigger_skills_update = true;
                            }
                            let ext_cnt = props.external_skills.len();
                            let ext_lbl = if ext_cnt > 0 {
                                format!("本机技能 ({ext_cnt})")
                            } else {
                                "扫描本机技能".to_string()
                            };
                            if ui
                                .button(ext_lbl)
                                .icon(IconName::HardDrive)
                                .outline()
                                .clicked()
                            {
                                actions.open_external_skills = true;
                            }
                        }
                        if ui
                            .button("手动添加")
                            .icon(IconName::Plus)
                            .primary()
                            .clicked()
                        {
                            actions.open_paste = Some(None);
                        }
                    });
                });

            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .show(|ui| {
                    ui.row().flex_wrap().items_center().gap(10.0).show(|ui| {
                        let tab_opts = [assigned_label.as_str(), market_label.as_str()];
                        if let Some(idx) = segmented_control(
                            ui,
                            &p,
                            &tab_opts,
                            usize::from(active_tab == MatrixPageTab::Directory),
                        ) {
                            next_tab = Some(if idx == 1 {
                                MatrixPageTab::Directory
                            } else {
                                MatrixPageTab::Assigned
                            });
                        }
                    });

                    ui.row()
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .gap(8.0)
                        .show(|ui| match (cap, active_tab) {
                            (_, MatrixPageTab::Assigned) => {
                                let query_snap = self.active_query(cap).to_string();
                                let paste_detected = props.plugin_ui.is_some()
                                    && looks_like_paste_shortcut(&query_snap, cap);
                                if paste_detected
                                    && ui.button("识别到可导入地址 · 立即导入").primary().clicked()
                                {
                                    let prefill = self.active_query_mut(cap).clone();
                                    self.active_query_mut(cap).clear();
                                    actions.open_paste = Some(Some(prefill));
                                }
                                let (key_id, placeholder) = match cap {
                                    Capability::Mcp => (
                                        "mcp-search-bar-assigned",
                                        "搜索已配置的 MCPs、名称或地址…",
                                    ),
                                    Capability::Skills => (
                                        "skills-search-bar-assigned",
                                        "搜索已安装的技能名称、路径或来源…",
                                    ),
                                };
                                inline_search_box(
                                    ui,
                                    key_id,
                                    self.active_query_mut(cap),
                                    placeholder,
                                );
                                if cap == Capability::Skills && props.workspace_is_local {
                                    let mut auto_upd = props.auto_update_skills;
                                    ui.row().items_center().gap(6.0).show(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            "自动更新技能",
                                        );
                                        if ui.switch(&mut auto_upd, "").changed() {
                                            actions.toggle_auto_update_skills = Some(auto_upd);
                                        }
                                    });
                                }
                            }
                            (Capability::Mcp, MatrixPageTab::Directory) => {
                                let paste_detected = props.plugin_ui.is_some()
                                    && looks_like_paste_shortcut(
                                        &self.mcp_directory.query,
                                        Capability::Mcp,
                                    );
                                if paste_detected
                                    && ui.button("识别到粘贴地址 · 一键导入").primary().clicked()
                                {
                                    let prefill = self.mcp_directory.query.clone();
                                    self.mcp_directory.query.clear();
                                    actions.open_paste = Some(Some(prefill));
                                }
                                let resp = inline_search_box(
                                    ui,
                                    "mcp-search-bar-directory",
                                    &mut self.mcp_directory.query,
                                    "搜索精选或在线 MCPs，或直接粘贴地址…",
                                );
                                if resp.changed() {
                                    let raw = self.mcp_directory.query.trim();
                                    if !(raw.starts_with('{') || raw.contains("://")) {
                                        self.mcp_directory.debounce_deadline =
                                            Some(Instant::now() + Duration::from_millis(240));
                                        ui.request_repaint_after(Duration::from_millis(240));
                                    }
                                }
                                if resp.submitted() {
                                    let raw = self.mcp_directory.query.trim();
                                    if raw.starts_with('{') || raw.contains("://") {
                                        actions.open_paste =
                                            Some(Some(self.mcp_directory.query.clone()));
                                    } else {
                                        actions.trigger_refresh = true;
                                    }
                                }

                                let sources = props.mcp_curated_meta.sources_or_default();
                                if sources.len() > 1 {
                                    let active_source = props
                                        .mcp_curated_meta
                                        .find_source(&self.mcp_directory.source_id);
                                    let non_all = !active_source.id.eq_ignore_ascii_case("all");
                                    let src_label = if non_all {
                                        format!("来源：{} ▾", active_source.label)
                                    } else {
                                        "市场来源 ▾".to_string()
                                    };
                                    let btn = ui.button(&src_label);
                                    let clicked = if self.mcp_directory.source_menu_open || non_all
                                    {
                                        btn.primary().clicked()
                                    } else {
                                        btn.outline().clicked()
                                    };
                                    if clicked {
                                        self.mcp_directory.source_menu_open =
                                            !self.mcp_directory.source_menu_open;
                                    }
                                }
                            }
                            (Capability::Skills, MatrixPageTab::Directory) => {
                                let repo_shortcut = props.plugin_ui.is_some()
                                    && looks_like_paste_shortcut(
                                        self.skills_directory.query.trim(),
                                        Capability::Skills,
                                    );
                                if repo_shortcut && ui.button("查找仓库技能").primary().clicked()
                                {
                                    let prefill = self.skills_directory.query.trim().to_string();
                                    self.skills_directory.query.clear();
                                    actions.open_paste = Some(Some(prefill));
                                }
                                let resp = inline_search_box(
                                    ui,
                                    "skills-search-bar-directory",
                                    &mut self.skills_directory.query,
                                    "搜索精选或社区技能，或输入 owner/repo…",
                                );
                                if resp.changed() {
                                    let q = self.skills_directory.query.trim();
                                    if !looks_like_paste_shortcut(q, Capability::Skills)
                                        && (q.is_empty() || q.chars().count() >= 2)
                                    {
                                        self.skills_directory.debounce_deadline =
                                            Some(Instant::now() + Duration::from_millis(220));
                                        ui.request_repaint_after(Duration::from_millis(220));
                                    }
                                }
                                if resp.submitted() {
                                    let q = self.skills_directory.query.trim();
                                    if props.plugin_ui.is_some()
                                        && looks_like_paste_shortcut(q, Capability::Skills)
                                    {
                                        let prefill = q.to_string();
                                        self.skills_directory.query.clear();
                                        actions.open_paste = Some(Some(prefill));
                                    } else {
                                        actions.trigger_search_now = true;
                                    }
                                }
                            }
                        });
                });

            if cap == Capability::Mcp
                && active_tab == MatrixPageTab::Directory
                && self.mcp_directory.source_menu_open
            {
                let sources = props.mcp_curated_meta.sources_or_default();
                if let Some(next_src) =
                    render_source_filter_strip(ui, &p, sources, &self.mcp_directory.source_id)
                {
                    actions.switch_mcp_source = Some(next_src);
                }
            }

            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .show(|ui| {
                    match (cap, active_tab) {
                        (_, MatrixPageTab::Assigned) => {
                            if remote_mcp && self.active_filter(cap) == MatrixFilter::Unassigned {
                                self.set_active_filter(cap, MatrixFilter::All);
                            }
                            let filter = self.active_filter(cap);
                            let unhealthy_total =
                                assigned_rows.iter().filter(|r| r.is_unhealthy).count();
                            let unassigned_total =
                                assigned_rows.iter().filter(|r| r.is_unassigned).count();
                            ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                                for f in MatrixFilter::ALL {
                                    if remote_mcp && f == MatrixFilter::Unassigned {
                                        continue;
                                    }
                                    let count = match f {
                                        MatrixFilter::All => assigned_rows.len(),
                                        MatrixFilter::Unhealthy => unhealthy_total,
                                        MatrixFilter::Unassigned => unassigned_total,
                                    };
                                    let text = format!("{} ({count})", f.label());
                                    if filter_chip(ui, &p, &text, filter == f).clicked() {
                                        self.set_active_filter(cap, f);
                                    }
                                }
                            });
                        }
                        (Capability::Mcp, MatrixPageTab::Directory) => {
                            let meta = &props.mcp_curated_meta;
                            let hide_installed = self.mcp_directory.hide_installed;
                            let can_seed_curated = self.mcp_directory.source_id.is_empty()
                                || self.mcp_directory.source_id.eq_ignore_ascii_case("all")
                                || self.mcp_directory.source_id.eq_ignore_ascii_case("curated");
                            let items_storage;
                            let items = if !self.mcp_directory.page.items.is_empty() {
                                self.mcp_directory.page.items.as_slice()
                            } else if self.mcp_directory.query.trim().is_empty() && can_seed_curated
                            {
                                items_storage = default_curated_mcp_listings(meta);
                                items_storage.as_slice()
                            } else {
                                &[]
                            };
                            let base_items: Vec<_> = filter_mcp_listings(meta, items, "all", "")
                                .into_iter()
                                .filter(|item| {
                                    !hide_installed
                                        || find_installed_mcp_server(
                                            &props.mcp_servers,
                                            None,
                                            None,
                                            Some(&item.name),
                                            item.canonical_slug.as_deref(),
                                        )
                                        .is_none()
                                })
                                .collect();
                            ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                                for cat in meta.categories_or_default() {
                                    let count = if cat.code.eq_ignore_ascii_case("all") {
                                        base_items.len()
                                    } else {
                                        base_items
                                            .iter()
                                            .filter(|item| {
                                                resolve_mcp_category(meta, None, item)
                                                    .eq_ignore_ascii_case(&cat.code)
                                            })
                                            .count()
                                    };
                                    let active = self
                                        .mcp_directory
                                        .category_code
                                        .eq_ignore_ascii_case(&cat.code);
                                    let chip_label = format!("{} ({count})", cat.label);
                                    if filter_chip(ui, &p, &chip_label, active).clicked() {
                                        self.mcp_directory.category_code = cat.code.clone();
                                    }
                                }
                            });
                        }
                        (Capability::Skills, MatrixPageTab::Directory) => {
                            let meta = &props.skills_curated_meta;
                            let hide_installed = self.skills_directory.hide_installed;
                            let installed = SkillsDirectoryState::installed_skill_ids(props);
                            let fallback_hits;
                            let hits = if !self.skills_directory.raw_hits.is_empty() {
                                self.skills_directory.raw_hits.as_slice()
                            } else if self.skills_directory.query.trim().is_empty() {
                                fallback_hits = default_curated_skill_hits(meta);
                                fallback_hits.as_slice()
                            } else {
                                &[]
                            };
                            let entries: Vec<_> = hits
                                .iter()
                                .map(|h| enrich_skill_hit(meta, h, None, None, &installed))
                                .filter(|e| !hide_installed || !e.installed)
                                .collect();
                            ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                                for topic in meta.topics_or_default() {
                                    let count = if topic.code.eq_ignore_ascii_case("all") {
                                        entries.len()
                                    } else {
                                        entries
                                            .iter()
                                            .filter(|e| {
                                                e.topic_code.eq_ignore_ascii_case(&topic.code)
                                            })
                                            .count()
                                    };
                                    let active = self
                                        .skills_directory
                                        .topic_code
                                        .eq_ignore_ascii_case(&topic.code);
                                    let chip_label = format!("{} ({count})", topic.label);
                                    if filter_chip(ui, &p, &chip_label, active).clicked() {
                                        self.skills_directory.topic_code = topic.code.clone();
                                    }
                                }
                            });
                        }
                    }

                    ui.row().flex_wrap().items_center().gap(10.0).show(|ui| {
                        match (cap, active_tab) {
                            (_, MatrixPageTab::Assigned) => {
                                if let Some(hint) = &self.status_hint {
                                    label(ui, type_scale::SUB, p.warn, hint);
                                }
                                if entry_count > 0 && render_arrow_link(ui, &p, "去精选市场发现")
                                {
                                    next_tab = Some(MatrixPageTab::Directory);
                                }
                            }
                            (Capability::Mcp, MatrixPageTab::Directory) => {
                                render_hide_installed_toggle(
                                    ui,
                                    &p,
                                    "隐藏已配置",
                                    &mut self.mcp_directory.hide_installed,
                                );
                            }
                            (Capability::Skills, MatrixPageTab::Directory) => {
                                render_hide_installed_toggle(
                                    ui,
                                    &p,
                                    "隐藏已安装",
                                    &mut self.skills_directory.hide_installed,
                                );
                            }
                        }
                    });
                });
        });

        if let Some(tab) = next_tab {
            self.set_active_tab(cap, tab);
        }
        if open_sources {
            self.open_mcp_sources_drawer();
        }

        actions
    }
}
