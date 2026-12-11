//! `480px` `Presence` 滑出式右侧详情抽屉主框架、分配范围、加载方式与技能审阅面板（`ui/matrix/inspector.rs`）。
//!
//! MCP 服务与内置联网搜索源池详情位于 `ui/matrix/inspector_search.rs`。

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tokio::sync::oneshot;
use zenpie_agent::skills_discovery as skills;
use zenpie_decl::{LoadMode, Targets};

use super::app_grid::WEBSEARCH_GROUP_ROW_ID;
use super::{
    MatrixWorkbenchView, SkillOriginKind, SkillOriginMeta, WorkbenchProps, cached_skill_meta,
    friendly_tool_label, invalidate_skill_meta_cache, is_builtin_search_id,
};
use crate::matrix::{
    Capability, MatrixRow, PEER_PREFIX, is_agent_enabled_on_assignment, toggle_agent_on_assignment,
};
use crate::pages::Status;
use crate::plugins::{PluginDrawerRequest, PluginDrawerResponse, PluginHost};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, hairline_h, mono, mono_chip, scroll_column, shadow_overlay,
    shadow_thumb, status_pill, text, tonal_section, weight,
};
use crate::ui::motion::state_layer_hover;

const SKILL_MD_PAGE_BYTES: usize = 8_000;

fn read_local_skill_markdown(rel_display_path: &str, skill_id: &str) -> Option<String> {
    let dirs = zenpie_x::dirs::Dirs::resolve(None).ok()?;
    let skills_root = dirs.data.join("skills");
    let rel = rel_display_path
        .trim()
        .strip_prefix("skills/")
        .unwrap_or(rel_display_path.trim());
    if rel.is_empty() || rel.contains("..") {
        return None;
    }
    let primary = skills_root.join(rel).join("SKILL.md");
    if let Ok(content) = std::fs::read_to_string(&primary) {
        return Some(content);
    }
    if !skill_id.contains(['/', '\\'])
        && skill_id != ".."
        && let Ok(content) = std::fs::read_to_string(skills_root.join(skill_id).join("SKILL.md"))
    {
        return Some(content);
    }
    None
}

fn delete_remote_skill_from_disk(plugin_id: &str, skill_id: &str) -> Result<(), String> {
    if skill_id.is_empty()
        || skill_id == "."
        || skill_id == ".."
        || skill_id.contains(['/', '\\', ':'])
    {
        return Err("技能标识不合法，已拒绝删除".into());
    }
    let dirs = zenpie_x::dirs::Dirs::resolve(None).map_err(|e| e.to_string())?;
    let lock_path = dirs.data.join("skills-lock.json");
    if lock_path.is_file() {
        let bytes = std::fs::read(&lock_path).map_err(|e| e.to_string())?;
        let mut root: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let mut rel_to_remove: Option<String> = None;
        if let Some(map) = root
            .get_mut("skills")
            .and_then(serde_json::Value::as_object_mut)
            && let Some(removed) = map.remove(skill_id)
        {
            rel_to_remove = removed
                .get("path")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .or_else(|| Some(skill_id.to_string()));
        }
        let encoded = serde_json::to_vec_pretty(&root).map_err(|e| e.to_string())?;
        zenpie_x::atomic_write_restricted(&lock_path, &encoded).map_err(|e| e.to_string())?;

        if let Some(rel) = rel_to_remove {
            let norm = rel.trim().trim_matches('/').replace('\\', "/");
            if !norm.is_empty()
                && !norm.contains("..")
                && !norm.starts_with("local/")
                && norm != "local"
            {
                let target_dir = dirs.data.join("skills").join(&norm);
                if target_dir.starts_with(dirs.data.join("skills")) && target_dir.is_dir() {
                    let _ = std::fs::remove_dir_all(&target_dir);
                }
            }
        }
    }
    let _ = plugin_id;
    invalidate_skill_meta_cache();
    Ok(())
}

