//! `480px` 滑出式右侧详情抽屉主框架、分配范围、加载方式与技能审阅面板（`ui/matrix/inspector.rs`）。
//!
//! 远程 MCP 服务与动态反射 `Slot::Tools` 插件详情位于 `ui/matrix/inspector_cards.rs`。

use cpui::{Side, Ui};
use cpui_icons::IconName;
use tokio::sync::oneshot;
use zenpie_agent::skills_discovery as skills;
use zenpie_decl::{LoadMode, Targets};

use super::app_grid::tools_for_plugin;
use super::skill_meta::{
    SkillOriginKind, SkillOriginMeta, cached_skill_meta, friendly_tool_label,
    invalidate_skill_meta_cache,
};
use super::{INSPECTOR_SHEET_KEY, MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::matrix::{
    Capability, MatrixRow, PEER_PREFIX, friendly_tool_plugin_label, is_agent_enabled_on_assignment,
    merge_tool_assignments, toggle_agent_on_assignment, tool_plugin_id, unified_tool_assignment_id,
};
use crate::pages::Status;
use crate::plugins::{PluginDrawerRequest, PluginDrawerResponse, PluginHost};
use crate::session::Command;
use crate::tokens::{size, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, hairline_h, label, mono_chip, mono_text, pointer_on_hover,
    scroll_column, segmented_control, state_layer_hover, status_pill, tonal_section, weight,
};
use crate::ui::hub_drawer::open_external_url;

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

fn trigger_local_skills_refresh(
    tx: tokio::sync::mpsc::UnboundedSender<Command>,
    plugin_id: String,
    removed_skill_id: String,
) {
    std::thread::spawn(move || {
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
        if let Ok(Ok(PluginDrawerResponse::Detail(mut detail))) = reply_rx.blocking_recv() {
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
    });
}

impl MatrixWorkbenchState {
    pub(super) fn render_inspector_sheet(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        if ui.dialog_dismissed(INSPECTOR_SHEET_KEY) {
            self.inspected_entry_id = None;
            self.pending_delete_mcp = None;
            self.pending_delete_skill = None;
            return;
        }
        if self.inspected_entry_id.is_none() {
            return;
        }

        let mut close_now = false;
        ui.sheet(INSPECTOR_SHEET_KEY)
            .side(Side::Right)
            .size(480.0)
            .children(|ui| {
                close_now = self.render_inspector_contents(ui, props, effects);
            });

        if close_now {
            self.inspected_entry_id = None;
            self.pending_delete_mcp = None;
            self.pending_delete_skill = None;
            ui.close_dialog(INSPECTOR_SHEET_KEY);
        }
    }

    fn render_inspector_contents(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        effects: &mut Vec<MatrixSideEffect>,
    ) -> bool {
        let p = &props.palette;
        let target_id = self
            .inspected_entry_id
            .clone()
            .or_else(|| self.last_inspected_entry_id.clone())
            .or_else(|| props.current_entry_id.clone())
            .unwrap_or_default();

        let target_tool_pid = (props.capability == Capability::Mcp)
            .then(|| tool_plugin_id(&target_id))
            .flatten();

        let raw_target_rows: Vec<MatrixRow> = props
            .rows
            .iter()
            .filter(|r| match target_tool_pid {
                Some(t_pid) => tool_plugin_id(&r.assignment.id) == Some(t_pid),
                None => r.assignment.id == target_id,
            })
            .cloned()
            .collect();

        let Some(first_row) = raw_target_rows.first().cloned() else {
            label(ui, type_scale::SUB, p.text_secondary, "该条目已被移除。");
            return false;
        };

        let plugin_tools = target_tool_pid
            .map(|pid| tools_for_plugin(&props.reflected_tools, pid))
            .unwrap_or_default();

        let (primary_row, target_rows, title, id_chip_text) = if let Some(t_pid) = target_tool_pid {
            let plugin_name = plugin_tools
                .iter()
                .find_map(|t| (!t.plugin_name.trim().is_empty()).then_some(t.plugin_name.trim()))
                .unwrap_or("");
            let friendly = friendly_tool_plugin_label(t_pid, plugin_name, &plugin_tools);
            let canonical_id = if plugin_tools.is_empty() && raw_target_rows.len() == 1 {
                first_row.assignment.id.clone()
            } else {
                unified_tool_assignment_id(t_pid)
            };
            let candidates: Vec<_> = raw_target_rows.iter().map(|r| &r.assignment).collect();
            let merged = merge_tool_assignments(
                &canonical_id,
                &friendly,
                &candidates,
                plugin_tools.len() > 1
                    || raw_target_rows.len() > 1
                    || t_pid == "tools-web-search"
                    || t_pid == "tools-media-gen"
                    || t_pid == "tools-media",
            );
            let mut primary = first_row;
            primary.assignment = merged.clone();
            let normalized = vec![primary.clone()];
            let has_search = plugin_tools.iter().any(|t| t.name == "web_search");
            let has_fetch = plugin_tools.iter().any(|t| t.name == "fetch");
            let has_image = plugin_tools.iter().any(|t| t.name == "generate_image");
            let has_video = plugin_tools.iter().any(|t| t.name == "generate_video");
            let sub_label = if plugin_tools.is_empty() {
                format!("扩展工具插件未启用 · {t_pid}")
            } else if t_pid == "tools-web-search" || (has_search && has_fetch) {
                "包含网页搜索与网页正文抓取".to_string()
            } else if has_image && has_video {
                "包含 AI 图像生成、AI 视频生成与结果查询".to_string()
            } else if !plugin_name.is_empty() {
                format!("扩展工具 · {plugin_name}")
            } else {
                "扩展工具能力".to_string()
            };
            (primary, normalized, merged.label, sub_label)
        } else {
            let row_title = if first_row.assignment.label.trim().is_empty() {
                first_row.assignment.id.clone()
            } else {
                first_row.assignment.label.clone()
            };
            let chip = first_row.assignment.id.clone();
            (first_row, raw_target_rows, row_title, chip)
        };
        let mut group_enabled = target_rows.iter().any(|r| r.assignment.enabled);
        let detached_tool_plugin = target_tool_pid.is_some() && plugin_tools.is_empty();
        let detached_peer = primary_row
            .assignment
            .id
            .strip_prefix(PEER_PREFIX)
            .is_some_and(|peer_id| !props.peers.iter().any(|peer| peer.id == peer_id));
        let (header_status, header_status_label) = if detached_tool_plugin {
            (Status::Warn, "插件未启用")
        } else if detached_peer {
            (Status::Error, "已移除")
        } else if group_enabled {
            (Status::Ok, "已启用")
        } else {
            (Status::Idle, "已停用")
        };
        let mut close_requested = false;

        ui.column().fill().children(|ui| {
            // Inspector header
            ui.row()
                .w_fill()
                .pb(12.0)
                .items_start()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().gap(5.0).children(|ui| {
                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                            label(ui, type_scale::GROUP, p.text_primary, &title).truncate();
                            status_pill(ui, p, header_status, header_status_label);
                        });
                        if target_tool_pid.is_some() {
                            label(ui, type_scale::SUB, p.text_secondary, &id_chip_text);
                        } else {
                            ui.row().children(|ui| {
                                mono_chip(ui, p, &id_chip_text);
                            });
                        }
                    });

                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui.switch(&mut group_enabled, "").changed() {
                            let batch: Vec<MatrixRow> = target_rows
                                .iter()
                                .cloned()
                                .map(|mut r| {
                                    r.assignment.enabled = group_enabled;
                                    r
                                })
                                .collect();
                            effects.push(MatrixSideEffect::MutateRows {
                                cell_key: None,
                                batch,
                            });
                        }
                        if ui
                            .button("关闭")
                            .icon(IconName::Close)
                            .icon_only()
                            .tooltip("关闭详情")
                            .ghost()
                            .small()
                            .clicked()
                        {
                            close_requested = true;
                        }
                    });
                });
            hairline_h(ui, p);

            // Scrollable body
            scroll_column(ui).pt(14.0).gap(14.0).children(|ui| {
                if props.capability == Capability::Mcp {
                    if target_tool_pid.is_some() {
                        if self.render_inspector_reflected_tool_card(
                            ui,
                            props,
                            &primary_row,
                            &plugin_tools,
                            effects,
                        ) {
                            close_requested = true;
                        }
                    } else if let Some(peer_id) =
                        primary_row.assignment.id.strip_prefix(PEER_PREFIX)
                    {
                        if render_inspector_peer_mcp_card(ui, props, &primary_row, peer_id) {
                            close_requested = true;
                        }
                    } else if let Some(srv) = props
                        .mcp_servers
                        .iter()
                        .find(|s| s.id == primary_row.assignment.id)
                        && self.render_inspector_mcp_server_card(ui, props, srv, effects)
                    {
                        close_requested = true;
                    }
                } else {
                    let meta = cached_skill_meta(&props.plugin_id, &primary_row.assignment.id);
                    if self.render_inspector_skill_card(ui, props, &primary_row, &meta) {
                        close_requested = true;
                    }
                }

                render_inspector_targets_card(ui, props, &primary_row, &target_rows, effects);
                render_inspector_load_mode_card(ui, props, &primary_row, &target_rows, effects);
            });
        });

        close_requested
    }

    fn render_inspector_skill_card(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        row: &MatrixRow,
        meta: &SkillOriginMeta,
    ) -> bool {
        let p = &props.palette;
        let skill_id = row.assignment.id.clone();
        let confirming = self.pending_delete_skill.as_deref() == Some(skill_id.as_str());
        let mut deleted_and_close = false;

        tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "技能来源与锁定版本");
                    status_pill(
                        ui,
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
                    );
                });

            match &meta.origin {
                SkillOriginKind::Remote {
                    repository,
                    commit_sha,
                    ..
                } => {
                    if !repository.is_empty() {
                        let href = format!("https://github.com/{repository}");
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.text_secondary, "开源仓库");
                                if ui
                                    .button(format!("{repository} ↗"))
                                    .ghost()
                                    .small()
                                    .clicked()
                                {
                                    open_external_url(&href);
                                }
                            });
                    }
                    if !commit_sha.is_empty() {
                        let short_sha: String = commit_sha.chars().take(12).collect();
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.text_secondary, "锁定提交 SHA");
                                mono_chip(ui, p, &short_sha);
                            });
                    }
                }
                SkillOriginKind::Local => {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "保存在本机受保护技能目录，不会被外部同步或更新覆盖。",
                    );
                }
            }

            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "相对路径");
                    mono_text(ui, p.text_primary, &meta.display_path).truncate();
                });

            if let Some(md_body) = read_local_skill_markdown(&meta.display_path, &skill_id) {
                let start = md_body.floor_char_boundary(self.skill_md_page * SKILL_MD_PAGE_BYTES);
                let end = md_body.floor_char_boundary(
                    ((self.skill_md_page + 1) * SKILL_MD_PAGE_BYTES).min(md_body.len()),
                );
                let page_slice = skills::review_text(&md_body[start..end]);

                hairline_h(ui, p);
                label(ui, type_scale::BODY, p.text_primary, "SKILL.md 内容预览")
                    .font_weight(weight(600));
                bounded_scroll_box(ui, 240.0)
                    .p(10.0)
                    .rounded(8.0)
                    .bg(c(p.surface_container_low))
                    .border(1.0, c(p.hairline))
                    .children(|ui| {
                        mono_text(ui, p.text_primary, &page_slice);
                    });

                if md_body.len() > SKILL_MD_PAGE_BYTES {
                    let total_len = md_body.len();
                    ui.row().w_fill().justify_end().gap(6.0).children(|ui| {
                        if ui
                            .button("上一段")
                            .outline()
                            .small()
                            .disabled(self.skill_md_page == 0)
                            .clicked()
                        {
                            self.skill_md_page = self.skill_md_page.saturating_sub(1);
                        }
                        if ui
                            .button("下一段")
                            .outline()
                            .small()
                            .disabled(end >= total_len)
                            .clicked()
                        {
                            self.skill_md_page += 1;
                        }
                    });
                }
            }

            if meta.is_remote() {
                hairline_h(ui, p);
                if confirming {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_end()
                        .gap(8.0)
                        .children(|ui| {
                            if ui.button("取消").ghost().small().clicked() {
                                self.pending_delete_skill = None;
                            }
                            if ui.button("确认删除此技能").danger().small().clicked() {
                                if props.workspace_is_local {
                                    if let Err(err) =
                                        delete_remote_skill_from_disk(&props.plugin_id, &skill_id)
                                    {
                                        self.status_hint = Some(err);
                                    } else {
                                        self.pending_delete_skill = None;
                                        deleted_and_close = true;
                                        trigger_local_skills_refresh(
                                            props.tx.clone(),
                                            props.plugin_id.clone(),
                                            skill_id.clone(),
                                        );
                                    }
                                } else {
                                    let _ = props.tx.send(Command::DeleteRemoteSkill {
                                        id: skill_id.clone(),
                                    });
                                    self.pending_delete_skill = None;
                                    deleted_and_close = true;
                                }
                            }
                        });
                } else {
                    ui.row().w_fill().justify_end().children(|ui| {
                        if ui.button("删除已导入技能").danger().small().clicked() {
                            self.pending_delete_skill = Some(skill_id.clone());
                        }
                    });
                }
            }
        });

        deleted_and_close
    }
}

