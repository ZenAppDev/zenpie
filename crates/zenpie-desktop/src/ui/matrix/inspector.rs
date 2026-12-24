use super::app_grid::tools_for_plugin;
use super::skill_meta::{SkillOriginKind, SkillOriginMeta, cached_skill_meta, friendly_tool_label};
use super::{MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::matrix::{
    Capability, MatrixRow, PEER_PREFIX, find_peer_service, friendly_tool_plugin_label,
    is_agent_enabled_on_assignment, merge_tool_assignments, parse_peer_service_assignment_id,
    peer_display_name, strip_removed_peer_suffix, toggle_agent_on_assignment, tool_plugin_id,
    unified_tool_assignment_id,
};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{size, type_scale};
use crate::ui::components::{
    ContainerDynExt, bounded_scroll_box, c, hairline_h, info_pill, label, modal_window_sized,
    mono_chip, mono_text, pointer_on_hover, scroll_column, segmented_control, state_layer_hover,
    status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::hub_drawer::open_external_url;
use crate::ui::motion::modal_progress;
use cpui::Ui;
use cpui_icons::IconName;
use std::borrow::Cow;
use tokio::sync::oneshot;
use zenpie_agent::skills_discovery as skills;
use zenpie_api::PeerHealth;
use zenpie_decl::{LoadMode, Targets};

pub const SKILL_MD_PAGE_BYTES: usize = 8_000;

fn push_mutated_batch(
    target_rows: &[Cow<'_, MatrixRow>],
    effects: &mut Vec<MatrixSideEffect>,
    mut f: impl FnMut(&mut MatrixRow),
) {
    let batch = target_rows
        .iter()
        .map(|r| {
            let mut owned = r.as_ref().clone();
            f(&mut owned);
            owned
        })
        .collect();
    effects.push(MatrixSideEffect::MutateRows {
        cell_key: None,
        batch,
    });
}

impl MatrixWorkbenchState {
    fn render_remove_stale_btn(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        row: &MatrixRow,
        clear_expanded: bool,
    ) -> bool {
        let mut removed = false;
        ui.row().w_fill().justify_end().show(|ui| {
            if ui.button("移除旧条目").danger().clicked() {
                if clear_expanded {
                    self.expanded_mcp_tools.remove(row.assignment.id.as_str());
                }
                let _ = props.tx.send(Command::RemoveMatrixEntry {
                    capability: row.capability,
                    entry_id: row.assignment.id.clone(),
                });
                removed = true;
            }
        });
        removed
    }

    pub fn render_inspector_sheet(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        let is_open = self.inspected_entry_id.is_some();
        let progress = modal_progress(ui, "matrix-inspector-drawer", is_open, props.reduce_motion);
        if !is_open || progress <= 0.0 {
            return;
        }
        let allow_escape = !props.key_sheet_open
            && self.paste_sheet.is_none()
            && !self.mcp_sources_open
            && !self.external_skills_drawer_open
            && self.mcp_directory.guided.is_none()
            && self.skills_directory.modal.is_none();
        let mut close_now = false;
        let modal = modal_window_sized(
            ui,
            &props.palette,
            580.0,
            660.0,
            progress,
            allow_escape,
            |ui| {
                close_now = self.render_inspector_contents(ui, props, effects);
            },
        );
        if close_now || modal.should_close() {
            self.close_inspector();
        }
    }

    pub fn render_inspector_contents(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        effects: &mut Vec<MatrixSideEffect>,
    ) -> bool {
        let p = &props.palette;
        let target_id = self
            .inspected_entry_id
            .as_deref()
            .or(self.last_inspected_entry_id.as_deref())
            .or(props.current_entry_id.as_deref())
            .unwrap_or("");
        let target_tool_pid = (props.capability == Capability::Mcp)
            .then(|| tool_plugin_id(target_id))
            .flatten();
        let raw_target_rows: Vec<&MatrixRow> = props
            .rows
            .iter()
            .filter(|r| match target_tool_pid {
                Some(pid) => tool_plugin_id(&r.assignment.id) == Some(pid),
                None => r.assignment.id == target_id,
            })
            .collect();
        let Some(&first_row) = raw_target_rows.first() else {
            label(ui, type_scale::SUB, p.text_secondary, "该条目已被移除。");
            return false;
        };

        let plugin_tools = target_tool_pid
            .map(|pid| tools_for_plugin(&props.reflected_tools, pid))
            .unwrap_or_default();
        let (primary_row, target_rows, title, id_chip_text): (
            Cow<'_, MatrixRow>,
            Vec<Cow<'_, MatrixRow>>,
            Cow<'_, str>,
            Cow<'_, str>,
        ) = if let Some(t_pid) = target_tool_pid {
            let plugin_name = plugin_tools
                .iter()
                .find_map(|t| (!t.plugin_name.trim().is_empty()).then_some(t.plugin_name.trim()))
                .unwrap_or("");
            let friendly = friendly_tool_plugin_label(t_pid, plugin_name, &plugin_tools);
            let canonical_id: Cow<'_, str> =
                if plugin_tools.is_empty() && raw_target_rows.len() == 1 {
                    Cow::Borrowed(first_row.assignment.id.as_str())
                } else {
                    Cow::Owned(unified_tool_assignment_id(t_pid))
                };
            let candidates: Vec<_> = raw_target_rows.iter().map(|r| &r.assignment).collect();
            let merged = merge_tool_assignments(
                canonical_id.as_ref(),
                &friendly,
                &candidates,
                plugin_tools.len() > 1 || raw_target_rows.len() > 1 || plugin_tools.is_empty(),
            );
            let merged_title = merged.label.clone();
            let mut primary = first_row.clone();
            primary.assignment = merged;
            let has = |n: &str| plugin_tools.iter().any(|t| t.name == n);
            let sub_label: Cow<'_, str> = if plugin_tools.is_empty() {
                Cow::Owned(format!("扩展工具插件未启用 · {t_pid}"))
            } else if has("web_search") && has("fetch") {
                Cow::Borrowed("包含网页搜索与网页正文抓取")
            } else if has("generate_image") && has("generate_video") {
                Cow::Borrowed("包含 AI 图像生成、AI 视频生成与结果查询")
            } else if !plugin_name.is_empty() {
                Cow::Owned(format!("扩展工具 · {plugin_name}"))
            } else {
                Cow::Borrowed("扩展工具能力")
            };
            (
                Cow::Owned(primary.clone()),
                vec![Cow::Owned(primary)],
                Cow::Owned(merged_title),
                sub_label,
            )
        } else {
            let row_title = if first_row.assignment.label.trim().is_empty() {
                first_row.assignment.id.as_str()
            } else {
                first_row.assignment.label.as_str()
            };
            (
                Cow::Borrowed(first_row),
                raw_target_rows.into_iter().map(Cow::Borrowed).collect(),
                Cow::Borrowed(row_title),
                Cow::Borrowed(first_row.assignment.id.as_str()),
            )
        };

        let mut group_enabled = target_rows.iter().any(|r| r.assignment.enabled);
        let is_tool_plugin = target_tool_pid.is_some();
        let peer_service_pair = parse_peer_service_assignment_id(&primary_row.assignment.id);
        let peer_ref =
            peer_service_pair.and_then(|(pid, _)| props.peers.iter().find(|peer| peer.id == pid));
        let peer_probing =
            peer_ref.is_some_and(|peer| peer.enabled && peer.health == PeerHealth::Probing);
        let peer_offline =
            peer_ref.is_some_and(|peer| peer.enabled && peer.health == PeerHealth::Unreachable);
        let detached_peer = if let Some((pid, sid)) = peer_service_pair {
            find_peer_service(&props.peers, pid, sid).is_none() && !peer_probing && !peer_offline
        } else {
            primary_row
                .assignment
                .id
                .strip_prefix(PEER_PREFIX)
                .is_some_and(|pid| !props.peers.iter().any(|peer| peer.id == pid))
        };
        let remote_mcp = props.capability == Capability::Mcp && !props.workspace_is_local;
        let display_title: Cow<'_, str> = if peer_service_pair.is_some() {
            Cow::Borrowed(strip_removed_peer_suffix(title.as_ref()))
        } else {
            title
        };
        let (header_st, header_lbl) = if is_tool_plugin && plugin_tools.is_empty() {
            (Status::Warn, "插件未启用")
        } else if detached_peer {
            (Status::Error, "已移除")
        } else if peer_probing {
            (Status::Idle, "探测中…")
        } else if peer_offline {
            (Status::Error, "服务器离线")
        } else if group_enabled {
            (Status::Ok, "已启用")
        } else {
            (Status::Idle, "已停用")
        };
        let mut close_requested = false;

        ui.column().fill().show(|ui| {
            let show_chip = !is_tool_plugin
                && props.capability != Capability::Skills
                && !id_chip_text.trim().is_empty()
                && id_chip_text.as_ref() != display_title.as_ref();
            let has_sub = is_tool_plugin || show_chip;
            ui.row()
                .w_fill()
                .px(20.0)
                .pt(18.0)
                .pb(12.0)
                .when(has_sub, |r| r.items_start())
                .when(!has_sub, |r| r.items_center())
                .justify_between()
                .gap(12.0)
                .show(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(5.0).show(|ui| {
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .gap(8.0)
                            .show(|ui| {
                                label(ui, type_scale::GROUP, p.text_primary, &display_title);
                                status_pill(ui, p, header_st, header_lbl);
                            });
                        if is_tool_plugin {
                            label(ui, type_scale::SUB, p.text_secondary, &id_chip_text);
                        } else if show_chip {
                            ui.row().show(|ui| mono_chip(ui, p, &id_chip_text));
                        }
                    });
                    ui.row().items_center().gap(8.0).show(|ui| {
                        if ui.switch(&mut group_enabled, "").changed() {
                            push_mutated_batch(&target_rows, effects, |owned| {
                                owned.assignment.enabled = group_enabled;
                                if remote_mcp && group_enabled {
                                    owned.assignment.targets = Targets::Global;
                                }
                            });
                        }
                        close_requested |= ui
                            .button("关闭")
                            .icon(IconName::Close)
                            .icon_only()
                            .tooltip("关闭详情")
                            .ghost()
                            .clicked();
                    });
                });
            hairline_h(ui, p);

            scroll_column(ui)
                .px(20.0)
                .pt(14.0)
                .pb(20.0)
                .gap(14.0)
                .show(|ui| {
                    if props.capability == Capability::Mcp {
                        if is_tool_plugin {
                            close_requested |= self.render_inspector_reflected_tool_card(
                                ui,
                                props,
                                &primary_row,
                                &plugin_tools,
                                effects,
                            );
                        } else if let Some((pid, sid)) = peer_service_pair {
                            close_requested |= self.render_inspector_peer_service_card(
                                ui,
                                props,
                                &primary_row,
                                pid,
                                sid,
                            );
                        } else if let Some(pid) =
                            primary_row.assignment.id.strip_prefix(PEER_PREFIX)
                        {
                            close_requested |= self.render_inspector_legacy_peer_card(
                                ui,
                                props,
                                &primary_row,
                                pid,
                            );
                        } else if let Some(srv) = props
                            .mcp_servers
                            .iter()
                            .find(|s| s.id == primary_row.assignment.id)
                        {
                            close_requested |= self.render_inspector_mcp_server_card(
                                ui,
                                props,
                                &primary_row,
                                srv,
                                effects,
                            );
                        }
                    } else {
                        let meta = cached_skill_meta(&props.plugin_id, &primary_row.assignment.id);
                        close_requested |=
                            self.render_inspector_skill_card(ui, props, &primary_row, &meta);
                    }
                    if !remote_mcp {
                        render_inspector_targets_card(
                            ui,
                            props,
                            &primary_row,
                            &target_rows,
                            effects,
                        );
                        render_inspector_load_mode_card(
                            ui,
                            props,
                            &primary_row,
                            &target_rows,
                            effects,
                        );
                    }
                });
        });
        close_requested
    }

    pub fn render_inspector_skill_card(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        row: &MatrixRow,
        meta: &SkillOriginMeta,
    ) -> bool {
        let p = &props.palette;
        let skill_id = row.assignment.id.as_str();
        let confirming = self.pending_delete_skill.as_deref() == Some(skill_id);
        let mut deleted_and_close = false;

        tonal_section(ui, p).p(16.0).gap(10.0).show(|ui| {
            ui.row().w_fill().flex_wrap().items_center().justify_between().gap(8.0).show(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "技能来源与版本");
                let (st, txt) = if !props.workspace_is_local {
                    (Status::Ok, "远程服务器 · 已安装".into())
                } else if meta.is_remote() {
                    (Status::Ok, format!("{} · 可更新", meta.source_chip_label()))
                } else {
                    (Status::Idle, "本机技能".into())
                };
                status_pill(ui, p, st, txt);
            });
            match &meta.origin {
                SkillOriginKind::Remote { repository, commit_sha, .. } => {
                    if !repository.is_empty() {
                        let href = format!("https://github.com/{repository}");
                        ui.row().w_fill().flex_wrap().items_center().justify_between().gap(8.0).show(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, "开源仓库");
                            if ui.button(format!("{repository} ↗")).ghost().clicked() { open_external_url(&href); }
                        });
                    }
                    if !commit_sha.is_empty() {
                        let short: String = commit_sha.chars().take(12).collect();
                        ui.row().w_fill().items_center().justify_between().show(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, "锁定提交 SHA");
                            mono_chip(ui, p, &short);
                        });
                    }
                }
                SkillOriginKind::Local => {
                    label(ui, type_scale::SUB, p.text_secondary, if props.workspace_is_local {
                        "保存在本机受管技能目录，不会被外部同步覆盖；删除仅移除 ZenPie 托管副本，不影响外部目录里用户自建的技能。"
                    } else {
                        "保存在当前远程服务器的技能目录，可直接调整 AI 工具分配或从远程服务器删除。"
                    }).w_fill();
                }
            }
            ui.row().w_fill().flex_wrap().items_center().justify_between().gap(8.0).show(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "相对路径");
                mono_text(ui, p.text_primary, &meta.display_path).selectable();
            });

            if !self.skill_md_loaded_key.as_ref().is_some_and(|(id, path)| id == skill_id && path == &meta.display_path) {
                self.skill_md_loaded_key = Some((skill_id.to_string(), meta.display_path.clone()));
                self.skill_md_content = None;
                self.skill_md_review_key = None;
                self.skill_md_review_cached.clear();
                let (reply_tx, reply_rx) = oneshot::channel();
                if props.tx.send(Command::ReadSkillMarkdown { skill_id: skill_id.to_string(), rel_path_hint: Some(meta.display_path.clone()), reply: reply_tx }).is_ok() {
                    self.skill_md_pending = Some(reply_rx);
                }
            }
            if let Some(rx) = self.skill_md_pending.as_mut() {
                match rx.try_recv() {
                    Ok(content) => {
                        self.skill_md_pending = None;
                        self.skill_md_content = content;
                        self.skill_md_review_key = None;
                    }
                    Err(oneshot::error::TryRecvError::Closed) => self.skill_md_pending = None,
                    Err(oneshot::error::TryRecvError::Empty) => {}
                }
            }
            if let Some(md) = self.skill_md_content.as_deref() {
                let start = md.floor_char_boundary(self.skill_md_page * SKILL_MD_PAGE_BYTES);
                let end = md.floor_char_boundary(((self.skill_md_page + 1) * SKILL_MD_PAGE_BYTES).min(md.len()));
                if !self.skill_md_review_key.as_ref().is_some_and(|(id, pg)| id == skill_id && *pg == self.skill_md_page) {
                    self.skill_md_review_cached = skills::review_text(&md[start..end]);
                    self.skill_md_review_key = Some((skill_id.to_string(), self.skill_md_page));
                }
                hairline_h(ui, p);
                label(ui, type_scale::BODY, p.text_primary, "SKILL.md 内容预览").font_weight(weight(600));
                bounded_scroll_box(ui, 240.0).p(10.0).rounded(8.0).bg(c(p.surface_container_low)).border(1.0, c(p.hairline)).show(|ui| {
                    mono_text(ui, p.text_primary, &self.skill_md_review_cached).w_fill().selectable();
                });
                if md.len() > SKILL_MD_PAGE_BYTES {
                    ui.row().w_fill().justify_end().gap(6.0).show(|ui| {
                        if ui.button("上一段").outline().disabled(self.skill_md_page == 0).clicked() {
                            self.skill_md_page = self.skill_md_page.saturating_sub(1);
                        }
                        if ui.button("下一段").outline().disabled(end >= md.len()).clicked() {
                            self.skill_md_page += 1;
                        }
                    });
                }
            } else if !props.workspace_is_local && self.skill_md_pending.is_none() {
                label(ui, type_scale::CAPTION, p.text_secondary, "暂未获取到远程 SKILL.md 正文（若远程服务器版本较旧，升级后即可在线预览）。").w_fill();
            }

            hairline_h(ui, p);
            ui.row().w_fill().items_center().justify_end().gap(8.0).show(|ui| {
                if confirming {
                    if ui.button("取消").ghost().clicked() { self.pending_delete_skill = None; }
                    if ui.button(if props.workspace_is_local { "确认删除此技能" } else { "确认删除远程技能" }).danger().clicked() {
                        let _ = props.tx.send(Command::DeleteRemoteSkill { id: skill_id.to_string() });
                        self.pending_delete_skill = None;
                        deleted_and_close = true;
                    }
                } else {
                    let lbl = if !props.workspace_is_local { "删除远程技能" } else if meta.is_remote() { "删除已导入技能" } else { "删除技能" };
                    if ui.button(lbl).danger().clicked() { self.pending_delete_skill = Some(skill_id.to_string()); }
                }
            });
        });
        deleted_and_close
    }

    pub fn render_inspector_peer_service_card(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        row: &MatrixRow,
        peer_id: &str,
        service_id: &str,
    ) -> bool {
        let p = &props.palette;
        let active_match = find_peer_service(&props.peers, peer_id, service_id);
        let peer_ref = props.peers.iter().find(|item| item.id == peer_id);
        let mut removed_close = false;

        tonal_section(ui, p).p(16.0).gap(10.0).show(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "远程服务器 MCP 服务");
            if let Some((peer, svc)) = active_match {
                let peer_name = peer_display_name(peer);
                let tool_cnt = svc.tool_count.max(svc.tools.len());
                let (st, lbl) = match peer.health {
                    PeerHealth::Online => (Status::Ok, "服务器在线"),
                    PeerHealth::Degraded => (Status::Warn, "连接降级"),
                    PeerHealth::Unreachable => (Status::Error, "服务器离线"),
                    _ => (Status::Idle, "探测中…"),
                };
                ui.row().w_fill().flex_wrap().items_center().gap(6.0).show(|ui| {
                    info_pill(ui, p, format!("远程 · {peer_name}"));
                    status_pill(ui, p, st, lbl);
                    if tool_cnt > 0 { subtle_pill(ui, p, format!("{tool_cnt} 个工具")); }
                });
                if let Some(ep) = svc.endpoint.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    mono_text(ui, p.text_primary, ep).w_fill().selectable();
                }
                label(ui, type_scale::SUB, p.text_secondary, format!("由远程服务器「{peer_name}」（{}）提供。启用并勾选 AI 工具后，本机 AI 工具将经单跳转发调用该服务。", peer.inference_url)).w_fill();
                if !svc.tools.is_empty() {
                    self.render_mcp_tools_list(ui, p, &row.assignment.id, &svc.tools, props.reduce_motion);
                }
            } else if let Some(peer) = peer_ref && peer.enabled && matches!(peer.health, PeerHealth::Probing | PeerHealth::Unreachable) {
                let peer_name = peer_display_name(peer);
                let offline = peer.health == PeerHealth::Unreachable;
                ui.row().w_fill().flex_wrap().items_center().gap(6.0).show(|ui| {
                    info_pill(ui, p, format!("远程 · {peer_name}"));
                    status_pill(ui, p, if offline { Status::Error } else { Status::Idle }, if offline { "服务器离线" } else { "探测中…" });
                });
                let desc = if offline {
                    format!("远程服务器「{peer_name}」（{}）当前离线，恢复连接后将自动同步此 MCP 服务目录；若不再使用也可移除该条目。", peer.inference_url)
                } else {
                    format!("正在连接远程服务器「{peer_name}」（{}）并获取 MCP 服务目录，请稍候…", peer.inference_url)
                };
                label(ui, type_scale::SUB, p.text_secondary, desc).w_fill();
                if offline { removed_close = self.render_remove_stale_btn(ui, props, row, true); }
            } else {
                let desc = match peer_ref {
                    Some(info) => format!("远程服务器「{}」当前未提供服务 `{service_id}`（可能已在远端停用或删除），可点击下方按钮移除此失效条目。", peer_display_name(info)),
                    None => format!("远程服务器「{peer_id}」已从列表移除，可点击下方按钮移除此失效条目。"),
                };
                label(ui, type_scale::SUB, p.text_secondary, desc).w_fill();
                removed_close = self.render_remove_stale_btn(ui, props, row, true);
            }
        });
        removed_close
    }

    pub fn render_inspector_legacy_peer_card(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        row: &MatrixRow,
        peer_id: &str,
    ) -> bool {
        let p = &props.palette;
        let mut removed = false;
        tonal_section(ui, p).p(16.0).gap(8.0).show(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "远程服务器工具转发");
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                format!("旧版整服务器分配条目（{peer_id}），可点击下方按钮移除。"),
            )
            .w_fill();
            removed = self.render_remove_stale_btn(ui, props, row, false);
        });
        removed
    }
}

