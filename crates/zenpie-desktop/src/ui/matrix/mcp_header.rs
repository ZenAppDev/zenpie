//! MCPs 与技能库统一的三段式头部布局（参照插件管理页 `ui/plugins.rs` 的头部层级与视觉规范）：
//! - 标题行：`H1("MCPs" | "技能库")` + 刷新图标按钮 + 副标题；右侧展示同步状态
//! - Row 1：主切换分段器（`已添加 (N)` | `MCP市场` / `技能市场`）+ MCPs「管理市场源」文字链；右侧固定宽度搜索框
//! - Row 2：`rounded_full()` 筛选胶囊条（`已添加` 为状态筛选，`市场` 为动态分类/主题）+ 技能批量加载 + 右侧「手动添加」文字链

use std::time::{Duration, Instant};

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_decl::LoadMode;

use super::app_grid::DisplayGridRow;
use super::{MatrixPageTab, MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::matrix::paste::looks_like_paste_shortcut;
use crate::matrix::{Capability, MatrixFilter, MatrixRow};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, label, pointer_on_hover, segmented_control, state_layer_hover, weight,
};
use crate::ui::hub_drawer::format_synced_ago;

pub(super) struct MatrixHeaderActions {
    pub(super) open_paste: Option<Option<String>>,
    pub(super) trigger_refresh: bool,
    pub(super) trigger_search_now: bool,
}

