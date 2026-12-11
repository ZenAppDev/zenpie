//! 「已添加与分配」全宽二维 AI 工具激活矩阵顶栏与列头容器（`ui/matrix/app_grid.rs`）。
//!
//! - 顶栏：窗口作用域搜索框（支持识别粘贴配置一键跳转导入）+ 状态筛选胶囊（`全部 | 连接异常 | 未分配工具`）+ 技能批量加载方式栏
//! - 表头：与下方行严格对齐的已检测 AI 工具列头（实时计数 `已启用/总数` + 列悬停高亮 + 点击弹出当前筛选范围内的 `全部开启 / 全部关闭`）
//! - 单行渲染位于 `ui/matrix/grid_rows.rs`。

use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::McpServerInfo;
use zenpie_decl::LoadMode;

use super::{
    MatrixPageTab, MatrixWorkbenchView, WEBSEARCH_FETCH_ID, WEBSEARCH_PRIMARY_ID, WorkbenchProps,
    cached_skill_meta, effective_search_sources_from_json, is_builtin_search_id,
    websearch_group_summary,
};
use crate::matrix::paste::recognize_paste_input;
use crate::matrix::{
    Capability, MatrixFilter, MatrixRow, PEER_PREFIX, apply_column_bulk_toggle,
    assignment_is_unassigned, is_agent_enabled_on_assignment,
};
use crate::pages::Status;
use crate::tokens::{size, type_scale};
use crate::ui::components::{
    c, empty_state_card, scroll_column, shadow_overlay, shadow_thumb, text, tonal_section, weight,
};
use crate::ui::motion::state_layer_hover;

pub(super) const AGENT_COL_W: f32 = 82.0;
pub(super) const RIGHT_ACTIONS_W: f32 = 178.0;
pub(super) const GRID_PAGE_PX: f32 = 24.0;
pub(super) const GRID_ROW_CARD_PX: f32 = 14.0;
pub(super) const GRID_ROW_CARD_BORDER_PX: f32 = 1.0;
pub(super) const GRID_HEADER_PX: f32 = GRID_PAGE_PX + GRID_ROW_CARD_PX + GRID_ROW_CARD_BORDER_PX;
pub(super) const WEBSEARCH_GROUP_ROW_ID: &str = "__websearch_group__";

#[derive(Clone)]
pub(super) struct DisplayGridRow {
    pub(super) row_id: String,
    pub(super) underlying_rows: Vec<MatrixRow>,
    pub(super) icon: IconName,
    pub(super) title: String,
    pub(super) source_chip: &'static str,
    pub(super) source_is_accent: bool,
    pub(super) summary_line: String,
    pub(super) health_status: Status,
    pub(super) health_label: String,
    pub(super) is_unhealthy: bool,
    pub(super) is_unassigned: bool,
    pub(super) enabled: bool,
    pub(super) load_mode: LoadMode,
}

fn matches_terms(query: &str, fields: &[&str]) -> bool {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();
    if terms.is_empty() {
        return true;
    }
    let hay = fields.join(" ").to_lowercase();
    terms.iter().all(|t| hay.contains(t))
}

fn mcp_server_chip(server: Option<&McpServerInfo>) -> (&'static str, bool) {
    let is_curated = server
        .and_then(|s| s.source.as_ref())
        .and_then(|src| src.get("registry").or_else(|| src.get("source")))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|v| v.eq_ignore_ascii_case("curated"));
    if is_curated {
        ("官方精选", true)
    } else {
        ("HTTP", false)
    }
}

