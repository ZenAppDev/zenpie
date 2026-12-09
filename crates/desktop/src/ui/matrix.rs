//! 能力中心 MasterDetail 页（`MCP` 与 `Skills`，02-layout.md §3 & §4.1）：
//! - 左栏：紧凑标题 + `+ 添加` 按钮 + Skills 专属「全选 / 一键应用默认配置」批量工具栏 + 左对齐 58px 条目行（含 2px 强调竖条、状态点与摘要）；
//! - 右栏：`bg.elevated` 可滚动详情工作台（含 MCP 凭据与搜索源插槽、3 列 Agent 勾选网格与吸底保存条）。

use std::rc::Rc;

use gpui_kit::component::{IconName, WindowExt};
use zenpie_api::McpServerInfo;
use zenpie_decl::{LoadMode, Targets};

use super::components::{
    c, dot, empty_state_card, hairline_h, mono, mono_chip, scroll_column, section_heading,
    status_pill, subtle_pill, surface_card, text, weight,
};
use super::hub_drawer::SelectExistingCallback;
use super::key_sheet::{
    open_add_key_sheet, open_edit_key_sheet, open_edit_mcp_server_sheet, open_search_source_sheet,
};
use super::state::{LiveMatrix, row_key};
use super::*;
use crate::hub::{SearchSourceDraft, default_search_base_url, search_sources_from_settings};
use crate::matrix::{Capability, MatrixRow};
use crate::session::Command;

const WEBSEARCH_PRIMARY_ID: &str = "web_search";
const WEBSEARCH_FETCH_ID: &str = "fetch";

fn is_builtin_search_id(id: &str) -> bool {
    matches!(id, WEBSEARCH_PRIMARY_ID | WEBSEARCH_FETCH_ID)
}

fn edit_matrix_row(
    live: &mut LiveMatrix,
    plugin: &str,
    id: &str,
    change: impl FnOnce(&mut MatrixRow),
) {
    if let Some(saved) = live
        .rows
        .iter()
        .find(|r| r.plugin_id == plugin && r.assignment.id == id)
        .cloned()
    {
        let draft = live.drafts.entry(row_key(&saved)).or_insert(saved);
        change(draft);
    }
}

fn edit_websearch_group(
    live: &mut LiveMatrix,
    plugin: &str,
    mut change: impl FnMut(&mut MatrixRow),
) {
    for id in [WEBSEARCH_PRIMARY_ID, WEBSEARCH_FETCH_ID] {
        edit_matrix_row(live, plugin, id, |r| change(r));
    }
}

fn websearch_group_summary(
    search: Option<&zenpie_decl::Assignment>,
    fetch: Option<&zenpie_decl::Assignment>,
    sources: &[SearchSourceDraft],
) -> String {
    let search_on = search.is_some_and(|a| a.enabled);
    let fetch_on = fetch.is_some_and(|a| a.enabled);
    if !search_on && !fetch_on {
        return "已停用".into();
    }
    let tools = match (search_on, fetch_on) {
        (true, true) => "search · fetch",
        (true, false) => "仅 search",
        (false, true) => "仅 fetch",
        (false, false) => unreachable!(),
    };
    let active_sources: Vec<&SearchSourceDraft> = sources.iter().filter(|s| s.enabled).collect();
    let source_part = match active_sources.as_slice() {
        [] => "待配源".to_string(),
        [only] => only.id.clone(),
        many => format!("{} +{} 源", many[0].id, many.len() - 1),
    };
    let mode_part = match (search, fetch) {
        (Some(s), Some(f)) if s.load_mode != f.load_mode => "混合模式",
        (Some(a), _) | (_, Some(a)) => match a.load_mode {
            LoadMode::Dynamic => "动态渐进",
            _ => "静态常驻",
        },
        (None, None) => "静态常驻",
    };
    format!("{tools} · {source_part} · {mode_part}")
}

fn visible_matrix_entry_count(capability: Option<Capability>, rows: &[&MatrixRow]) -> usize {
    if capability != Some(Capability::Mcp) {
        return rows.len();
    }
    let search_count = rows
        .iter()
        .filter(|r| is_builtin_search_id(&r.assignment.id))
        .count();
    if search_count > 1 {
        rows.len() - (search_count - 1)
    } else {
        rows.len()
    }
}

fn assignment_summary(a: &zenpie_decl::Assignment) -> String {
    if !a.enabled {
        return "已停用".into();
    }
    let scope = match &a.targets {
        Targets::Global => "全局默认".to_string(),
        Targets::Specific { agents } if agents.is_empty() => "未选 Agent".to_string(),
        Targets::Specific { agents } => format!("{} 个 Agent", agents.len()),
        _ => "自定义范围".to_string(),
    };
    let mode = match a.load_mode {
        LoadMode::Dynamic => "动态渐进",
        _ => "静态常驻",
    };
    format!("{scope} · {mode}")
}

impl ShellView {
    pub(super) fn live_matrix(
        &self,
        live: &LiveMatrix,
        plugin: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let capability = self
            .capabilities
            .iter()
            .find(|entry| entry.plugin_id == plugin)
            .and_then(|entry| match entry.slot.as_str() {
                "mcp" => Some(Capability::Mcp),
                "skills" => Some(Capability::Skills),
                _ => None,
            });
        let is_skills = capability == Some(Capability::Skills);
        let section_title = match capability {
            Some(Capability::Mcp) => "MCP 服务与工具",
            Some(Capability::Skills) => "Skills 技能",
            None => "能力分配",
        };
        let plugin_rows: Vec<&MatrixRow> =
            live.rows.iter().filter(|r| r.plugin_id == plugin).collect();

        let add_btn = |id: &'static str, compact: bool| {
            capability.map(|cap| {
                let pid = plugin.to_owned();
                let tx = live.tx.clone();
                let agents = live.agents.clone();
                let existing_mcp = if cap == Capability::Mcp {
                    live.mcp_servers.clone()
                } else {
                    Vec::new()
                };
                let shell = cx.entity().downgrade();
                let pid_sel = plugin.to_owned();
                let on_select_existing: Option<SelectExistingCallback> = (cap == Capability::Mcp)
                    .then(|| {
                        Rc::new(
                            move |server_id: String, window: &mut Window, cx: &mut App| {
                                let _ = shell.update(cx, |this, cx| {
                                    if let Some(live) = &mut this.live {
                                        live.selected.insert(pid_sel.clone(), server_id);
                                    }
                                    this.persist_prefs();
                                    cx.notify();
                                });
                                window.close_sheet(cx);
                            },
                        ) as SelectExistingCallback
                    });
                let btn = Button::new(id)
                    .label(match cap {
                        Capability::Mcp => "添加 MCP",
                        Capability::Skills => "添加技能",
                    })
                    .icon(IconName::Plus)
                    .primary()
                    .on_click(move |_, window, cx| {
                        super::hub_drawer::open(
                            window,
                            cx,
                            super::hub_drawer::DrawerConfig {
                                capability: cap,
                                plugin: pid.clone(),
                                tx: tx.clone(),
                                agents: agents.clone(),
                                existing_mcp: existing_mcp.clone(),
                                on_select_existing: on_select_existing.clone(),
                            },
                        );
                    });
                if compact { btn.compact() } else { btn }
            })
        };