fn render_inspector_targets_card(
    ui: &mut Ui<'_>,
    props: &WorkbenchProps,
    primary_row: &MatrixRow,
    target_rows: &[MatrixRow],
    effects: &mut Vec<MatrixSideEffect>,
) {
    let p = &props.palette;
    let is_specific = matches!(primary_row.assignment.targets, Targets::Specific { .. });
    let all_cols: Vec<String> = props.agent_columns.iter().map(|c| c.id.clone()).collect();

    tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(10.0)
            .children(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "分配给哪些 AI 工具");
                if let Some(idx) =
                    segmented_control(ui, p, &["全部工具", "指定工具"], usize::from(is_specific))
                {
                    let batch: Vec<MatrixRow> = target_rows
                        .iter()
                        .cloned()
                        .map(|mut r| {
                            r.assignment.targets = if idx == 0 {
                                Targets::Global
                            } else {
                                Targets::Specific {
                                    agents: all_cols.clone(),
                                }
                            };
                            r
                        })
                        .collect();
                    effects.push(MatrixSideEffect::MutateRows {
                        cell_key: None,
                        batch,
                    });
                }
            });

        if !props.agent_columns.is_empty() {
            ui.row().w_fill().flex_wrap().gap(6.0).children(|ui| {
                for col in &props.agent_columns {
                    let is_on = is_agent_enabled_on_assignment(&primary_row.assignment, &col.id);
                    if render_agent_toggle_chip(ui, p, &col.id, is_on) {
                        let batch: Vec<MatrixRow> = target_rows
                            .iter()
                            .cloned()
                            .map(|mut r| {
                                r.assignment =
                                    toggle_agent_on_assignment(&r.assignment, &col.id, &all_cols);
                                r
                            })
                            .collect();
                        effects.push(MatrixSideEffect::MutateRows {
                            cell_key: None,
                            batch,
                        });
                    }
                }
            });
        }
    });
}