pub fn render_inspector_targets_card(
    ui: &mut Ui<'_>,
    props: &WorkbenchProps,
    primary_row: &MatrixRow,
    target_rows: &[Cow<'_, MatrixRow>],
    effects: &mut Vec<MatrixSideEffect>,
) {
    let p = &props.palette;
    let is_specific = matches!(primary_row.assignment.targets, Targets::Specific { .. });
    tonal_section(ui, p).p(16.0).gap(10.0).show(|ui| {
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(10.0)
            .show(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "分配给哪些 AI 工具");
                if let Some(idx) = segmented_control(
                    ui,
                    p,
                    &["全部 AI 工具", "指定 AI 工具"],
                    usize::from(is_specific),
                ) {
                    let all_cols: Vec<String> = if idx == 0 {
                        Vec::new()
                    } else {
                        props.agent_columns.iter().map(|c| c.id.clone()).collect()
                    };
                    push_mutated_batch(target_rows, effects, |owned| {
                        owned.assignment.targets = if idx == 0 {
                            Targets::Global
                        } else {
                            Targets::Specific {
                                agents: all_cols.clone(),
                            }
                        };
                    });
                }
            });
        if !props.agent_columns.is_empty() {
            ui.row().w_fill().flex_wrap().gap(6.0).show(|ui| {
                for col in &props.agent_columns {
                    let is_on = is_agent_enabled_on_assignment(&primary_row.assignment, &col.id);
                    if render_agent_toggle_chip(ui, p, &col.id, is_on) {
                        let all_cols: Vec<String> =
                            props.agent_columns.iter().map(|c| c.id.clone()).collect();
                        push_mutated_batch(target_rows, effects, |owned| {
                            owned.assignment =
                                toggle_agent_on_assignment(&owned.assignment, &col.id, &all_cols);
                        });
                    }
                }
            });
        }
    });
}