fn render_text_link(ui: &mut Ui<'_>, p: &Palette, text: &str) -> bool {
    let hover_bg = state_layer_hover(p, false);
    let (_, resp) = ui
        .row()
        .items_center()
        .px(8.0)
        .py(4.0)
        .rounded(size::COMPACT_CONTROL_RADIUS)
        .hover(|s| s.bg(hover_bg))
        .children_with_response(|ui| {
            label(ui, type_scale::SUB, p.accent_text(), text);
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

fn render_full_pill(ui: &mut Ui<'_>, p: &Palette, text: &str, active: bool) -> bool {
    let hover_bg = state_layer_hover(p, false);
    let (_, resp) = ui
        .row()
        .h(32.0)
        .px(12.0)
        .rounded_full()
        .bg(c(if active {
            p.primary_container
        } else {
            p.surface_container
        }))
        .border(
            1.0,
            c(if active {
                p.primary_container
            } else {
                p.hairline
            }),
        )
        .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
        .items_center()
        .children_with_response(|ui| {
            label(
                ui,
                type_scale::SUB,
                if active {
                    p.on_primary_container
                } else {
                    p.text_secondary
                },
                text,
            )
            .font_weight(weight(if active { 600 } else { 500 }))
            .truncate();
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

impl MatrixWorkbenchState {
    /// 渲染与插件管理页结构对齐的 MCPs / 技能库统一三段式头部。
    pub(super) fn render_matrix_page_header(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        assigned_rows: &[DisplayGridRow],
        effects: &mut Vec<MatrixSideEffect>,
    ) -> MatrixHeaderActions {
        let p = props.palette;
        let cap = props.capability;
        let active_tab = self.active_tab(cap);
        let entry_count = props.rows.len();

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
            trigger_refresh: false,
            trigger_search_now: false,
        };
        let mut next_tab: Option<MatrixPageTab> = None;
        let mut open_sources = false;

        let (refresh_tooltip, subtitle, market_tab_label) = match cap {
            Capability::Mcp => (
                "刷新 MCP 市场目录",
                "管理已添加的 MCP 服务与 AI 工具分配，或从 MCP 市场发现并一键接入",
                "MCP市场",
            ),
            Capability::Skills => (
                "刷新技能市场目录",
                "管理已添加的技能与 AI 工具分配，或从技能市场发现并一键安装",
                "技能市场",
            ),
        };

        ui.column().w_fill().gap(12.0).children(|ui| {
            // 主标题栏：标题旁提供刷新图标按钮，右侧展示目录同步状态
            ui.row()
                .w_fill()
                .pb(6.0)
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().gap(3.0).children(|ui| {
                        ui.row().items_center().gap(6.0).children(|ui| {
                            label(ui, type_scale::H1, p.text_primary, cap.page_title());
                            let refresh_resp = ui
                                .button(refresh_tooltip)
                                .icon(IconName::Refresh)
                                .ghost()
                                .icon_only()
                                .tooltip(refresh_tooltip)
                                .disabled(loading)
                                .response();
                            if refresh_resp.clicked() {
                                actions.trigger_refresh = true;
                            }
                        });
                        label(ui, type_scale::SUB, p.text_secondary, subtitle);
                    });
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if let Some(note) = &sync_status {
                            label(ui, type_scale::SUB, p.text_secondary, note);
                        }
                    });
                });

            // Row 1: 主分段切换 + MCPs「管理市场源」文字链 + 右侧独立搜索框
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.row().items_center().gap(12.0).children(|ui| {
                        let tab_opts = [
                            format!("已添加 ({entry_count})"),
                            market_tab_label.to_string(),
                        ];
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

                        if cap == Capability::Mcp && render_text_link(ui, &p, "管理市场源") {
                            open_sources = true;
                        }
                    });

                    ui.row()
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .gap(10.0)
                        .children(|ui| match (cap, active_tab) {
                            (_, MatrixPageTab::Assigned) => {
                                let query_snap = self.active_query_mut(cap).clone();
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
                                        "搜索已添加的 MCPs、名称或地址…",
                                    ),
                                    Capability::Skills => (
                                        "skills-search-bar-assigned",
                                        "搜索已添加的技能名称、路径或来源…",
                                    ),
                                };
                                ui.key(key_id, |ui| {
                                    ui.row()
                                        .w(296.0)
                                        .min_w(180.0)
                                        .items_center()
                                        .gap(4.0)
                                        .children(|ui| {
                                            ui.text_input(self.active_query_mut(cap))
                                                .placeholder(placeholder)
                                                .icon(IconName::Search)
                                                .clearable()
                                                .w_fill();
                                        });
                                });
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
                                ui.key("mcp-search-bar-directory", |ui| {
                                    ui.row()
                                        .w(296.0)
                                        .min_w(180.0)
                                        .items_center()
                                        .gap(4.0)
                                        .children(|ui| {
                                            let resp = ui
                                                .text_input(&mut self.mcp_directory.query)
                                                .placeholder(
                                                    "搜索 MCPs（名称、简介）或直接粘贴地址…",
                                                )
                                                .icon(IconName::Search)
                                                .clearable()
                                                .w_fill()
                                                .response();
                                            if resp.changed() {
                                                let raw = self.mcp_directory.query.trim();
                                                if !(raw.starts_with('{') || raw.contains("://")) {
                                                    self.mcp_directory.debounce_deadline = Some(
                                                        Instant::now() + Duration::from_millis(240),
                                                    );
                                                    ui.request_repaint_after(
                                                        Duration::from_millis(240),
                                                    );
                                                }
                                            }
                                            if resp.submitted() {
                                                let raw = self.mcp_directory.query.trim();
                                                if raw.starts_with('{') || raw.contains("://") {
                                                    actions.open_paste = Some(Some(
                                                        self.mcp_directory.query.clone(),
                                                    ));
                                                } else {
                                                    actions.trigger_refresh = true;
                                                }
                                            }
                                        });
                                });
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
                                ui.key("skills-search-bar-directory", |ui| {
                                    ui.row()
                                        .w(296.0)
                                        .min_w(180.0)
                                        .items_center()
                                        .gap(4.0)
                                        .children(|ui| {
                                            let resp = ui
                                                .text_input(&mut self.skills_directory.query)
                                                .placeholder(
                                                    "搜索精选或 skills.sh，或输入 owner/repo…",
                                                )
                                                .icon(IconName::Search)
                                                .clearable()
                                                .w_fill()
                                                .response();
                                            if resp.changed() {
                                                let q = self.skills_directory.query.trim();
                                                if !looks_like_paste_shortcut(q, Capability::Skills)
                                                    && (q.is_empty() || q.chars().count() >= 2)
                                                {
                                                    self.skills_directory.debounce_deadline = Some(
                                                        Instant::now() + Duration::from_millis(220),
                                                    );
                                                    ui.request_repaint_after(
                                                        Duration::from_millis(220),
                                                    );
                                                }
                                            }
                                            if resp.submitted() {
                                                let q = self.skills_directory.query.trim();
                                                if props.plugin_ui.is_some()
                                                    && looks_like_paste_shortcut(
                                                        q,
                                                        Capability::Skills,
                                                    )
                                                {
                                                    let prefill = q.to_string();
                                                    self.skills_directory.query.clear();
                                                    actions.open_paste = Some(Some(prefill));
                                                } else {
                                                    actions.trigger_search_now = true;
                                                }
                                            }
                                        });
                                });
                            }
                        });
                });

            // Row 2: 胶囊筛选栏 + 右侧辅助操作与「手动添加」文字链
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    match (cap, active_tab) {
                        (_, MatrixPageTab::Assigned) => {
                            let filter = self.active_filter(cap);
                            let unhealthy_total =
                                assigned_rows.iter().filter(|r| r.is_unhealthy).count();
                            let unassigned_total =
                                assigned_rows.iter().filter(|r| r.is_unassigned).count();
                            ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                                for f in MatrixFilter::ALL {
                                    let count = match f {
                                        MatrixFilter::All => assigned_rows.len(),
                                        MatrixFilter::Unhealthy => unhealthy_total,
                                        MatrixFilter::Unassigned => unassigned_total,
                                    };
                                    let text = format!("{} ({count})", f.label());
                                    if render_full_pill(ui, &p, &text, filter == f) {
                                        self.set_active_filter(cap, f);
                                    }
                                }
                            });
                        }
                        (Capability::Mcp, MatrixPageTab::Directory) => {
                            let meta = &props.mcp_curated_meta;
                            ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                                for cat in meta.categories_or_default() {
                                    #[cfg(test)]
                                    self.test_probes
                                        .mcp_dir_categories_rendered
                                        .push(cat.code.clone());

                                    let active = self
                                        .mcp_directory
                                        .category_code
                                        .eq_ignore_ascii_case(&cat.code);
                                    if render_full_pill(ui, &p, &cat.label, active) {
                                        self.mcp_directory.category_code = cat.code.clone();
                                    }
                                }
                            });
                        }
                        (Capability::Skills, MatrixPageTab::Directory) => {
                            let meta = &props.skills_curated_meta;
                            ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                                for topic in meta.topics_or_default() {
                                    let active = self
                                        .skills_directory
                                        .topic_code
                                        .eq_ignore_ascii_case(&topic.code);
                                    if render_full_pill(ui, &p, &topic.label, active) {
                                        self.skills_directory.topic_code = topic.code.clone();
                                    }
                                }
                            });
                        }
                    }

                    ui.row()
                        .flex_wrap()
                        .items_center()
                        .gap(10.0)
                        .children(|ui| {
                            if active_tab == MatrixPageTab::Assigned {
                                if let Some(hint) = &self.status_hint {
                                    label(ui, type_scale::SUB, p.warn, hint);
                                }
                                if cap == Capability::Skills && !assigned_rows.is_empty() {
                                    let use_checked = !props.skills_checked.is_empty();
                                    ui.row().items_center().gap(6.0).children(|ui| {
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_tertiary,
                                            "批量加载：",
                                        );
                                        if ui.button("全部常驻").outline().clicked() {
                                            let batch: Vec<MatrixRow> = assigned_rows
                                                .iter()
                                                .filter(|dr| {
                                                    !use_checked
                                                        || props.skills_checked.contains(&dr.row_id)
                                                })
                                                .flat_map(|dr| dr.underlying_rows.iter().cloned())
                                                .filter(|r| {
                                                    r.assignment.load_mode != LoadMode::Static
                                                })
                                                .map(|mut r| {
                                                    r.assignment.load_mode = LoadMode::Static;
                                                    r
                                                })
                                                .collect();
                                            effects.push(MatrixSideEffect::MutateRows {
                                                cell_key: None,
                                                batch,
                                            });
                                        }
                                        if ui.button("全部按需").outline().clicked() {
                                            let batch: Vec<MatrixRow> = assigned_rows
                                                .iter()
                                                .filter(|dr| {
                                                    !use_checked
                                                        || props.skills_checked.contains(&dr.row_id)
                                                })
                                                .flat_map(|dr| dr.underlying_rows.iter().cloned())
                                                .filter(|r| {
                                                    r.assignment.load_mode != LoadMode::Dynamic
                                                })
                                                .map(|mut r| {
                                                    r.assignment.load_mode = LoadMode::Dynamic;
                                                    r
                                                })
                                                .collect();
                                            effects.push(MatrixSideEffect::MutateRows {
                                                cell_key: None,
                                                batch,
                                            });
                                        }
                                    });
                                }
                            } else if cap == Capability::Mcp {
                                let active_source = props
                                    .mcp_curated_meta
                                    .find_source(&self.mcp_directory.source_id);
                                if !active_source.id.eq_ignore_ascii_case("all") {
                                    let hover_bg = state_layer_hover(&p, false);
                                    let (_, src_resp) = ui
                                        .row()
                                        .items_center()
                                        .px(8.0)
                                        .py(4.0)
                                        .rounded(size::COMPACT_CONTROL_RADIUS)
                                        .hover(|s| s.bg(hover_bg))
                                        .children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_secondary,
                                                format!("当前源：{}", active_source.label),
                                            );
                                        });
                                    pointer_on_hover(ui, &src_resp);
                                    if src_resp.clicked() {
                                        open_sources = true;
                                    }
                                }
                            }

                            if render_text_link(ui, &p, "手动添加") {
                                actions.open_paste = Some(None);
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