/// Shared checkable AI tool chip pill reused by Matrix inspector, guided MCP setup,
/// paste import, and skills repository review sheets.
pub(super) fn render_agent_toggle_chip(
    ui: &mut Ui<'_>,
    p: &crate::tokens::Palette,
    agent_id: &str,
    active: bool,
) -> bool {
    let hover_bg = state_layer_hover(p, active);
    let (_, resp) = ui
        .row()
        .h(28.0)
        .px(11.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(if active {
            p.primary_container
        } else {
            p.surface_container_high
        }))
        .hover(|s| s.bg(hover_bg))
        .items_center()
        .gap(5.0)
        .children_with_response(|ui| {
            if active {
                ui.icon(IconName::Check)
                    .size(11.0)
                    .text_color(c(p.on_primary_container));
            }
            label(
                ui,
                type_scale::SUB,
                if active {
                    p.on_primary_container
                } else {
                    p.text_primary
                },
                friendly_tool_label(agent_id),
            )
            .font_weight(weight(if active { 600 } else { 500 }));
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

fn render_inspector_load_mode_card(
    ui: &mut Ui<'_>,
    props: &WorkbenchProps,
    primary_row: &MatrixRow,
    target_rows: &[MatrixRow],
    effects: &mut Vec<MatrixSideEffect>,
) {
    let p = &props.palette;
    let is_dynamic = primary_row.assignment.load_mode == LoadMode::Dynamic;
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

    tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(10.0)
            .children(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "加载方式");
                if let Some(idx) =
                    segmented_control(ui, p, &["常驻加载", "按需加载"], usize::from(is_dynamic))
                {
                    let mode = if idx == 1 {
                        LoadMode::Dynamic
                    } else {
                        LoadMode::Static
                    };
                    let batch: Vec<MatrixRow> = target_rows
                        .iter()
                        .cloned()
                        .map(|mut r| {
                            r.assignment.load_mode = mode;
                            r
                        })
                        .collect();
                    effects.push(MatrixSideEffect::MutateRows {
                        cell_key: None,
                        batch,
                    });
                }
            });
        label(ui, type_scale::SUB, p.text_secondary, hint);
    });
}