        let Some(saved) = live.current(plugin) else {
            return self
                .padded()
                .child(empty_state_card(
                    p,
                    if is_skills {
                        IconName::BookOpen
                    } else {
                        IconName::Network
                    },
                    if is_skills {
                        "尚未添加任何 Skill"
                    } else {
                        "暂无可分配的 MCP 条目"
                    },
                    if is_skills {
                        "从 skills.sh 或 GitHub 仓库发现并导入 SKILL.md，导入后支持全选一键应用默认配置。"
                    } else {
                        "从 Official MCP Registry 发现或手动添加 HTTP MCP 服务并统一分配给 Agent。"
                    },
                    add_btn("add-hub-entry-empty", false).map(IntoElement::into_any_element),
                ))
                .into_any_element();
        };

        let current = live.drafts.get(&row_key(saved)).unwrap_or(saved);
        let is_mcp = capability == Some(Capability::Mcp);
        let saved_search = is_mcp
            .then(|| {
                plugin_rows
                    .iter()
                    .copied()
                    .find(|r| r.assignment.id == WEBSEARCH_PRIMARY_ID)
            })
            .flatten();
        let saved_fetch = is_mcp
            .then(|| {
                plugin_rows
                    .iter()
                    .copied()
                    .find(|r| r.assignment.id == WEBSEARCH_FETCH_ID)
            })
            .flatten();
        let eff_search = saved_search.map(|r| live.drafts.get(&row_key(r)).unwrap_or(r));
        let eff_fetch = saved_fetch.map(|r| live.drafts.get(&row_key(r)).unwrap_or(r));
        let is_websearch_group = is_mcp && is_builtin_search_id(&current.assignment.id);
        let active_row = if is_websearch_group {
            eff_search.or(eff_fetch).unwrap_or(current)
        } else {
            current
        };
        let a = &active_row.assignment;
        let dirty = if is_websearch_group {
            saved_search.is_some_and(|r| live.is_dirty(r))
                || saved_fetch.is_some_and(|r| live.is_dirty(r))
        } else {
            live.is_dirty(saved)
        };
        let search_sources = if is_mcp {
            search_sources_from_settings(&live.mcp_settings)
        } else {
            Vec::new()
        };
        let visible_count = visible_matrix_entry_count(capability, &plugin_rows);