fn compute_display_rows(props: &WorkbenchProps, failed_row_ids: &[String]) -> Vec<DisplayGridRow> {
    let col_ids: Vec<String> = props.agent_columns.iter().map(|c| c.id.clone()).collect();
    let search_sources = if props.capability == Capability::Mcp {
        effective_search_sources_from_json(&props.mcp_settings)
    } else {
        Vec::new()
    };

    let saved_ws = props
        .rows
        .iter()
        .find(|r| r.assignment.id == WEBSEARCH_PRIMARY_ID);
    let saved_fetch = props
        .rows
        .iter()
        .find(|r| r.assignment.id == WEBSEARCH_FETCH_ID);

    let mut out = Vec::new();
    let mut emitted_ws = false;

    for row in &props.rows {
        let id = row.assignment.id.as_str();
        if props.capability == Capability::Mcp && is_builtin_search_id(id) {
            if emitted_ws {
                continue;
            }
            emitted_ws = true;
            let underlying: Vec<MatrixRow> = [saved_ws, saved_fetch]
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            let primary = saved_ws.or(saved_fetch).unwrap_or(row);
            let group_enabled = underlying.iter().any(|r| r.assignment.enabled);
            let active_engine_cnt = search_sources.iter().filter(|s| s.enabled).count();
            let has_cell_err = failed_row_ids
                .iter()
                .any(|fid| fid == WEBSEARCH_GROUP_ROW_ID || is_builtin_search_id(fid));
            let (health_status, health_label, is_unhealthy) = if has_cell_err {
                (Status::Error, "同步失败".to_string(), true)
            } else if !group_enabled {
                (Status::Idle, "已停用".to_string(), false)
            } else if active_engine_cnt == 0 {
                (Status::Warn, "待配引擎".to_string(), true)
            } else {
                (Status::Ok, "正常".to_string(), false)
            };
            let is_unassigned = !group_enabled
                || underlying
                    .iter()
                    .all(|r| assignment_is_unassigned(&r.assignment, &col_ids));
            let summary_line = websearch_group_summary(
                saved_ws.map(|r| &r.assignment),
                saved_fetch.map(|r| &r.assignment),
                &search_sources,
            );
            out.push(DisplayGridRow {
                row_id: WEBSEARCH_GROUP_ROW_ID.to_string(),
                underlying_rows: underlying,
                icon: IconName::Globe,
                title: "联网搜索与网页抓取".to_string(),
                source_chip: "联网搜索",
                source_is_accent: true,
                summary_line,
                health_status,
                health_label,
                is_unhealthy,
                is_unassigned,
                enabled: group_enabled,
                load_mode: primary.assignment.load_mode,
            });
            continue;
        }

        let title = if row.assignment.label.trim().is_empty() {
            row.assignment.id.clone()
        } else {
            row.assignment.label.clone()
        };
        let has_cell_err = failed_row_ids.iter().any(|fid| fid == id);
        let is_unassigned = assignment_is_unassigned(&row.assignment, &col_ids);

        match props.capability {
            Capability::Mcp => {
                if let Some(peer_id) = id.strip_prefix(PEER_PREFIX) {
                    let detached = title.contains("（已移除）");
                    let peer_info = props.peers.iter().find(|p| p.id == peer_id);
                    let (health_status, health_label, is_unhealthy) = if has_cell_err {
                        (Status::Error, "同步失败".into(), true)
                    } else if detached {
                        (Status::Error, "已移除".into(), true)
                    } else if !row.assignment.enabled {
                        (Status::Idle, "已停用".into(), false)
                    } else {
                        (Status::Ok, "已连接".into(), false)
                    };
                    let summary_line = match peer_info {
                        Some(p) => p.inference_url.clone(),
                        None if detached => format!("远程服务器 {peer_id} 已从列表移除"),
                        None => format!("远程服务器工具转发（{peer_id}）"),
                    };
                    out.push(DisplayGridRow {
                        row_id: row.assignment.id.clone(),
                        underlying_rows: vec![row.clone()],
                        icon: IconName::Globe,
                        title,
                        source_chip: "远程服务器",
                        source_is_accent: false,
                        summary_line,
                        health_status,
                        health_label,
                        is_unhealthy,
                        is_unassigned,
                        enabled: row.assignment.enabled,
                        load_mode: row.assignment.load_mode,
                    });
                } else {
                    let srv = props.mcp_servers.iter().find(|s| s.id == id);
                    let (source_chip, source_is_accent) = mcp_server_chip(srv);
                    let test_res = props.mcp_test_results.get(id);
                    let missing_keys = srv.is_some_and(|s| {
                        s.auth_headers
                            .iter()
                            .any(|h| h.keys.is_empty() || h.keys.iter().all(|k| k.health == "dead"))
                    });
                    let (health_status, health_label, is_unhealthy) = if has_cell_err {
                        (Status::Error, "同步失败".into(), true)
                    } else if test_res.is_some_and(|r| !r.ok) {
                        (Status::Error, "连接异常".into(), true)
                    } else if missing_keys {
                        (Status::Warn, "待填密钥".into(), true)
                    } else if !row.assignment.enabled {
                        (Status::Idle, "已停用".into(), false)
                    } else if let Some(res) = test_res {
                        let lbl = match res.tool_count {
                            Some(n) => format!("{n} 个工具"),
                            None => "正常".into(),
                        };
                        (Status::Ok, lbl, false)
                    } else {
                        (Status::Ok, "正常".into(), false)
                    };
                    let summary_line = srv
                        .map(|s| s.url.clone())
                        .unwrap_or_else(|| row.assignment.id.clone());
                    out.push(DisplayGridRow {
                        row_id: row.assignment.id.clone(),
                        underlying_rows: vec![row.clone()],
                        icon: IconName::Network,
                        title,
                        source_chip,
                        source_is_accent,
                        summary_line,
                        health_status,
                        health_label,
                        is_unhealthy,
                        is_unassigned,
                        enabled: row.assignment.enabled,
                        load_mode: row.assignment.load_mode,
                    });
                }
            }
            Capability::Skills => {
                let meta = cached_skill_meta(&props.plugin_id, id);
                let source_chip = meta.source_chip_label();
                let source_is_accent = meta.is_remote();
                let mut parts = vec![meta.display_path.clone()];
                if let Some(short_sha) = meta.commit_short() {
                    parts.push(format!("@{short_sha}"));
                }
                if !meta.summary.is_empty() {
                    parts.push(meta.summary.clone());
                }
                let summary_line = parts.join(" · ");
                let (health_status, health_label, is_unhealthy) = if has_cell_err {
                    (Status::Error, "同步失败".into(), true)
                } else if !row.assignment.enabled {
                    (Status::Idle, "已停用".into(), false)
                } else {
                    (Status::Ok, "已就绪".into(), false)
                };
                out.push(DisplayGridRow {
                    row_id: row.assignment.id.clone(),
                    underlying_rows: vec![row.clone()],
                    icon: IconName::BookOpen,
                    title,
                    source_chip,
                    source_is_accent,
                    summary_line,
                    health_status,
                    health_label,
                    is_unhealthy,
                    is_unassigned,
                    enabled: row.assignment.enabled,
                    load_mode: row.assignment.load_mode,
                });
            }
        }
    }
    out
}