fn compact_segmented_toggle(
    p: &Palette,
    id_prefix: &str,
    options: [&'static str; 2],
    selected: usize,
    on_select: impl Fn(&mut MatrixWorkbenchView, usize, &mut Window, &mut Context<MatrixWorkbenchView>)
    + Clone
    + 'static,
    cx: &mut Context<MatrixWorkbenchView>,
) -> Div {
    let hover_bg = state_layer_hover(p, false);
    let thumb = shadow_thumb(p);
    let mut track = div()
        .flex()
        .p(px(size::TRACK_PADDING))
        .gap(px(2.))
        .rounded(px(size::COMPACT_TRACK_RADIUS))
        .bg(c(p.segment_track));
    for (idx, lbl) in options.into_iter().enumerate() {
        let active = idx == selected;
        let handler = on_select.clone();
        let shadows = thumb.clone();
        track = track.child(
            div()
                .id(SharedString::from(format!("{id_prefix}-{idx}")))
                .h(px(26.))
                .px(px(11.))
                .rounded(px(size::COMPACT_CONTROL_RADIUS))
                .cursor_pointer()
                .when(active, move |d| d.bg(c(p.segment_thumb)).shadow(shadows))
                .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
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
                    .font_weight(weight(if active { 600 } else { 500 })),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    handler(this, idx, window, cx);
                })),
        );
    }
    div().flex().child(track)
}