        // ------------------------------------------------------------ 左栏：Master 列表
        let list_header = div()
            .px(px(14.))
            .py(px(12.))
            .border_b_1()
            .border_color(c(p.hairline))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(text(type_scale::GROUP, p.text_primary, section_title))
                    .child(subtle_pill(p, visible_count.to_string())),
            )
            .children(add_btn("add-hub-entry", true));

        let mut list = div()
            .w(px(size::MASTER_LIST_W + 20.))
            .flex_none()
            .h_full()
            .bg(c(p.sidebar))
            .border_r_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .child(list_header);

        // Skills 专属「全选 / 一键应用默认配置」批量操作栏
        if is_skills && !plugin_rows.is_empty() {
            let all_ids: Vec<String> = plugin_rows
                .iter()
                .map(|r| r.assignment.id.clone())
                .collect();
            let selected_count = all_ids
                .iter()
                .filter(|id| live.skills_checked.contains(*id))
                .count();
            let all_checked = selected_count == all_ids.len() && !all_ids.is_empty();
            let toggle_ids = all_ids.clone();
            let pid_default = plugin.to_owned();
            let pid_dynamic = plugin.to_owned();

            let bulk_bar = div()
                .px(px(12.))
                .py(px(10.))
                .bg(c(p.surface_subtle()))
                .border_b_1()
                .border_color(c(p.hairline))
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
                            Checkbox::new("skills-select-all")
                                .label(if selected_count > 0 {
                                    format!("已选 {selected_count}/{}", all_ids.len())
                                } else {
                                    format!("全选 ({})", all_ids.len())
                                })
                                .checked(all_checked)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        if *checked {
                                            for id in &toggle_ids {
                                                live.skills_checked.insert(id.clone());
                                            }
                                        } else {
                                            live.skills_checked.clear();
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            if selected_count > 0 {
                                "作用于已选项"
                            } else {
                                "默认作用于全部"
                            },
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            Button::new("skills-apply-default")
                                .label("一键应用默认配置")
                                .primary()
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let targets: Vec<MatrixRow> = live
                                            .rows
                                            .iter()
                                            .filter(|r| {
                                                r.plugin_id == pid_default
                                                    && (live.skills_checked.is_empty()
                                                        || live
                                                            .skills_checked
                                                            .contains(&r.assignment.id))
                                            })
                                            .cloned()
                                            .map(|mut r| {
                                                r.assignment.enabled = true;
                                                r.assignment.targets = Targets::Global;
                                                r.assignment.load_mode = LoadMode::Static;
                                                r
                                            })
                                            .collect();
                                        if !targets.is_empty() {
                                            let _ = live.tx.send(Command::SaveMatrixBatch(targets));
                                            live.message = Some(
                                                "正在批量应用默认配置（启用 · 全局 · 静态）…"
                                                    .into(),
                                            );
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("skills-apply-dynamic")
                                .label("全设动态")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let targets: Vec<MatrixRow> = live
                                            .rows
                                            .iter()
                                            .filter(|r| {
                                                r.plugin_id == pid_dynamic
                                                    && (live.skills_checked.is_empty()
                                                        || live
                                                            .skills_checked
                                                            .contains(&r.assignment.id))
                                            })
                                            .cloned()
                                            .map(|mut r| {
                                                r.assignment.enabled = true;
                                                r.assignment.targets = Targets::Global;
                                                r.assignment.load_mode = LoadMode::Dynamic;
                                                r
                                            })
                                            .collect();
                                        if !targets.is_empty() {
                                            let _ = live.tx.send(Command::SaveMatrixBatch(targets));
                                            live.message = Some("正在批量设为动态渐进模式…".into());
                                        }
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            list = list.child(bulk_bar);
        }

        let mut entries = scroll_column("hub-matrix-list").py(px(6.)).gap(px(2.));
        let mut rendered_websearch = false;
        for row in plugin_rows {
            let (pid, id) = row_key(row);
            if is_mcp && is_builtin_search_id(&id) {
                if rendered_websearch {
                    continue;
                }
                rendered_websearch = true;
                let group_enabled = eff_search.is_some_and(|r| r.assignment.enabled)
                    || eff_fetch.is_some_and(|r| r.assignment.enabled);
                let row_status = if group_enabled {
                    Status::Ok
                } else {
                    Status::Idle
                };
                let summary = websearch_group_summary(
                    eff_search.map(|r| &r.assignment),
                    eff_fetch.map(|r| &r.assignment),
                    &search_sources,
                );
                let select_id = saved_search
                    .or(saved_fetch)
                    .map(|r| r.assignment.id.clone())
                    .unwrap_or_else(|| WEBSEARCH_PRIMARY_ID.to_string());
                let selected = is_websearch_group;

                entries = entries.child(
                    div()
                        .id("entry-websearch-group")
                        .h(px(58.))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .when(selected, |d| {
                            d.bg(c(p.accent).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                        })
                        .hover(|d| d.bg(c(p.hover)))
                        .child(
                            div()
                                .w(px(3.))
                                .h_full()
                                .flex_none()
                                .when(selected, |d| d.bg(c(p.accent))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(12.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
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
                                                if selected {
                                                    p.accent_text()
                                                } else {
                                                    p.text_primary
                                                },
                                                "Web Search & Fetch",
                                            )
                                            .font_weight(weight(if selected { 600 } else { 500 }))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                        )
                                        .child(
                                            text(type_scale::SUB, p.text_secondary, summary)
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis(),
                                        ),
                                )
                                .child(dot(p, row_status)),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.selected.insert(pid.clone(), select_id.clone());
                            }
                            this.persist_prefs();
                            cx.notify();
                        })),
                );
                continue;
            }

            let effective = live.drafts.get(&(pid.clone(), id.clone())).unwrap_or(row);
            let label = if effective.assignment.label.is_empty() {
                id.clone()
            } else {
                effective.assignment.label.clone()
            };
            let selected = !is_websearch_group && id == a.id;
            let row_status = if effective.assignment.enabled {
                Status::Ok
            } else {
                Status::Idle
            };
            let summary = assignment_summary(&effective.assignment);
            let check_id = id.clone();
            let is_checked = live.skills_checked.contains(&id);

            entries = entries.child(
                div()
                    .id(SharedString::from(format!("entry-{id}")))
                    .h(px(58.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.bg(c(p.accent).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    })
                    .hover(|d| d.bg(c(p.hover)))
                    .child(
                        div()
                            .w(px(3.))
                            .h_full()
                            .flex_none()
                            .when(selected, |d| d.bg(c(p.accent))),
                    )
                    .when(is_skills, |d| {
                        d.child(
                            div().pl(px(10.)).flex_none().child(
                                Checkbox::new(SharedString::from(format!("skill-chk-{check_id}")))
                                    .checked(is_checked)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            if *checked {
                                                live.skills_checked.insert(check_id.clone());
                                            } else {
                                                live.skills_checked.remove(&check_id);
                                            }
                                        }
                                        cx.notify();
                                    })),
                            ),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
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
                                            if selected {
                                                p.accent_text()
                                            } else {
                                                p.text_primary
                                            },
                                            label,
                                        )
                                        .font_weight(weight(if selected { 600 } else { 500 }))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                    )
                                    .child(
                                        text(type_scale::SUB, p.text_secondary, summary)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    ),
                            )
                            .child(dot(p, row_status)),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(live) = &mut this.live {
                            live.selected.insert(pid.clone(), id.clone());
                        }
                        this.persist_prefs();
                        cx.notify();
                    })),
            );
        }
        list = list.child(entries);

        // ------------------------------------------------------------ 右栏：Detail 工作台
        let search_enabled = eff_search.is_some_and(|r| r.assignment.enabled);
        let fetch_enabled = eff_fetch.is_some_and(|r| r.assignment.enabled);
        let group_enabled = search_enabled || fetch_enabled;
        let header_enabled = if is_websearch_group {
            group_enabled
        } else {
            a.enabled
        };
        let entry_title = if is_websearch_group {
            "Web Search & Fetch".to_string()
        } else if a.label.is_empty() {
            a.id.clone()
        } else {
            a.label.clone()
        };
        let header_summary = if is_websearch_group {
            websearch_group_summary(
                eff_search.map(|r| &r.assignment),
                eff_fetch.map(|r| &r.assignment),
                &search_sources,
            )
        } else {
            assignment_summary(a)
        };
        let pid_enable = plugin.to_owned();
        let detail_sub = if is_websearch_group {
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(8.))
                .when(saved_search.is_some(), |d| {
                    d.child(mono_chip(p, WEBSEARCH_PRIMARY_ID, cx))
                })
                .when(saved_fetch.is_some(), |d| {
                    d.child(mono_chip(p, WEBSEARCH_FETCH_ID, cx))
                })
                .child(text(type_scale::SUB, p.text_secondary, header_summary))
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(mono_chip(p, a.id.clone(), cx))
                .child(text(type_scale::SUB, p.text_secondary, header_summary))
        };
        let detail_header = div()
            .px(px(28.))
            .py(px(18.))
            .border_b_1()
            .border_color(c(p.hairline))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(text(type_scale::H1, p.text_primary, entry_title))
                            .child(status_pill(
                                p,
                                if header_enabled {
                                    Status::Ok
                                } else {
                                    Status::Idle
                                },
                                if header_enabled {
                                    "已启用"
                                } else {
                                    "已停用"
                                },
                            )),
                    )
                    .child(detail_sub),
            )
            .child(
                div().flex_none().child(
                    Switch::new("enabled")
                        .label("启用")
                        .checked(header_enabled)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(live) = &mut this.live {
                                if is_websearch_group {
                                    edit_websearch_group(live, &pid_enable, |r| {
                                        r.assignment.enabled = *checked;
                                    });
                                } else {
                                    live.edit(&pid_enable, |r| r.assignment.enabled = *checked);
                                }
                            }
                            cx.notify();
                        })),
                ),
            );

        let specific = matches!(a.targets, Targets::Specific { .. });
        let pid_scope = plugin.to_owned();
        let mut detail_scroll = scroll_column("hub-matrix-detail")
            .px(px(28.))
            .pt(px(22.))
            .gap(px(20.));

        let mut form_inner = div()
            .w_full()
            .max_w(px(760.))
            .flex()
            .flex_col()
            .gap(px(20.));

        // MCP 条目专属分区：上游服务连接与鉴权凭据 / 合并后的内置 Web Search & Fetch 工具开关 + 搜索源 KeyPool
        if is_mcp {
            if is_websearch_group {
                form_inner = form_inner
                    .child(self.mcp_websearch_tools_section(
                        plugin,
                        saved_search.is_some(),
                        search_enabled,
                        saved_fetch.is_some(),
                        fetch_enabled,
                        cx,
                    ))
                    .child(self.mcp_search_sources_section(live, plugin, fetch_enabled, cx))
                    .child(hairline_h(p));
            } else if let Some(server) = live.mcp_servers.iter().find(|s| s.id == a.id) {
                form_inner = form_inner
                    .child(self.mcp_server_auth_section(live, server, cx))
                    .child(hairline_h(p));
            }
        }

        // 分区 1：分发给哪些 Agent
        let mut target_section = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(section_heading(p, IconName::Bot, "分发给哪些 Agent", None))
            .child(self.segmented(
                "scope",
                &["全局默认".into(), "指定 Agent".into()],
                usize::from(specific),
                move |this, i, _, _| {
                    if let Some(live) = &mut this.live {
                        let apply_scope = |r: &mut MatrixRow| match (i, &r.assignment.targets) {
                            (0, _) => r.assignment.targets = Targets::Global,
                            (_, Targets::Global) => {
                                r.assignment.targets = Targets::Specific { agents: vec![] }
                            }
                            _ => (),
                        };
                        if is_websearch_group {
                            edit_websearch_group(live, &pid_scope, apply_scope);
                        } else {
                            live.edit(&pid_scope, apply_scope);
                        }
                    }
                },
                cx,
            ));

        if let Targets::Specific { agents } = &a.targets {
            let mut available = live.agents.clone();
            available.extend(agents.iter().cloned());
            available.sort();
            available.dedup();
            let all_agents = available.clone();
            let pid_all = plugin.to_owned();
            let pid_none = plugin.to_owned();

            let mut grid = div()
                .p(px(14.))
                .rounded(px(8.))
                .bg(c(p.surface_subtle()))
                .border_1()
                .border_color(c(p.hairline))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("已选 {} / {} 个 Agent", agents.len(), available.len()),
                        ))
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    Button::new("target-select-all")
                                        .label("全选")
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(live) = &mut this.live {
                                                let apply_all = |r: &mut MatrixRow| {
                                                    r.assignment.targets = Targets::Specific {
                                                        agents: all_agents.clone(),
                                                    };
                                                };
                                                if is_websearch_group {
                                                    edit_websearch_group(live, &pid_all, apply_all);
                                                } else {
                                                    live.edit(&pid_all, apply_all);
                                                }
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("target-clear-all")
                                        .label("清空")
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(live) = &mut this.live {
                                                let apply_clear = |r: &mut MatrixRow| {
                                                    r.assignment.targets =
                                                        Targets::Specific { agents: vec![] };
                                                };
                                                if is_websearch_group {
                                                    edit_websearch_group(
                                                        live,
                                                        &pid_none,
                                                        apply_clear,
                                                    );
                                                } else {
                                                    live.edit(&pid_none, apply_clear);
                                                }
                                            }
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            let mut checks = div().flex().flex_wrap().gap(px(12.));
            for name in available {
                let pid_chk = plugin.to_owned();
                checks = checks.child(
                    div().w(px(150.)).child(
                        Checkbox::new(SharedString::from(format!("target-{name}")))
                            .label(name.clone())
                            .checked(agents.contains(&name))
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let apply_agent = |r: &mut MatrixRow| {
                                        if let Targets::Specific { agents } =
                                            &mut r.assignment.targets
                                        {
                                            agents.retain(|x| x != &name);
                                            if *checked {
                                                agents.push(name.clone());
                                            }
                                        }
                                    };
                                    if is_websearch_group {
                                        edit_websearch_group(live, &pid_chk, apply_agent);
                                    } else {
                                        live.edit(&pid_chk, apply_agent);
                                    }
                                }
                                cx.notify();
                            })),
                    ),
                );
            }
            grid = grid.child(checks);
            target_section = target_section.child(grid);
        } else {
            target_section = target_section.child(text(
                type_scale::SUB,
                p.text_secondary,
                "全局默认：自动对所有已接入本机网关的 Agent 生效。",
            ));
        }

        // 分区 2：加载模式
        let pid_mode = plugin.to_owned();
        let mode_hint = match (
            capability,
            is_websearch_group,
            a.load_mode == LoadMode::Dynamic,
        ) {
            (Some(Capability::Skills), _, true) => {
                "动态渐进：仅向 Agent 暴露 L1 轻量标题与摘要，命中任务时再按需读取 L2 正文与 L3 脚本。"
            }
            (Some(Capability::Skills), _, false) => {
                "静态常驻：直接物化到受管目录，适合高频核心工作流技能。"
            }
            (_, true, true) => {
                "动态渐进：将 web_search 与 fetch 隐藏出顶层 tools/list，改由 zenpie_find_tools 按需检索并展开 Schema（支持搜索 web_search / web_fetch / fetch）。"
            }
            (_, true, false) => {
                "静态常驻：将已启用的 web_search / fetch 直接暴露在顶层 tools/list 中，目标 Agent 无需检索即可调用。"
            }
            (_, false, true) => {
                "动态渐进：仅暴露统一检索入口（zenpie_find_tools），按需展开完整工具 Schema，显著节省上下文 Token。"
            }
            (_, false, false) => "静态常驻：始终向目标 Agent 暴露全部工具 Schema。",
        };
        let mode_section = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(section_heading(p, IconName::Settings2, "加载模式", None))
            .child(self.segmented(
                "load-mode",
                &["静态常驻 (Static)".into(), "动态渐进 (Dynamic)".into()],
                usize::from(a.load_mode == LoadMode::Dynamic),
                move |this, i, _, _| {
                    if let Some(live) = &mut this.live {
                        let next_mode = if i == 0 {
                            LoadMode::Static
                        } else {
                            LoadMode::Dynamic
                        };
                        if is_websearch_group {
                            edit_websearch_group(live, &pid_mode, |r| {
                                r.assignment.load_mode = next_mode;
                            });
                        } else {
                            live.edit(&pid_mode, |r| r.assignment.load_mode = next_mode);
                        }
                    }
                },
                cx,
            ))
            .child(text(type_scale::SUB, p.text_secondary, mode_hint));

        form_inner = form_inner
            .child(target_section)
            .child(hairline_h(p))
            .child(mode_section);
        detail_scroll = detail_scroll.child(form_inner);

        // 底部吸底操作栏
        let id_cancel = row_key(saved);
        let pid_cancel_ws = plugin.to_owned();
        let save_row = active_row.clone();
        let save_ws_batch: Vec<MatrixRow> = if is_websearch_group {
            [eff_search, eff_fetch]
                .into_iter()
                .flatten()
                .cloned()
                .map(|mut r| {
                    r.assignment.targets = a.targets.clone();
                    r.assignment.load_mode = a.load_mode;
                    r
                })
                .collect()
        } else {
            Vec::new()
        };
        let pid_apply_all = plugin.to_owned();
        let template_assignment = a.clone();

        let footer = div()
            .h(px(size::STICKY_BAR_H + 4.))
            .flex_none()
            .px(px(28.))
            .border_t_1()
            .border_color(c(p.hairline))
            .bg(c(p.elevated))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(text(
                type_scale::SUB,
                if dirty { p.warn } else { p.text_secondary },
                if dirty {
                    "当前条目有未保存修改"
                } else {
                    "配置已与宿主同步"
                },
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(is_skills, |d| {
                        d.child(
                            Button::new("apply-current-to-all-skills")
                                .label("应用此配置到全部 Skills")
                                .outline()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let batch: Vec<MatrixRow> = live
                                            .rows
                                            .iter()
                                            .filter(|r| r.plugin_id == pid_apply_all)
                                            .cloned()
                                            .map(|mut r| {
                                                r.assignment.enabled = template_assignment.enabled;
                                                r.assignment.targets =
                                                    template_assignment.targets.clone();
                                                r.assignment.load_mode =
                                                    template_assignment.load_mode;
                                                r
                                            })
                                            .collect();
                                        if !batch.is_empty() {
                                            let _ = live.tx.send(Command::SaveMatrixBatch(batch));
                                            live.message =
                                                Some("正在将当前配置应用到全部 Skills…".into());
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("cancel")
                            .label("取消")
                            .ghost()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    if is_websearch_group {
                                        live.drafts.remove(&(
                                            pid_cancel_ws.clone(),
                                            WEBSEARCH_PRIMARY_ID.to_string(),
                                        ));
                                        live.drafts.remove(&(
                                            pid_cancel_ws.clone(),
                                            WEBSEARCH_FETCH_ID.to_string(),
                                        ));
                                    } else {
                                        live.drafts.remove(&id_cancel);
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("save")
                            .label("保存变更")
                            .primary()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let sent = if is_websearch_group && !save_ws_batch.is_empty() {
                                        live.tx
                                            .send(Command::SaveMatrixBatch(save_ws_batch.clone()))
                                            .is_ok()
                                    } else {
                                        live.tx.send(Command::SaveMatrix(save_row.clone())).is_ok()
                                    };
                                    live.message = Some(
                                        if sent {
                                            "正在保存…"
                                        } else {
                                            "连接已关闭，分配尚未保存"
                                        }
                                        .into(),
                                    );
                                }
                                cx.notify();
                            })),
                    ),
            );

        let detail_pane = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(c(p.elevated))
            .flex()
            .flex_col()
            .child(detail_header)
            .child(detail_scroll)
            .child(footer);

        div()
            .size_full()
            .flex()
            .child(list)
            .child(detail_pane)
            .into_any_element()
    }

    /// 上游远程 MCP 服务的连接、鉴权请求头与 KeyPool 凭据管理区（支持查看掩码、添加/轮换/删除 Key、编辑连接、在线测试、删除服务）。
    fn mcp_server_auth_section(
        &self,
        live: &LiveMatrix,
        server: &McpServerInfo,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let tx_edit = live.tx.clone();
        let server_edit = server.clone();
        let test_id = server.id.clone();
        let del_id = server.id.clone();
        let del_id_confirm = server.id.clone();
        let confirming_delete = live.pending_delete_mcp.as_deref() == Some(server.id.as_str());

        let source_badge = match server
            .source
            .as_ref()
            .and_then(|s| s.get("kind"))
            .and_then(serde_json::Value::as_str)
        {
            Some("registry") => "Official Registry",
            _ => "自定义 HTTP",
        };

        let mut actions = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                Button::new(SharedString::from(format!("mcp-srv-test-{}", server.id)))
                    .label("测试连接")
                    .icon(IconName::RefreshCw)
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::TestMcpServer {
                                id: test_id.clone(),
                            });
                            live.message = Some("正在测试远程 MCP 连通性…".into());
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("mcp-srv-edit-{}", server.id)))
                    .label("编辑连接与鉴权")
                    .primary()
                    .outline()
                    .compact()
                    .on_click(move |_, window, cx| {
                        open_edit_mcp_server_sheet(
                            window,
                            cx,
                            tx_edit.clone(),
                            server_edit.clone(),
                        );
                    }),
            );

        if confirming_delete {
            actions = actions
                .child(
                    Button::new(SharedString::from(format!("mcp-srv-del-ok-{}", server.id)))
                        .label("确认删除")
                        .danger()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.pending_delete_mcp = None;
                                let _ = live.tx.send(Command::DeleteMcpServer {
                                    id: del_id_confirm.clone(),
                                });
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!(
                        "mcp-srv-del-cancel-{}",
                        server.id
                    )))
                    .label("取消")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            live.pending_delete_mcp = None;
                        }
                        cx.notify();
                    })),
                );
        } else {
            actions = actions.child(
                Button::new(SharedString::from(format!("mcp-srv-del-{}", server.id)))
                    .label("删除服务")
                    .danger()
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            live.pending_delete_mcp = Some(del_id.clone());
                        }
                        cx.notify();
                    })),
            );
        }

        let mut card = surface_card(p)
            .p(px(16.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::Network,
                "连接与鉴权凭据",
                Some(actions.into_any_element()),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(subtle_pill(p, "Streamable HTTP"))
                    .child(subtle_pill(p, source_badge))
                    .child(mono_chip(p, server.url.clone(), cx)),
            );

        if let Some(res) = live.mcp_test_results.get(&server.id) {
            let banner_text = if res.ok {
                match res.tool_count {
                    Some(n) => format!("连通正常 · 探测到 {n} 个工具 · 耗时 {}ms", res.latency_ms),
                    None => format!("连通正常 · 耗时 {}ms", res.latency_ms),
                }
            } else {
                format!(
                    "连通测试失败（{}ms）：{}",
                    res.latency_ms,
                    res.message.as_deref().unwrap_or("未知错误")
                )
            };
            card = card.child(status_pill(
                p,
                if res.ok { Status::Ok } else { Status::Error },
                banner_text,
            ));
        }

        if server.auth_headers.is_empty() {
            let tx_add_auth = live.tx.clone();
            let srv_add_auth = server.clone();
            card = card.child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "当前未配置鉴权请求头（匿名访问）。若此 MCP 服务需要 API Key，请点击右侧配置。",
                    ))
                    .child(
                        Button::new(SharedString::from(format!(
                            "mcp-srv-add-auth-{}",
                            server.id
                        )))
                        .label("+ 添加鉴权 Key")
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_edit_mcp_server_sheet(
                                window,
                                cx,
                                tx_add_auth.clone(),
                                srv_add_auth.clone(),
                            );
                        }),
                    ),
            );
            return card;
        }

        for hdr in &server.auth_headers {
            let tx_add = live.tx.clone();
            let pl = server.plugin_id.clone();
            let pool_name = hdr.pool.clone();
            let add_title = format!("添加 MCP 密钥 · {} ({})", server.label, hdr.name);
            let header_title = if hdr.bearer {
                format!("{} (Bearer)", hdr.name)
            } else {
                hdr.name.clone()
            };

            let mut hdr_block = div()
                .pt(px(10.))
                .border_t_1()
                .border_color(c(p.hairline))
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
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(text(type_scale::BODY, p.text_primary, header_title))
                                .child(mono_chip(
                                    p,
                                    format!("{}/{}", server.plugin_id, hdr.pool),
                                    cx,
                                ))
                                .when(hdr.keys.is_empty(), |d| {
                                    d.child(status_pill(p, Status::Warn, "未绑定密钥"))
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "mcp-hdr-add-{}-{}",
                                server.id, hdr.pool
                            )))
                            .label(if hdr.keys.is_empty() {
                                "立即添加 Key"
                            } else {
                                "+ 添加 Key"
                            })
                            .when(hdr.keys.is_empty(), |b| b.primary())
                            .when(!hdr.keys.is_empty(), |b| b.outline())
                            .compact()
                            .on_click(move |_, window, cx| {
                                open_add_key_sheet(
                                    window,
                                    cx,
                                    tx_add.clone(),
                                    pl.clone(),
                                    pool_name.clone(),
                                    add_title.clone(),
                                );
                            }),
                        ),
                );

            for k in &hdr.keys {
                let st = match k.health.as_str() {
                    "healthy" => Status::Ok,
                    "cooldown" | "half_open" => Status::Warn,
                    _ => Status::Error,
                };
                let health_label = match (k.health.as_str(), k.cooldown_secs) {
                    ("healthy", _) => "健康".to_string(),
                    ("cooldown", Some(sec)) => format!("冷却 {sec}s"),
                    ("cooldown", None) => "冷却中".to_string(),
                    ("half_open", _) => "半开试探".to_string(),
                    _ => "401 失效".to_string(),
                };
                let tx_ek = live.tx.clone();
                let pl_e = server.plugin_id.clone();
                let po_e = hdr.pool.clone();
                let key_clone = k.clone();
                let pl_r = server.plugin_id.clone();
                let po_r = hdr.pool.clone();
                let kid = k.id;
                hdr_block = hdr_block.child(
                    div()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(6.))
                        .bg(c(p.surface_subtle()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(text(type_scale::SUB, p.text_primary, k.label.clone()))
                                .child(mono(p.text_secondary, k.masked.clone(), cx))
                                .child(status_pill(p, st, health_label)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "mcp-key-edit-{}-{}-{kid}",
                                        server.id, hdr.pool
                                    )))
                                    .label("修改 Key")
                                    .outline()
                                    .compact()
                                    .on_click(
                                        move |_, window, cx| {
                                            open_edit_key_sheet(
                                                window,
                                                cx,
                                                tx_ek.clone(),
                                                pl_e.clone(),
                                                po_e.clone(),
                                                key_clone.clone(),
                                            );
                                        },
                                    ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "mcp-key-del-{}-{}-{kid}",
                                        server.id, hdr.pool
                                    )))
                                    .label("删除")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::RemovePoolKey {
                                                plugin: pl_r.clone(),
                                                pool: po_r.clone(),
                                                key_id: kid,
                                            });
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
            }
            card = card.child(hdr_block);
        }
        card
    }

    /// 合并后的内置搜索与抓取工具开关卡片（独立控制 `web_search` 与 `fetch`，底层仍保持双分配兼容）。
    fn mcp_websearch_tools_section(
        &self,
        plugin_id: &str,
        has_search: bool,
        search_enabled: bool,
        has_fetch: bool,
        fetch_enabled: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let enabled_cnt =
            usize::from(has_search && search_enabled) + usize::from(has_fetch && fetch_enabled);
        let total_cnt = usize::from(has_search) + usize::from(has_fetch);
        let mut card = surface_card(p)
            .p(px(16.))
            .gap(px(10.))
            .child(section_heading(
                p,
                IconName::Globe,
                "内置搜索与抓取工具",
                Some(
                    subtle_pill(p, format!("已启用 {enabled_cnt}/{total_cnt} 个工具"))
                        .into_any_element(),
                ),
            ));

        if has_search {
            let pid = plugin_id.to_string();
            card = card.child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(text(type_scale::BODY, p.text_primary, "Web Search"))
                                    .child(mono_chip(p, WEBSEARCH_PRIMARY_ID, cx)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "联网搜索网页摘要与最新资料（按下方搜索源优先级自动回退）",
                            )),
                    )
                    .child(
                        div().flex_none().child(
                            Switch::new("ws-toggle-web-search")
                                .checked(search_enabled)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        edit_matrix_row(live, &pid, WEBSEARCH_PRIMARY_ID, |r| {
                                            r.assignment.enabled = *checked
                                        });
                                    }
                                    cx.notify();
                                })),
                        ),
                    ),
            );
        }

        if has_fetch {
            let pid = plugin_id.to_string();
            card = card.child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(text(type_scale::BODY, p.text_primary, "Fetch"))
                                    .child(mono_chip(p, WEBSEARCH_FETCH_ID, cx)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "抓取指定网页正文（依赖支持 extract 的搜索源：AnySearch / Tavily / Exa）",
                            )),
                    )
                    .child(
                        div().flex_none().child(
                            Switch::new("ws-toggle-fetch")
                                .checked(fetch_enabled)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        edit_matrix_row(
                                            live,
                                            &pid,
                                            WEBSEARCH_FETCH_ID,
                                            |r| r.assignment.enabled = *checked,
                                        );
                                    }
                                    cx.notify();
                                })),
                        ),
                    ),
            );
        }
        card
    }

    /// 内置联网搜索工具（`web_search` / `fetch`）的搜索源与 KeyPool 内联管理区。
    fn mcp_search_sources_section(
        &self,
        live: &LiveMatrix,
        plugin_id: &str,
        fetch_enabled: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let sources = search_sources_from_settings(&live.mcp_settings);
        let enabled_count = sources.iter().filter(|s| s.enabled).count();
        let extract_count = sources
            .iter()
            .filter(|s| s.enabled && s.supports_extract())
            .count();

        let tx_add_src = live.tx.clone();
        let pid_add = plugin_id.to_string();
        let existing_add = sources.clone();

        let mut card = surface_card(p)
            .p(px(16.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::Globe,
                format!("联网搜索源与 API Key（{} 个源）", sources.len()),
                Some(
                    Button::new("mcp-search-add-src")
                        .label("添加搜索源")
                        .icon(IconName::Plus)
                        .primary()
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_search_source_sheet(
                                window,
                                cx,
                                tx_add_src.clone(),
                                pid_add.clone(),
                                existing_add.clone(),
                                None,
                                None,
                            );
                        })
                        .into_any_element(),
                ),
            ));

        if enabled_count == 0 {
            card = card.child(status_pill(
                p,
                Status::Warn,
                "尚未启用任何搜索源：请添加 AnySearch / Tavily / Exa / Brave / SearXNG",
            ));
        } else if fetch_enabled && extract_count == 0 {
            card = card.child(status_pill(
                p,
                Status::Warn,
                "fetch 需要启用支持 extract 的搜索源（AnySearch / Tavily / Exa）",
            ));
        }

        for (idx, src) in sources.iter().enumerate() {
            let pid_toggle = plugin_id.to_string();
            let mut toggled_on = sources.clone();
            toggled_on[idx].enabled = true;
            let mut toggled_off = sources.clone();
            toggled_off[idx].enabled = false;

            let tx_edit = live.tx.clone();
            let pid_edit = plugin_id.to_string();
            let existing_edit = sources.clone();

            let pid_del = plugin_id.to_string();
            let mut after_del = sources.clone();
            after_del.remove(idx);

            let mut row_actions = div().flex_none().flex().items_center().gap(px(6.));
            if idx > 0 {
                let pid_up = plugin_id.to_string();
                let mut moved = sources.clone();
                moved.swap(idx - 1, idx);
                row_actions = row_actions.child(
                    Button::new(SharedString::from(format!("src-up-{idx}")))
                        .label("上移")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SaveMcpSearchSources {
                                    plugin_id: pid_up.clone(),
                                    sources: moved.clone(),
                                });
                            }
                            cx.notify();
                        })),
                );
            }
            row_actions = row_actions
                .child(
                    Switch::new(SharedString::from(format!("src-en-{idx}")))
                        .checked(src.enabled)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SaveMcpSearchSources {
                                    plugin_id: pid_toggle.clone(),
                                    sources: if *checked {
                                        toggled_on.clone()
                                    } else {
                                        toggled_off.clone()
                                    },
                                });
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("src-edit-{idx}")))
                        .label("编辑")
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_search_source_sheet(
                                window,
                                cx,
                                tx_edit.clone(),
                                pid_edit.clone(),
                                existing_edit.clone(),
                                Some(idx),
                                None,
                            );
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("src-del-{idx}")))
                        .label("移除")
                        .danger()
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SaveMcpSearchSources {
                                    plugin_id: pid_del.clone(),
                                    sources: after_del.clone(),
                                });
                            }
                            cx.notify();
                        })),
                );

            let mut src_block = div()
                .pt(px(10.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(text(type_scale::BODY, p.text_primary, src.id.clone()))
                                .child(subtle_pill(p, src.kind.clone()))
                                .when(src.supports_extract(), |d| {
                                    d.child(subtle_pill(p, "支持 fetch"))
                                })
                                .child(mono_chip(p, src.base_url.clone(), cx)),
                        )
                        .child(row_actions),
                );

            if let Some(pool_name) = src.effective_pool() {
                let keys = live
                    .keypools
                    .iter()
                    .find(|kp| kp.plugin == plugin_id && kp.pool == pool_name)
                    .map(|kp| kp.keys.as_slice())
                    .unwrap_or(&[]);
                let tx_add_k = live.tx.clone();
                let pl_k = plugin_id.to_string();
                let po_k = pool_name.to_string();
                let title_k = format!("添加搜索源 API Key · {} ({pool_name})", src.id);

                src_block = src_block.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(mono_chip(p, format!("{plugin_id}/{pool_name}"), cx))
                                .when(keys.is_empty(), |d| {
                                    if src.allows_anonymous() {
                                        d.child(subtle_pill(
                                            p,
                                            "未绑 Key（当前匿名可用，绑 Key 可提额）",
                                        ))
                                    } else {
                                        d.child(status_pill(p, Status::Warn, "未绑定 API Key"))
                                    }
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("src-add-key-{idx}")))
                                .label("+ 添加 Key")
                                .outline()
                                .compact()
                                .on_click(move |_, window, cx| {
                                    open_add_key_sheet(
                                        window,
                                        cx,
                                        tx_add_k.clone(),
                                        pl_k.clone(),
                                        po_k.clone(),
                                        title_k.clone(),
                                    );
                                }),
                        ),
                );

                for k in keys {
                    let st = match k.health.as_str() {
                        "healthy" => Status::Ok,
                        "cooldown" | "half_open" => Status::Warn,
                        _ => Status::Error,
                    };
                    let tx_ek = live.tx.clone();
                    let pl_e = plugin_id.to_string();
                    let po_e = pool_name.to_string();
                    let key_clone = k.clone();
                    let pl_r = plugin_id.to_string();
                    let po_r = pool_name.to_string();
                    let kid = k.id;
                    src_block = src_block.child(
                        div()
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .bg(c(p.surface_subtle()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(text(type_scale::SUB, p.text_primary, k.label.clone()))
                                    .child(mono(p.text_secondary, k.masked.clone(), cx))
                                    .child(status_pill(p, st, k.health.clone())),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "src-key-edit-{idx}-{kid}"
                                        )))
                                        .label("修改 Key")
                                        .outline()
                                        .compact()
                                        .on_click(
                                            move |_, window, cx| {
                                                open_edit_key_sheet(
                                                    window,
                                                    cx,
                                                    tx_ek.clone(),
                                                    pl_e.clone(),
                                                    po_e.clone(),
                                                    key_clone.clone(),
                                                );
                                            },
                                        ),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "src-key-del-{idx}-{kid}"
                                        )))
                                        .label("删除")
                                        .danger()
                                        .ghost()
                                        .compact()
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(live) = &mut this.live {
                                                    let _ = live.tx.send(Command::RemovePoolKey {
                                                        plugin: pl_r.clone(),
                                                        pool: po_r.clone(),
                                                        key_id: kid,
                                                    });
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            ),
                    );
                }
            } else {
                src_block = src_block.child(subtle_pill(p, "匿名访问（无需 KeyPool）"));
            }

            card = card.child(src_block);
        }

        // 自动索引尚未加入的内置搜索源（AnySearch / Tavily / Exa / Brave / SearXNG），无需手动输入即可一键启用或绑定 API Key
        const BUILTIN_SEARCH_CATALOG: [(&str, &str, bool, bool); 5] = [
            ("anysearch", "AnySearch", true, true),
            ("tavily", "Tavily", true, false),
            ("exa", "Exa", true, false),
            ("brave", "Brave Search", false, false),
            ("searxng", "SearXNG（自建）", false, true),
        ];
        let missing_builtins: Vec<_> = BUILTIN_SEARCH_CATALOG
            .iter()
            .filter(|(kind, _, _, _)| {
                !sources
                    .iter()
                    .any(|s| s.kind.eq_ignore_ascii_case(kind) || s.id.eq_ignore_ascii_case(kind))
            })
            .copied()
            .collect();
        if !missing_builtins.is_empty() {
            let mut catalog_box = div()
                .pt(px(10.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "更多内置搜索源（已自动索引，点击即可添加并绑定 Key）",
                ));
            for (kind, display, supports_extract, allows_anon) in missing_builtins {
                let existing_key_count = live
                    .keypools
                    .iter()
                    .find(|kp| kp.plugin == plugin_id && kp.pool == kind)
                    .map_or(0, |kp| kp.keys.len());
                let mut row_btns = div().flex_none().flex().items_center().gap(px(6.));
                if kind == "searxng" {
                    let tx_s = live.tx.clone();
                    let pid_s = plugin_id.to_string();
                    let existing_s = sources.clone();
                    row_btns = row_btns.child(
                        Button::new("builtin-src-add-searxng")
                            .label("配置自建地址")
                            .outline()
                            .compact()
                            .on_click(move |_, window, cx| {
                                open_search_source_sheet(
                                    window,
                                    cx,
                                    tx_s.clone(),
                                    pid_s.clone(),
                                    existing_s.clone(),
                                    None,
                                    Some("searxng"),
                                );
                            }),
                    );
                } else {
                    let mut with_new = sources.clone();
                    with_new.push(SearchSourceDraft {
                        id: kind.to_string(),
                        kind: kind.to_string(),
                        base_url: default_search_base_url(kind).to_string(),
                        pool: Some(kind.to_string()),
                        enabled: true,
                    });
                    let pid_add_only = plugin_id.to_string();
                    let sources_add_only = with_new.clone();
                    let tx_key = live.tx.clone();
                    let pid_key = plugin_id.to_string();
                    let sources_with_key = with_new;
                    let key_title = format!("绑定搜索源 API Key · {display} ({kind})");

                    if allows_anon || existing_key_count > 0 {
                        row_btns = row_btns.child(
                            Button::new(SharedString::from(format!("builtin-src-enable-{kind}")))
                                .label("一键启用")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::SaveMcpSearchSources {
                                            plugin_id: pid_add_only.clone(),
                                            sources: sources_add_only.clone(),
                                        });
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    row_btns = row_btns.child(
                        Button::new(SharedString::from(format!("builtin-src-key-{kind}")))
                            .label(if existing_key_count > 0 {
                                "+ 添加 Key"
                            } else {
                                "启用并绑 Key"
                            })
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::SaveMcpSearchSources {
                                        plugin_id: pid_key.clone(),
                                        sources: sources_with_key.clone(),
                                    });
                                }
                                open_add_key_sheet(
                                    window,
                                    cx,
                                    tx_key.clone(),
                                    pid_key.clone(),
                                    kind.to_string(),
                                    key_title.clone(),
                                );
                                cx.notify();
                            })),
                    );
                }

                catalog_box = catalog_box.child(
                    div()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(6.))
                        .bg(c(p.surface_subtle()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(text(type_scale::SUB, p.text_primary, display))
                                .child(mono_chip(p, format!("{plugin_id}/{kind}"), cx))
                                .when(supports_extract, |d| d.child(subtle_pill(p, "支持 fetch")))
                                .when(existing_key_count > 0, |d| {
                                    d.child(status_pill(
                                        p,
                                        Status::Ok,
                                        format!("已绑 {existing_key_count} 把 Key"),
                                    ))
                                }),
                        )
                        .child(row_btns),
                );
            }
            card = card.child(catalog_box);
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use zenpie_decl::Assignment;

    use super::*;

    fn row(id: &str, enabled: bool, load_mode: LoadMode) -> MatrixRow {
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: id.into(),
                label: id.into(),
                enabled,
                targets: Targets::Global,
                load_mode,
            },
        }
    }

    #[core::prelude::v1::test]
    fn websearch_and_fetch_collapse_into_one_visible_mcp_entry() {
        let r1 = row("context7", true, LoadMode::Static);
        let r2 = row("web_search", true, LoadMode::Dynamic);
        let r3 = row("fetch", false, LoadMode::Dynamic);
        let refs = vec![&r1, &r2, &r3];
        assert_eq!(visible_matrix_entry_count(Some(Capability::Mcp), &refs), 2);
        assert_eq!(
            visible_matrix_entry_count(Some(Capability::Skills), &refs),
            3
        );
    }

    #[core::prelude::v1::test]
    fn websearch_group_summary_reflects_tools_sources_and_mode() {
        let s_off = row("web_search", false, LoadMode::Static).assignment;
        let f_off = row("fetch", false, LoadMode::Static).assignment;
        assert_eq!(
            websearch_group_summary(Some(&s_off), Some(&f_off), &[]),
            "已停用"
        );

        let s_on = row("web_search", true, LoadMode::Dynamic).assignment;
        let f_on = row("fetch", true, LoadMode::Dynamic).assignment;
        let sources = vec![SearchSourceDraft {
            id: "anysearch".into(),
            kind: "anysearch".into(),
            base_url: "https://api.anysearch.com".into(),
            pool: Some("anysearch".into()),
            enabled: true,
        }];
        assert_eq!(
            websearch_group_summary(Some(&s_on), Some(&f_on), &sources),
            "search · fetch · anysearch · 动态渐进"
        );
        assert_eq!(
            websearch_group_summary(Some(&s_on), Some(&f_off), &[]),
            "仅 search · 待配源 · 混合模式"
        );
    }
}