fn render_inspector_peer_mcp_card(
    ui: &mut Ui<'_>,
    props: &WorkbenchProps,
    row: &MatrixRow,
    peer_id: &str,
) -> bool {
    let p = &props.palette;
    let peer = props.peers.iter().find(|item| item.id == peer_id);
    let mut removed_close = false;
    let desc = match peer {
        Some(info) => format!(
            "远程服务器地址：{}。启用并勾选 AI 工具后，本机工具可直接调用该远程服务器导出的 MCP 能力。",
            info.inference_url
        ),
        None => format!("远程服务器「{peer_id}」已从列表移除，可点击下方按钮移除此失效条目。"),
    };
    tonal_section(ui, p).p(16.0).gap(8.0).children(|ui| {
        label(ui, type_scale::GROUP, p.text_primary, "远程服务器工具转发");
        label(ui, type_scale::SUB, p.text_secondary, desc).w_fill();
        if peer.is_none() {
            ui.row().w_fill().justify_end().children(|ui| {
                if ui.button("移除旧条目").danger().small().clicked() {
                    let _ = props.tx.send(Command::RemoveMatrixEntry {
                        capability: row.capability,
                        entry_id: row.assignment.id.clone(),
                    });
                    removed_close = true;
                }
            });
        }
    });
    removed_close
}