impl MatrixWorkbenchView {
    pub(super) fn build_inspector_panel(
        &mut self,
        props: &WorkbenchProps,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &props.palette;
        let target_id = self
            .inspected_entry_id
            .clone()
            .or_else(|| self.last_inspected_entry_id.clone())
            .or_else(|| props.current_entry_id.clone())
            .unwrap_or_default();

        let is_ws_group = props.capability == Capability::Mcp
            && (target_id == WEBSEARCH_GROUP_ROW_ID || is_builtin_search_id(&target_id));

        let target_rows: Vec<MatrixRow> = if is_ws_group {
            props
                .rows
                .iter()
                .filter(|r| is_builtin_search_id(&r.assignment.id))
                .cloned()
                .collect()
        } else {
            props
                .rows
                .iter()
                .filter(|r| r.assignment.id == target_id)
                .cloned()
                .collect()
        };

        let Some(primary_row) = target_rows.first().cloned() else {
            return div()
                .size_full()
                .bg(c(p.elevated))
                .border_l_1()
                .border_color(c(p.hairline))
                .p(px(24.))
                .child(text(type_scale::SUB, p.text_secondary, "该条目已被移除。"));
        };

        let title = if is_ws_group {
            "联网搜索与网页抓取".to_string()
        } else if primary_row.assignment.label.trim().is_empty() {
            primary_row.assignment.id.clone()
        } else {
            primary_row.assignment.label.clone()
        };
        let group_enabled = target_rows.iter().any(|r| r.assignment.enabled);
        let id_chip_text = if is_ws_group {
            "web_search · fetch".to_string()
        } else {
            primary_row.assignment.id.clone()
        };

        let rows_for_switch = target_rows.clone();
        let header = div()
            .w_full()
            .flex_shrink_0()
            .px(px(20.))
            .py(px(16.))
            .border_b_1()
            .border_color(c(p.hairline))
            .flex()
            .items_start()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                text(type_scale::GROUP, p.text_primary, title)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .child(status_pill(
                                p,
                                if group_enabled {
                                    Status::Ok
                                } else {
                                    Status::Idle
                                },
                                if group_enabled {
                                    "已启用"
                                } else {
                                    "已停用"
                                },
                            )),
                    )
                    .child(div().flex().child(mono_chip(p, id_chip_text, cx))),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Switch::new("inspector-enable-switch")
                            .cursor_pointer()
                            .checked(group_enabled)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                let batch: Vec<MatrixRow> = rows_for_switch
                                    .iter()
                                    .cloned()
                                    .map(|mut r| {
                                        r.assignment.enabled = *checked;
                                        r
                                    })
                                    .collect();
                                this.dispatch_row_mutation(None, batch, cx);
                            })),
                    )
                    .child(
                        div()
                            .debug_selector(|| "inspector-close-btn".to_string())
                            .child(
                                Button::new("inspector-close-btn")
                                    .icon(IconName::Close)
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inspected_entry_id = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

        let mut body = scroll_column("matrix-inspector-scroll")
            .px(px(20.))
            .pt(px(16.))
            .gap(px(14.));

        if is_ws_group {
            body = body
                .child(self.inspector_websearch_tools_card(props, &target_rows, cx))
                .child(self.inspector_search_sources_card(props, cx));
        } else if props.capability == Capability::Mcp {
            if let Some(peer_id) = primary_row.assignment.id.strip_prefix(PEER_PREFIX) {
                body = body.child(self.inspector_peer_mcp_card(props, &primary_row, peer_id, cx));
            } else if let Some(srv) = props
                .mcp_servers
                .iter()
                .find(|s| s.id == primary_row.assignment.id)
            {
                body = body.child(self.inspector_mcp_server_card(props, srv, cx));
            }
        } else {
            let meta = cached_skill_meta(&props.plugin_id, &primary_row.assignment.id);
            body = body.child(self.inspector_skill_card(props, &primary_row, &meta, cx));
        }

        body = body
            .child(self.inspector_targets_card(props, &primary_row, &target_rows, cx))
            .child(self.inspector_load_mode_card(props, &primary_row, &target_rows, cx));

        div()
            .debug_selector(|| "matrix-inspector-panel".to_string())
            .size_full()
            .bg(c(p.elevated))
            .border_l_1()
            .border_color(c(p.hairline))
            .shadow(shadow_overlay(p))
            .flex()
            .flex_col()
            .child(header)
            .child(body)
    }

    fn inspector_targets_card(
        &self,
        props: &WorkbenchProps,
        primary_row: &MatrixRow,
        target_rows: &[MatrixRow],
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &props.palette;
        let is_specific = matches!(primary_row.assignment.targets, Targets::Specific { .. });
        let all_cols: Vec<String> = props.agent_columns.iter().map(|c| c.id.clone()).collect();
        let rows_scope = target_rows.to_vec();
        let cols_for_scope = all_cols.clone();

        let mut card = tonal_section(p).p(px(16.)).gap(px(10.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(text(
                    type_scale::GROUP,
                    p.text_primary,
                    "分配给哪些 AI 工具",
                ))
                .child(compact_segmented_toggle(
                    p,
                    "insp-target-scope",
                    ["全部工具", "指定工具"],
                    usize::from(is_specific),
                    move |this, idx, _, cx| {
                        let batch: Vec<MatrixRow> = rows_scope
                            .iter()
                            .cloned()
                            .map(|mut r| {
                                r.assignment.targets = if idx == 0 {
                                    Targets::Global
                                } else {
                                    Targets::Specific {
                                        agents: cols_for_scope.clone(),
                                    }
                                };
                                r
                            })
                            .collect();
                        this.dispatch_row_mutation(None, batch, cx);
                    },
                    cx,
                )),
        );

        let mut pills = div().flex().flex_wrap().gap(px(6.));
        for col in &props.agent_columns {
            let is_on = is_agent_enabled_on_assignment(&primary_row.assignment, &col.id);
            let col_id = col.id.clone();
            let all_cols_click = all_cols.clone();
            let rows_click = target_rows.to_vec();
            let hover_bg = state_layer_hover(p, is_on);
            pills = pills.child(
                div()
                    .id(SharedString::from(format!("insp-agent-pill-{}", col.id)))
                    .h(px(28.))
                    .px(px(11.))
                    .rounded(px(size::COMPACT_TRACK_RADIUS))
                    .cursor_pointer()
                    .bg(if is_on {
                        c(p.primary_container)
                    } else {
                        c(p.surface_container_high)
                    })
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .when(is_on, |d| {
                        d.child(
                            Icon::new(IconName::Check)
                                .size(px(11.))
                                .text_color(c(p.on_primary_container)),
                        )
                    })
                    .child(
                        text(
                            type_scale::SUB,
                            if is_on {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            },
                            friendly_tool_label(&col.id),
                        )
                        .font_weight(weight(if is_on { 600 } else { 500 })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let batch: Vec<MatrixRow> = rows_click
                            .iter()
                            .cloned()
                            .map(|mut r| {
                                r.assignment = toggle_agent_on_assignment(
                                    &r.assignment,
                                    &col_id,
                                    &all_cols_click,
                                );
                                r
                            })
                            .collect();
                        this.dispatch_row_mutation(None, batch, cx);
                    })),
            );
        }
        if !props.agent_columns.is_empty() {
            card = card.child(pills);
        }
        card
    }

    fn inspector_load_mode_card(
        &self,
        props: &WorkbenchProps,
        primary_row: &MatrixRow,
        target_rows: &[MatrixRow],
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &props.palette;
        let is_dynamic = primary_row.assignment.load_mode == LoadMode::Dynamic;
        let rows_mode = target_rows.to_vec();
        let hint = match (props.capability, is_dynamic) {
            (Capability::Skills, true) => {
                "按需加载：平时只向 AI 工具提供技能简短目录，匹配到相关任务时再自动读取完整 SKILL.md，节省上下文空间。"
            }
            (Capability::Skills, false) => {
                "常驻加载：直接写入 AI 工具的技能目录，适合每天高频使用的核心技能。"
            }
            (Capability::Mcp, true) => {
                "按需加载：平时隐藏详细参数结构，由 AI 工具在需要时自动检索并展开，显著节省上下文占用。"
            }
            (Capability::Mcp, false) => {
                "常驻加载：始终将该服务的完整工具列表直接提供给已勾选的 AI 工具。"
            }
        };

        tonal_section(p)
            .p(px(16.))
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(text(type_scale::GROUP, p.text_primary, "加载方式"))
                    .child(compact_segmented_toggle(
                        p,
                        "insp-load-mode",
                        ["常驻加载", "按需加载"],
                        usize::from(is_dynamic),
                        move |this, idx, _, cx| {
                            let mode = if idx == 1 {
                                LoadMode::Dynamic
                            } else {
                                LoadMode::Static
                            };
                            let batch: Vec<MatrixRow> = rows_mode
                                .iter()
                                .cloned()
                                .map(|mut r| {
                                    r.assignment.load_mode = mode;
                                    r
                                })
                                .collect();
                            this.dispatch_row_mutation(None, batch, cx);
                        },
                        cx,
                    )),
            )
            .child(text(type_scale::SUB, p.text_secondary, hint))
    }

    fn inspector_peer_mcp_card(
        &self,
        props: &WorkbenchProps,
        row: &MatrixRow,
        peer_id: &str,
        _cx: &mut Context<Self>,
    ) -> Div {
        let p = &props.palette;
        let peer = props.peers.iter().find(|item| item.id == peer_id);
        let desc = match peer {
            Some(info) => format!(
                "远程服务器地址：{}。启用并勾选 AI 工具后，本机工具可直接调用该远程服务器导出的 MCP 能力。",
                info.inference_url
            ),
            None => format!(
                "远程服务器「{peer_id}」已从列表移除，建议关闭上方启用开关以停止向本机 AI 工具暴露旧记录。"
            ),
        };
        let _ = row;
        tonal_section(p)
            .p(px(16.))
            .gap(px(8.))
            .child(text(
                type_scale::GROUP,
                p.text_primary,
                "远程服务器工具转发",
            ))
            .child(text(type_scale::SUB, p.text_secondary, desc))
    }

    fn inspector_skill_card(
        &self,
        props: &WorkbenchProps,
        row: &MatrixRow,
        meta: &SkillOriginMeta,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &props.palette;
        let skill_id = row.assignment.id.clone();
        let confirming = self.pending_delete_skill.as_deref() == Some(skill_id.as_str());

        let mut card = tonal_section(p).p(px(16.)).gap(px(10.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(text(
                    type_scale::GROUP,
                    p.text_primary,
                    "技能来源与锁定版本",
                ))
                .child(status_pill(
                    p,
                    if meta.is_remote() {
                        Status::Ok
                    } else {
                        Status::Idle
                    },
                    if meta.is_remote() {
                        format!("{} · 可更新", meta.source_chip_label())
                    } else {
                        "本地独有 · 受保护".to_string()
                    },
                )),
        );

        match &meta.origin {
            SkillOriginKind::Remote {
                repository,
                commit_sha,
                ..
            } => {
                if !repository.is_empty() {
                    let href = format!("https://github.com/{repository}");
                    card = card.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(text(type_scale::SUB, p.text_secondary, "开源仓库"))
                            .child(
                                Button::new("insp-skill-open-repo")
                                    .label(format!("{repository} ↗"))
                                    .ghost()
                                    .compact()
                                    .on_click(move |_, _, cx| cx.open_url(&href)),
                            ),
                    );
                }
                if !commit_sha.is_empty() {
                    let short_sha: String = commit_sha.chars().take(12).collect();
                    card = card.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(text(type_scale::SUB, p.text_secondary, "锁定提交 SHA"))
                            .child(mono_chip(p, short_sha, cx)),
                    );
                }
            }
            SkillOriginKind::Local => {
                card = card.child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "保存在本机受保护技能目录，不会被外部同步或更新覆盖。",
                ));
            }
        }

        card = card.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(text(type_scale::SUB, p.text_secondary, "相对路径"))
                .child(mono(p.text_primary, meta.display_path.clone(), cx)),
        );

        if let Some(md_body) = read_local_skill_markdown(&meta.display_path, &skill_id) {
            let start = md_body.floor_char_boundary(self.skill_md_page * SKILL_MD_PAGE_BYTES);
            let end = md_body.floor_char_boundary(
                ((self.skill_md_page + 1) * SKILL_MD_PAGE_BYTES).min(md_body.len()),
            );
            let page_slice = skills::review_text(&md_body[start..end]);

            card = card
                .child(hairline_h(p))
                .child(
                    text(type_scale::BODY, p.text_primary, "SKILL.md 内容预览")
                        .font_weight(weight(600)),
                )
                .child(
                    bounded_scroll_box("insp-skill-md-box", 240.0)
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(c(p.surface_container_low))
                        .border_1()
                        .border_color(c(p.hairline))
                        .child(mono(p.text_primary, page_slice, cx)),
                );
            if md_body.len() > SKILL_MD_PAGE_BYTES {
                let total_len = md_body.len();
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(6.))
                        .child(
                            Button::new("insp-md-prev")
                                .label("上一段")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.skill_md_page = this.skill_md_page.saturating_sub(1);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("insp-md-next")
                                .label("下一段")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if end < total_len {
                                        this.skill_md_page += 1;
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            }
        }

        if meta.is_remote() {
            let tx_plugin = props.tx.clone();
            let pid = props.plugin_id.clone();
            let sid_confirm = skill_id.clone();
            let sid_arm = skill_id;
            let del_row = if confirming {
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("insp-skill-del-cancel")
                            .label("取消")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pending_delete_skill = None;
                                cx.notify();
                            })),
                    )
                    .child({
                        let is_local_workspace = props.workspace_is_local;
                        Button::new("insp-skill-del-ok")
                            .label("确认删除此技能")
                            .danger()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if is_local_workspace {
                                    if let Err(err) =
                                        delete_remote_skill_from_disk(&pid, &sid_confirm)
                                    {
                                        this.status_hint = Some(err);
                                        cx.notify();
                                        return;
                                    }
                                    this.pending_delete_skill = None;
                                    this.inspected_entry_id = None;
                                    trigger_local_skills_refresh(
                                        tx_plugin.clone(),
                                        pid.clone(),
                                        sid_confirm.clone(),
                                        cx,
                                    );
                                } else {
                                    let _ = tx_plugin.send(Command::DeleteRemoteSkill {
                                        id: sid_confirm.clone(),
                                    });
                                    this.pending_delete_skill = None;
                                    this.inspected_entry_id = None;
                                }
                                cx.notify();
                            }))
                    })
            } else {
                div().flex().justify_end().child(
                    Button::new("insp-skill-del-btn")
                        .label("删除已导入技能")
                        .danger()
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.pending_delete_skill = Some(sid_arm.clone());
                            cx.notify();
                        })),
                )
            };
            card = card.child(hairline_h(p)).child(del_row);
        }

        card
    }
}