pub fn render_agent_toggle_chip(
    ui: &mut Ui<'_>,
    p: &crate::tokens::Palette,
    agent_id: &str,
    active: bool,
) -> bool {
    let hover = state_layer_hover(p, active);
    let fg = if active {
        p.on_primary_container
    } else {
        p.text_primary
    };
    let (_, resp) = ui
        .row()
        .min_h(32.0)
        .px(12.0)
        .py(4.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(if active {
            p.primary_container
        } else {
            p.surface_container_high
        }))
        .hover(|s| s.bg(hover))
        .items_center()
        .gap(5.0)
        .show_with_response(|ui| {
            if active {
                ui.icon(IconName::Check).size(11.0).text_color(c(fg));
            }
            label(ui, type_scale::SUB, fg, friendly_tool_label(agent_id))
                .font_weight(weight(if active { 600 } else { 500 }));
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

pub fn render_inspector_load_mode_card(
    ui: &mut Ui<'_>,
    props: &WorkbenchProps,
    primary_row: &MatrixRow,
    target_rows: &[Cow<'_, MatrixRow>],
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
    tonal_section(ui, p).p(16.0).gap(10.0).show(|ui| {
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(10.0)
            .show(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "加载方式");
                if let Some(idx) =
                    segmented_control(ui, p, &["常驻加载", "按需加载"], usize::from(is_dynamic))
                {
                    let mode = if idx == 1 {
                        LoadMode::Dynamic
                    } else {
                        LoadMode::Static
                    };
                    push_mutated_batch(target_rows, effects, |owned| {
                        owned.assignment.load_mode = mode
                    });
                }
            });
        label(ui, type_scale::SUB, p.text_secondary, hint);
    });
}