impl MatrixWorkbenchView {
    pub(super) fn render_app_grid(
        &mut self,
        props: &WorkbenchProps,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &props.palette;
        let cap = props.capability;
        let filter = self.active_filter(cap);
        let query = self.active_query(cap).to_string();
        let search_input = self.ensure_search_input(cap, window, cx);

        let failed_row_ids: Vec<String> = self
            .failed_cells
            .keys()
            .map(|(rid, _)| rid.clone())
            .collect();
        let all_display_rows = compute_display_rows(props, &failed_row_ids);
        let unhealthy_total = all_display_rows.iter().filter(|r| r.is_unhealthy).count();
        let unassigned_total = all_display_rows.iter().filter(|r| r.is_unassigned).count();

        let filtered_rows: Vec<DisplayGridRow> = all_display_rows
            .iter()
            .filter(|r| match filter {
                MatrixFilter::All => true,
                MatrixFilter::Unhealthy => r.is_unhealthy,
                MatrixFilter::Unassigned => r.is_unassigned,
            })
            .filter(|r| {
                matches_terms(
                    &query,
                    &[&r.row_id, &r.title, r.source_chip, &r.summary_line],
                )
            })
            .cloned()
            .collect();

        let pasted_import_candidate = (!query.trim().is_empty()
            && (query.contains("://")
                || query.trim_start().starts_with('{')
                || query.contains('/')))
        .then(|| {
            recognize_paste_input(&query, cap)
                .ok()
                .filter(|res| match cap {
                    Capability::Skills => {
                        matches!(
                            res,
                            crate::matrix::paste::RecognizedPaste::SkillRepository { .. }
                        )
                    }
                    Capability::Mcp => {
                        matches!(
                            res,
                            crate::matrix::paste::RecognizedPaste::McpServers { .. }
                        )
                    }
                })
        })
        .flatten();

        let mut filter_pills = div().flex().items_center().gap(px(6.));
        for f in MatrixFilter::ALL {
            let active = filter == f;
            let count = match f {
                MatrixFilter::All => all_display_rows.len(),
                MatrixFilter::Unhealthy => unhealthy_total,
                MatrixFilter::Unassigned => unassigned_total,
            };
            let hover_bg = state_layer_hover(p, false);
            let thumb_shadows = shadow_thumb(p);
            filter_pills = filter_pills.child(
                div()
                    .id(SharedString::from(format!(
                        "matrix-filter-{}-{}",
                        cap.slot(),
                        f.as_key()
                    )))
                    .debug_selector({
                        let sel = format!("matrix-filter-{}", f.as_key());
                        move || sel.clone()
                    })
                    .h(px(28.))
                    .px(px(11.))
                    .rounded(px(size::COMPACT_TRACK_RADIUS))
                    .cursor_pointer()
                    .bg(if active {
                        c(p.segment_thumb)
                    } else {
                        c(p.surface_container)
                    })
                    .border_1()
                    .border_color(if active {
                        c(p.border_strong)
                    } else {
                        c(p.hairline)
                    })
                    .when(active, move |d| d.shadow(thumb_shadows))
                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        text(
                            type_scale::SUB,
                            if active {
                                p.text_primary
                            } else {
                                p.text_secondary
                            },
                            format!("{} ({count})", f.label()),
                        )
                        .font_weight(weight(if active {
                            600
                        } else {
                            500
                        })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_active_filter(cap, f);
                        cx.notify();
                    })),
            );
        }

        let skills_bulk_bar = (cap == Capability::Skills && !filtered_rows.is_empty()).then(|| {
            let use_checked = !props.skills_checked.is_empty();
            let batch_static: Vec<MatrixRow> = filtered_rows
                .iter()
                .filter(|dr| !use_checked || props.skills_checked.contains(&dr.row_id))
                .flat_map(|dr| dr.underlying_rows.iter().cloned())
                .filter(|r| r.assignment.load_mode != LoadMode::Static)
                .map(|mut r| {
                    r.assignment.load_mode = LoadMode::Static;
                    r
                })
                .collect();
            let batch_dynamic: Vec<MatrixRow> = filtered_rows
                .iter()
                .filter(|dr| !use_checked || props.skills_checked.contains(&dr.row_id))
                .flat_map(|dr| dr.underlying_rows.iter().cloned())
                .filter(|r| r.assignment.load_mode != LoadMode::Dynamic)
                .map(|mut r| {
                    r.assignment.load_mode = LoadMode::Dynamic;
                    r
                })
                .collect();
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(text(type_scale::SUB, p.text_tertiary, "批量加载："))
                .child(
                    Button::new("skills-bulk-static")
                        .label("全部常驻")
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch_row_mutation(None, batch_static.clone(), cx);
                        })),
                )
                .child(
                    Button::new("skills-bulk-dynamic")
                        .label("全部按需")
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch_row_mutation(None, batch_dynamic.clone(), cx);
                        })),
                )
        });

        let toolbar = div()
            .w_full()
            .flex_shrink_0()
            .px(px(24.))
            .py(px(12.))
            .border_b_1()
            .border_color(c(p.hairline))
            .bg(c(p.surface_container_low))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .debug_selector(|| "matrix-search-box".to_string())
                            .w(px(280.))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .debug_selector(|| "matrix-search-trigger".to_string())
                                    .flex_1()
                                    .child(
                                        div()
                                            .debug_selector(|| "matrix-search-active".to_string())
                                            .w_full()
                                            .child(Input::new(&search_input)),
                                    ),
                            )
                            .when(!query.is_empty(), |d| {
                                d.child(
                                    Button::new("matrix-search-clear")
                                        .icon(IconName::Close)
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.clear_search_input(cap, window, cx);
                                        })),
                                )
                            }),
                    )
                    .child(filter_pills)
                    .when_some(pasted_import_candidate, |d, _| {
                        let prefill = query.clone();
                        d.child(
                            Button::new("matrix-search-paste-jump")
                                .label("识别到可导入地址 · 立即导入")
                                .primary()
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let val = prefill.clone();
                                    this.clear_search_input(cap, window, cx);
                                    this.open_paste_sheet(Some(val), cx);
                                })),
                        )
                    }),
            )
            .when(
                self.status_hint.is_some() || skills_bulk_bar.is_some(),
                |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .when_some(self.status_hint.clone(), |d, hint| {
                                d.child(text(type_scale::SUB, p.warn, hint))
                            })
                            .when_some(skills_bulk_bar, |d, bar| d.child(bar)),
                    )
                },
            );

        let show_external_skills = cap == Capability::Skills
            && props.workspace_is_local
            && (!props.external_skills.is_empty() || props.external_skills_loading);

        if all_display_rows.is_empty() {
            if show_external_skills {
                let empty_with_ext = scroll_column("matrix-external-only-scroll")
                    .px(px(24.))
                    .py(px(16.))
                    .gap(px(14.))
                    .child(self.render_external_skills_section(p, props, cx))
                    .child(
                        tonal_section(p)
                            .p(px(16.))
                            .border_1()
                            .border_color(c(p.hairline))
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        text(
                                            type_scale::BODY,
                                            p.text_primary,
                                            "还没有纳入 ZenPie 共管的技能",
                                        )
                                        .font_weight(weight(600)),
                                    )
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "可直接点击上方「挪入共管（推荐）」接管本机已有技能，或前往「发现黄页」/ 粘贴 GitHub 仓库地址添加新技能。",
                                    )),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        Button::new("empty-ext-goto-yellow-pages")
                                            .label("浏览发现黄页")
                                            .outline()
                                            .compact()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.set_active_tab(cap, MatrixPageTab::Directory);
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("empty-ext-open-paste")
                                            .label("+ 粘贴仓库导入")
                                            .ghost()
                                            .compact()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.open_paste_sheet(None, cx);
                                            })),
                                    ),
                            ),
                    );
                return div()
                    .debug_selector(|| "matrix-assigned-grid-root".to_string())
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(toolbar)
                    .child(empty_with_ext)
                    .into_any_element();
            }
            let cta = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .debug_selector(|| "empty-goto-yellow-pages".to_string())
                        .child(
                            Button::new("empty-goto-yellow-pages")
                                .label("浏览发现黄页")
                                .primary()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_active_tab(cap, MatrixPageTab::Directory);
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    Button::new("empty-open-paste")
                        .label("+ 手动添加 / 粘贴导入")
                        .outline()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_paste_sheet(None, cx);
                        })),
                );
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(toolbar)
                .child(
                    div().p(px(24.)).child(empty_state_card(
                        p,
                        if cap == Capability::Skills {
                            IconName::BookOpen
                        } else {
                            IconName::Network
                        },
                        if cap == Capability::Skills {
                            "还没有添加任何技能"
                        } else {
                            "还没有添加任何 MCP 服务"
                        },
                        if cap == Capability::Skills {
                            "前往「发现黄页」一键浏览精选开源技能与 skills.sh，或直接粘贴 owner/repo 仓库地址。"
                        } else {
                            "前往「发现黄页」一键接入 GitHub、Context7、Supabase、Figma 等官方远程 MCP 服务，或直接粘贴 mcpServers JSON 配置。"
                        },
                        Some(cta.into_any_element()),
                    )),
                )
                .into_any_element();
        }

        let filtered_underlying: Vec<MatrixRow> = filtered_rows
            .iter()
            .flat_map(|dr| dr.underlying_rows.iter().cloned())
            .collect();
        let all_col_ids: Vec<String> = props.agent_columns.iter().map(|c| c.id.clone()).collect();

        let mut col_headers = div().flex_none().flex().items_center();
        for col in &props.agent_columns {
            let col_id = col.id.clone();
            let col_id_hover = col.id.clone();
            let is_hovered = self.hovered_col.as_deref() == Some(col.id.as_str());
            let is_popover_open = self.bulk_popover_col.as_deref() == Some(col.id.as_str());
            let enabled_in_col = filtered_rows
                .iter()
                .filter(|dr| {
                    dr.underlying_rows
                        .iter()
                        .any(|r| is_agent_enabled_on_assignment(&r.assignment, &col.id))
                })
                .count();
            let total_in_col = filtered_rows.len();
            let hover_bg = state_layer_hover(p, is_popover_open);

            col_headers = col_headers.child(
                div()
                    .id(SharedString::from(format!("matrix-col-hdr-{}", col.id)))
                    .debug_selector({
                        let cid = col.id.clone();
                        move || format!("matrix-col-hdr-{cid}")
                    })
                    .w(px(AGENT_COL_W))
                    .py(px(6.))
                    .px(px(4.))
                    .rounded(px(size::COMPACT_CONTROL_RADIUS))
                    .cursor_pointer()
                    .when(is_hovered || is_popover_open, |d| {
                        d.bg(c(p.surface_container_high))
                    })
                    .hover(move |d| d.bg(hover_bg))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.hovered_col = Some(col_id_hover.clone());
                        } else if this.hovered_col.as_deref() == Some(col_id_hover.as_str()) {
                            this.hovered_col = None;
                        }
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.bulk_popover_col.as_deref() == Some(col_id.as_str()) {
                            this.bulk_popover_col = None;
                        } else {
                            this.bulk_popover_col = Some(col_id.clone());
                        }
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        text(
                            type_scale::SUB,
                            if col.stale_uninstalled {
                                p.warn
                            } else {
                                p.text_primary
                            },
                            col.short_label.clone(),
                        )
                        .font_weight(weight(600))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                    .child(text(
                        type_scale::CAPTION,
                        p.text_tertiary,
                        format!("{enabled_in_col}/{total_in_col}"),
                    )),
            );
        }

        let grid_header = div()
            .debug_selector(|| "matrix-grid-header".to_string())
            .w_full()
            .flex_shrink_0()
            .px(px(GRID_HEADER_PX))
            .py(px(8.))
            .border_b_1()
            .border_color(c(p.hairline))
            .bg(c(p.surface_container))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .debug_selector(|| "matrix-hdr-left".to_string())
                    .flex_1()
                    .min_w(px(220.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        if cap == Capability::Skills {
                            "技能名称与来源路径"
                        } else {
                            "服务名称与接口地址"
                        },
                    )),
            )
            .child(if props.agent_columns.is_empty() {
                div()
                    .px(px(12.))
                    .child(text(
                        type_scale::SUB,
                        p.text_tertiary,
                        "本机暂未检测到 AI 工具（默认全局可用）",
                    ))
                    .into_any_element()
            } else {
                col_headers.into_any_element()
            })
            .child(
                div()
                    .debug_selector(|| "matrix-hdr-actions".to_string())
                    .w(px(RIGHT_ACTIONS_W))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "加载 · 开关 · 详情",
                    )),
            );

        let bulk_action_bar = self.bulk_popover_col.clone().and_then(|active_col_id| {
            let col_spec = props.agent_columns.iter().find(|c| c.id == active_col_id)?;
            let col_label = col_spec.label.clone();
            let batch_on =
                apply_column_bulk_toggle(&filtered_underlying, &active_col_id, &all_col_ids, true);
            let batch_off =
                apply_column_bulk_toggle(&filtered_underlying, &active_col_id, &all_col_ids, false);

            Some(
                div()
                    .debug_selector(|| "matrix-col-bulk-bar".to_string())
                    .mx(px(24.))
                    .mt(px(8.))
                    .px(px(14.))
                    .py(px(8.))
                    .rounded(px(size::COMPACT_TRACK_RADIUS))
                    .bg(c(p.elevated))
                    .border_1()
                    .border_color(c(p.border_strong))
                    .shadow(shadow_overlay(p))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(
                        type_scale::SUB,
                        p.text_primary,
                        format!(
                            "批量分配「{col_label}」（作用于当前筛选的 {} 项）",
                            filtered_rows.len()
                        ),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .debug_selector(|| "col-bulk-enable-all".to_string())
                                    .child(
                                        Button::new("col-bulk-enable-all")
                                            .label("全部开启")
                                            .primary()
                                            .compact()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.bulk_popover_col = None;
                                                this.dispatch_row_mutation(
                                                    None,
                                                    batch_on.clone(),
                                                    cx,
                                                );
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "col-bulk-disable-all".to_string())
                                    .child(
                                        Button::new("col-bulk-disable-all")
                                            .label("全部关闭")
                                            .outline()
                                            .compact()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.bulk_popover_col = None;
                                                this.dispatch_row_mutation(
                                                    None,
                                                    batch_off.clone(),
                                                    cx,
                                                );
                                            })),
                                    ),
                            )
                            .child(
                                Button::new("col-bulk-close")
                                    .label("收起")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.bulk_popover_col = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
        });

        let mut rows_list = scroll_column("matrix-2d-scroll")
            .px(px(GRID_PAGE_PX))
            .pt(px(10.))
            .gap(px(6.));

        if show_external_skills {
            rows_list = rows_list.child(
                div()
                    .pb(px(6.))
                    .child(self.render_external_skills_section(p, props, cx)),
            );
        }

        if filtered_rows.is_empty() {
            rows_list = rows_list.child(tonal_section(p).p(px(24.)).items_center().child(text(
                type_scale::SUB,
                p.text_secondary,
                "当前筛选条件下没有匹配项，可切换上方筛选胶囊或清空搜索词。",
            )));
        } else {
            for dr in &filtered_rows {
                rows_list = rows_list.child(self.render_single_grid_row(
                    p,
                    dr,
                    &props.agent_columns,
                    &all_col_ids,
                    cx,
                ));
            }
        }

        if cap == Capability::Mcp && props.mcp_servers.is_empty() && filter == MatrixFilter::All {
            rows_list = rows_list.child(
                tonal_section(p)
                    .mt(px(8.))
                    .p(px(16.))
                    .border_1()
                    .border_color(c(p.hairline))
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                text(
                                    type_scale::BODY,
                                    p.text_primary,
                                    "还没有添加外部远程 MCP 服务",
                                )
                                .font_weight(weight(600)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "可在「发现黄页」一键接入 GitHub、Context7、Supabase、Figma 等 20+ 精选官方服务，或直接粘贴 mcpServers 配置导入。",
                            )),
                    )
                    .child(
                        div()
                            .debug_selector(|| "mcp-callout-goto-directory".to_string())
                            .child(
                                Button::new("mcp-callout-goto-directory")
                                    .label("去发现黄页浏览")
                                    .primary()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_active_tab(cap, MatrixPageTab::Directory);
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        div()
            .debug_selector(|| "matrix-assigned-grid-root".to_string())
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(grid_header)
            .when_some(bulk_action_bar, |d, b| d.child(b))
            .child(rows_list)
            .into_any_element()
    }
}