fn trigger_local_skills_refresh(
    tx: tokio::sync::mpsc::UnboundedSender<Command>,
    plugin_id: String,
    removed_skill_id: String,
    cx: &mut Context<MatrixWorkbenchView>,
) {
    cx.spawn(async move |_, _| {
        let (reply_tx, reply_rx) = oneshot::channel();
        if tx
            .send(Command::PluginAction {
                request: Box::new(PluginDrawerRequest::LoadDetail {
                    id: plugin_id.clone(),
                    host: PluginHost::Local,
                    module: "default".into(),
                }),
                reply: reply_tx,
            })
            .is_err()
        {
            return;
        }
        if let Ok(Ok(PluginDrawerResponse::Detail(mut detail))) = reply_rx.await {
            if let Some(arr) = detail
                .settings
                .get_mut("assignments")
                .and_then(serde_json::Value::as_array_mut)
            {
                arr.retain(|a| {
                    a.get("id").and_then(serde_json::Value::as_str) != Some(&removed_skill_id)
                });
            }
            let (save_tx, _save_rx) = oneshot::channel();
            let _ = tx.send(Command::PluginAction {
                request: Box::new(PluginDrawerRequest::SaveDetail {
                    id: plugin_id,
                    host: PluginHost::Local,
                    module: "default".into(),
                    granted_hosts: None,
                    settings: detail.settings,
                }),
                reply: save_tx,
            });
        }
    })
    .detach();
}
