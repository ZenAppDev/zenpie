pub(crate) mod app_grid;
pub(crate) mod catalog_ui;
pub(crate) mod external_skills;
pub(crate) mod grid_rows;
pub(crate) mod inspector;
pub(crate) mod inspector_cards;
pub(crate) mod mcp_directory;
pub(crate) mod mcp_guided_sheet;
pub(crate) mod mcp_header;
pub(crate) mod mcp_oauth_sheet;
pub(crate) mod mcp_sources_sheet;
pub(crate) mod paste_import;
pub(crate) mod paste_mcp_steps;
pub(crate) mod paste_skill_steps;
mod shell_entry;
pub(crate) mod skills_directory;
pub(crate) mod skills_repo_sheet;
pub(crate) mod third_party;
pub(crate) use crate::model::skill_meta;

use super::components::{c, label, padded_page};
use crate::model::matrix::catalog::{McpCuratedCatalogMeta, SkillsCuratedCatalogMeta};
use crate::model::matrix::{Capability, MatrixFilter, MatrixRow};
use crate::model::pages::Status;
use crate::model::session::Command;
use crate::model::session::{PendingReply, SessionClient};
use crate::model::tokens::{Palette, size, type_scale};
use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};
use zenpie_api::{
    McpServerInfo, McpServerTestResult, PeerInfo, PoolKeyStatus, PoolStatus, ReflectedToolInfo,
};
use zenpie_decl::PluginUiDescribe;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MatrixPageTab {
    #[default]
    Assigned,

    Directory,
}

#[derive(Default)]
pub struct MatrixSearchStore {
    pub workbench: MatrixWorkbenchState,
    pub third_party_action: Option<third_party::ThirdPartyPendingAction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentColumnSpec {
    pub id: String,
    pub label: String,
    pub short_label: String,
    pub incompatible_reason: Option<String>,
}

#[derive(Clone)]
pub struct WorkbenchProps {
    pub palette: Palette,
    pub reduce_motion: bool,
    pub key_sheet_open: bool,
    pub hide_accounts: bool,
    pub workspace_is_local: bool,
    pub capability: Capability,
    pub plugin_id: String,
    pub plugin_ui: Option<PluginUiDescribe>,
    pub plugin_ui_loading: bool,
    pub plugin_ui_error: Option<String>,
    pub tx: SessionClient,
    pub rows: Vec<MatrixRow>,
    pub agent_columns: Vec<AgentColumnSpec>,
    pub mcp_servers: Vec<McpServerInfo>,
    pub reflected_tools: Vec<ReflectedToolInfo>,
    pub mcp_test_results: BTreeMap<String, McpServerTestResult>,
    pub keypools: Vec<PoolStatus>,
    pub peers: Vec<PeerInfo>,
    pub external_skills: Vec<zenpie_api::ExternalSkill>,
    pub external_skills_loading: bool,
    pub skills_updating: bool,
    pub auto_update_skills: bool,
    pub current_entry_id: Option<String>,
    pub live_status: Status,
    pub live_message: Option<String>,
    pub mcp_curated_meta: McpCuratedCatalogMeta,
    pub skills_curated_meta: SkillsCuratedCatalogMeta,
}

#[derive(Clone)]
pub struct InFlightCell {
    pub expected_rows: Vec<MatrixRow>,
    pub started_at: Instant,
}

#[derive(Clone)]
pub struct FailedCellToggle {
    pub retry_rows: Vec<MatrixRow>,
    pub reason: String,
}

pub enum MatrixSideEffect {
    MutateRows {
        cell_key: Option<(String, String)>,
        batch: Vec<MatrixRow>,
    },
    OpenAddKey {
        plugin: String,
        pool: String,
        title: String,
    },
    OpenEditKey {
        plugin: String,
        pool: String,
        key: PoolKeyStatus,
    },
    OpenEditMcpServer(Box<McpServerInfo>),

    OpenPluginConfig {
        plugin_id: String,
    },

    ShowToast {
        message: String,
        is_error: bool,
    },

    ToggleAutoUpdateSkills(bool),
}

#[derive(Default)]
pub struct MatrixWorkbenchState {
    pub last_capability: Option<Capability>,
    pub mcp_tab: MatrixPageTab,
    pub skills_tab: MatrixPageTab,
    pub mcp_filter: MatrixFilter,
    pub skills_filter: MatrixFilter,
    pub mcp_query: String,
    pub skills_query: String,
    pub hovered_col: Option<String>,
    pub bulk_popover_col: Option<String>,
    pub status_hint: Option<String>,
    pub in_flight_cells: BTreeMap<(String, String), InFlightCell>,
    pub failed_cells: BTreeMap<(String, String), FailedCellToggle>,
    pub inspected_entry_id: Option<String>,
    pub last_inspected_entry_id: Option<String>,
    pub pending_delete_mcp: Option<String>,
    pub pending_delete_skill: Option<String>,
    pub pending_delete_external_skill: Option<String>,
    pub external_skills_drawer_open: bool,
    pub deselected_external_skills: BTreeSet<String>,
    pub external_skills_copy_only: bool,
    pub expanded_conflict_skill: Option<String>,
    pub auto_tested_mcp_servers: BTreeMap<String, bool>,

    pub expanded_mcp_tools: BTreeSet<String>,
    pub skill_md_page: usize,
    pub skill_md_loaded_key: Option<(String, String)>,
    pub skill_md_content: Option<String>,
    pub skill_md_pending: Option<PendingReply<Option<String>>>,
    pub skill_md_review_key: Option<(String, usize)>,
    pub skill_md_review_cached: String,
    pub paste_sheet: Option<paste_import::PasteImportState>,
    pub oauth_sheet: Option<mcp_oauth_sheet::McpOAuthSheetState>,
    pub oauth_logout_call: Option<crate::ui::key_sheet::PendingHubCall>,
    pub mcp_sources_open: bool,
    pub mcp_directory: mcp_directory::McpDirectoryState,
    pub skills_directory: skills_directory::SkillsDirectoryState,
}

impl MatrixWorkbenchState {
    pub fn sync_with_props(&mut self, props: &WorkbenchProps, ui: &mut Ui<'_>) {
        if self
            .last_capability
            .is_some_and(|prev| prev != props.capability)
        {
            self.bulk_popover_col = None;
            self.hovered_col = None;
            self.inspected_entry_id = None;
            self.last_inspected_entry_id = None;
            self.pending_delete_mcp = None;
            self.pending_delete_skill = None;
            self.pending_delete_external_skill = None;
            self.external_skills_drawer_open = false;
            self.expanded_conflict_skill = None;
            self.paste_sheet = None;
            self.oauth_sheet = None;
            self.oauth_logout_call = None;
            self.mcp_sources_open = false;
            self.mcp_directory.guided = None;
            self.skills_directory.modal = None;
        }
        if !props.workspace_is_local {
            self.close_external_skills_drawer();
        }
        self.last_capability = Some(props.capability);

        if self.in_flight_cells.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut resolved_keys = Vec::new();
        let mut earliest_dim_delay: Option<Duration> = None;

        for (key, inflight) in &self.in_flight_cells {
            let all_landed = inflight.expected_rows.iter().all(|exp| {
                props
                    .rows
                    .iter()
                    .any(|r| r.plugin_id == exp.plugin_id && r.assignment == exp.assignment)
            });
            if all_landed {
                resolved_keys.push((key.clone(), None));
            } else if props.live_status == Status::Error {
                let err_msg = props
                    .live_message
                    .clone()
                    .unwrap_or_else(|| "同步失败，点击重试".into());
                resolved_keys.push((key.clone(), Some((inflight.expected_rows.clone(), err_msg))));
            } else {
                let elapsed = now.saturating_duration_since(inflight.started_at);
                let dim_threshold = Duration::from_millis(300);
                if elapsed < dim_threshold {
                    let rem = dim_threshold - elapsed;
                    earliest_dim_delay = Some(match earliest_dim_delay {
                        Some(cur) => cur.min(rem),
                        None => rem,
                    });
                }
            }
        }
        for (k, err_opt) in resolved_keys {
            self.in_flight_cells.remove(&k);
            if let Some((retry_rows, reason)) = err_opt {
                self.failed_cells
                    .insert(k, FailedCellToggle { retry_rows, reason });
            }
        }
        if let Some(delay) = earliest_dim_delay {
            ui.request_repaint_after(delay);
        }
    }

    pub fn cell_is_busy_dimmed(&self, row_id: &str, col_id: &str) -> bool {
        if self.in_flight_cells.is_empty() {
            return false;
        }
        self.in_flight_cells
            .iter()
            .find(|((r, c), _)| r == row_id && c == col_id)
            .is_some_and(|(_, f)| f.started_at.elapsed() >= Duration::from_millis(300))
    }

    pub fn failed_cell(&self, row_id: &str, col_id: &str) -> Option<&FailedCellToggle> {
        if self.failed_cells.is_empty() {
            return None;
        }
        self.failed_cells
            .iter()
            .find(|((r, c), _)| r == row_id && c == col_id)
            .map(|(_, entry)| entry)
    }

    pub fn mcp_tools_expanded(&self, entry_key: &str) -> bool {
        self.expanded_mcp_tools.contains(entry_key)
    }

    pub fn set_mcp_tools_expanded(&mut self, entry_key: &str, expanded: bool) {
        if expanded {
            if !self.expanded_mcp_tools.contains(entry_key) {
                self.expanded_mcp_tools.insert(entry_key.to_string());
            }
        } else {
            self.expanded_mcp_tools.remove(entry_key);
        }
    }

    pub fn active_query(&self, cap: Capability) -> &str {
        match cap {
            Capability::Mcp => self.mcp_query.as_str(),
            Capability::Skills => self.skills_query.as_str(),
        }
    }

    pub fn active_tab(&self, cap: Capability) -> MatrixPageTab {
        match cap {
            Capability::Mcp => self.mcp_tab,
            Capability::Skills => self.skills_tab,
        }
    }

    pub fn set_active_tab(&mut self, cap: Capability, tab: MatrixPageTab) {
        match cap {
            Capability::Mcp => self.mcp_tab = tab,
            Capability::Skills => self.skills_tab = tab,
        }
        self.bulk_popover_col = None;
    }

    pub fn active_filter(&self, cap: Capability) -> MatrixFilter {
        match cap {
            Capability::Mcp => self.mcp_filter,
            Capability::Skills => self.skills_filter,
        }
    }

    pub fn set_active_filter(&mut self, cap: Capability, filter: MatrixFilter) {
        match cap {
            Capability::Mcp => self.mcp_filter = filter,
            Capability::Skills => self.skills_filter = filter,
        }
        self.bulk_popover_col = None;
    }

    pub fn active_query_mut(&mut self, cap: Capability) -> &mut String {
        match cap {
            Capability::Mcp => &mut self.mcp_query,
            Capability::Skills => &mut self.skills_query,
        }
    }

    pub fn open_inspector(&mut self, _ui: &mut Ui<'_>, entry_id: String) {
        self.last_inspected_entry_id = Some(entry_id.clone());
        self.inspected_entry_id = Some(entry_id);
        self.mcp_sources_open = false;
        self.close_external_skills_drawer();
        self.pending_delete_mcp = None;
        self.pending_delete_skill = None;
        self.skill_md_page = 0;
        self.bulk_popover_col = None;
    }

    pub fn close_inspector(&mut self) {
        self.inspected_entry_id = None;
        self.pending_delete_mcp = None;
        self.pending_delete_skill = None;
    }

    pub fn open_mcp_sources_drawer(&mut self) {
        self.mcp_sources_open = true;
        self.close_external_skills_drawer();
        self.close_inspector();
        self.paste_sheet = None;
        self.mcp_directory.guided = None;
        self.bulk_popover_col = None;
    }

    pub fn close_mcp_sources_drawer(&mut self) {
        self.mcp_sources_open = false;
    }

    pub fn open_external_skills_drawer(&mut self) {
        self.external_skills_drawer_open = true;
        self.pending_delete_external_skill = None;
        self.expanded_conflict_skill = None;
        self.close_inspector();
        self.mcp_sources_open = false;
        self.paste_sheet = None;
        self.skills_directory.modal = None;
        self.bulk_popover_col = None;
    }

    pub fn close_external_skills_drawer(&mut self) {
        self.external_skills_drawer_open = false;
        self.pending_delete_external_skill = None;
        self.expanded_conflict_skill = None;
    }

    pub fn close_paste_sheet(&mut self, _ui: &mut Ui<'_>) {
        self.paste_sheet = None;
    }

    pub fn open_mcp_oauth_sheet(&mut self, server: McpServerInfo) {
        self.oauth_sheet = Some(mcp_oauth_sheet::McpOAuthSheetState::open(server));
    }

    pub fn dispatch_mcp_oauth_logout(&mut self, tx: &SessionClient, server_id: String) {
        self.oauth_logout_call = Some(crate::ui::key_sheet::PendingHubCall::start(
            tx,
            crate::model::hub::Request::McpOAuthLogout { server_id },
        ));
    }

    pub fn open_paste_sheet(
        &mut self,
        _ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        prefill: Option<String>,
    ) {
        let agents: Vec<String> =
            if props.capability == Capability::Mcp && !props.workspace_is_local {
                Vec::new()
            } else {
                props.agent_columns.iter().map(|c| c.id.clone()).collect()
            };
        self.paste_sheet = Some(paste_import::PasteImportState::new(
            props.capability,
            props.plugin_id.clone(),
            agents,
            props.plugin_ui.as_ref(),
            prefill,
        ));
        self.bulk_popover_col = None;
        self.close_inspector();
        self.close_external_skills_drawer();
        self.mcp_sources_open = false;
        self.mcp_directory.guided = None;
        self.skills_directory.modal = None;
    }

    pub fn jump_to_assigned_entry(&mut self, ui: &mut Ui<'_>, cap: Capability, entry_id: String) {
        self.set_active_tab(cap, MatrixPageTab::Assigned);
        self.paste_sheet = None;
        self.close_external_skills_drawer();
        self.mcp_directory.guided = None;
        self.skills_directory.modal = None;
        self.open_inspector(ui, entry_id);
    }

    pub fn record_cell_dispatch(
        &mut self,
        cell_key: Option<(String, String)>,
        batch: &[MatrixRow],
        send_ok: bool,
    ) {
        if let Some(key) = cell_key {
            self.failed_cells.remove(&key);
            if !send_ok {
                self.failed_cells.insert(
                    key,
                    FailedCellToggle {
                        retry_rows: batch.to_vec(),
                        reason: "本地服务连接已断开，点击重试".into(),
                    },
                );
                self.status_hint = Some("本地服务连接已断开，点击 ⚠ 单元格可重试保存".into());
                return;
            }
            self.in_flight_cells.insert(
                key,
                InFlightCell {
                    expected_rows: batch.to_vec(),
                    started_at: Instant::now(),
                },
            );
        }
    }

    pub fn render(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) -> Vec<MatrixSideEffect> {
        self.sync_with_props(props, ui);

        let p = props.palette;
        let cap = props.capability;
        let active_tab = self.active_tab(cap);
        let mut effects = Vec::new();
        let mut open_paste_req: Option<Option<String>> = None;
        let mut open_external_skills = false;
        let mut switch_mcp_source: Option<String> = None;
        let mut trigger_refresh = false;
        let mut trigger_search_now = false;

        ui.column().fill().overflow_hidden().show(|ui| {
            padded_page(ui).gap(12.0).show(|ui| {
                let failed_row_ids: Vec<&str> = self
                    .failed_cells
                    .keys()
                    .map(|(rid, _)| rid.as_str())
                    .collect();
                let precomputed_rows = (active_tab == MatrixPageTab::Assigned)
                    .then(|| app_grid::compute_display_rows(props, &failed_row_ids));
                let header_actions = self.render_matrix_page_header(
                    ui,
                    props,
                    precomputed_rows.as_deref().unwrap_or(&[]),
                );
                if let Some(prefill) = header_actions.open_paste {
                    open_paste_req = Some(prefill);
                }
                if header_actions.open_external_skills {
                    open_external_skills = true;
                }
                if header_actions.trigger_skills_update {
                    let _ = props.tx.send(Command::UpdateSkillsSafe);
                }
                if let Some(checked) = header_actions.toggle_auto_update_skills {
                    effects.push(MatrixSideEffect::ToggleAutoUpdateSkills(checked));
                }
                if let Some(src) = header_actions.switch_mcp_source {
                    switch_mcp_source = Some(src);
                }
                if header_actions.trigger_refresh {
                    trigger_refresh = true;
                }
                if header_actions.trigger_search_now {
                    trigger_search_now = true;
                }


                if !props.workspace_is_local {
                    let banner_text = match cap {
                        Capability::Mcp => {
                            "正在管理远程服务器的 MCP 服务：支持 HTTP / SSE 远程 MCP 与 OAuth 登录，修改直接生效于当前服务器，不影响本机 AI 工具配置。本地命令行（stdio）MCP 仅支持在本机工作区使用。"
                        }
                        Capability::Skills => {
                            "正在管理远程服务器技能库：技能检索与安全审阅在本机完成，安装、分配与删除直接写入当前远程服务器，不影响本机 AI 工具配置。"
                        }
                    };
                    ui.row()
                        .w_fill()
                        .px(14.0)
                        .py(10.0)
                        .rounded(size::CARD_RADIUS)
                        .bg(c(p.primary_container))
                        .border(1.0, c(p.hairline))
                        .items_center()
                        .gap(9.0)
                        .show(|ui| {
                            ui.icon(IconName::Server)
                                .size(15.0)
                                .text_color(c(p.on_primary_container));
                            label(ui, type_scale::SUB, p.on_primary_container, banner_text)
                                .w_fill();
                        });
                }

                let active_tab_now = self.active_tab(cap);
                if active_tab_now != MatrixPageTab::Directory {
                    match cap {
                        Capability::Mcp if self.mcp_directory.has_pending_stream() => {
                            self.mcp_directory.poll_async(ui, props);
                        }
                        Capability::Skills if self.skills_directory.has_pending_stream() => {
                            self.skills_directory.poll_async(ui, props);
                        }
                        _ => {}
                    }
                }
                ui.column().fill().show(|ui| match (cap, active_tab_now) {
                    (_, MatrixPageTab::Assigned) => {
                        self.render_app_grid_with_rows(ui, props, &mut effects, precomputed_rows);
                    }
                    (Capability::Mcp, MatrixPageTab::Directory) => {
                        self.render_mcp_directory_tab(ui, props);
                    }
                    (Capability::Skills, MatrixPageTab::Directory) => {
                        self.render_skills_directory_tab(ui, props, &mut effects);
                    }
                });
            });

            if let Some(prefill) = open_paste_req {
                self.open_paste_sheet(ui, props, prefill);
            }
            if open_external_skills {
                if props.external_skills.is_empty() && !props.external_skills_loading {
                    let _ = props.tx.send(Command::ScanExternalSkills);
                }
                self.open_external_skills_drawer();
            }


            self.render_inspector_sheet(ui, props, &mut effects);
            self.render_mcp_sources_sheet(ui, props, &mut effects);
            self.render_external_skills_sheet(ui, props);
            self.render_paste_import_sheet(ui, props, &mut effects);
            match cap {
                Capability::Mcp => self.mcp_directory.render_guided_sheet(ui, props),
                Capability::Skills => self.skills_directory.render_repo_sheet(ui, props),
            }
            if let Some(srv) = self.mcp_directory.oauth_launch_server.take() {
                self.jump_to_assigned_entry(ui, Capability::Mcp, srv.id.clone());
                self.open_mcp_oauth_sheet(srv);
            }
            if let Some(mut call) = self.oauth_logout_call.take() {
                if let Some(res) = call.poll(ui) {
                    match res {
                        Ok(crate::model::hub::Response::McpOAuthLoggedOut(out)) => {
                            self.auto_tested_mcp_servers.remove(&out.id);
                            effects.push(MatrixSideEffect::ShowToast {
                                message: format!("已退出 MCPs「{}」的 OAuth 授权", out.id),
                                is_error: false,
                            });
                        }
                        Ok(_) => {}
                        Err(err) => effects.push(MatrixSideEffect::ShowToast {
                            message: format!("退出 OAuth 授权失败：{err}"),
                            is_error: true,
                        }),
                    }
                } else {
                    self.oauth_logout_call = Some(call);
                }
            }
            if let Some(mut sheet) = self.oauth_sheet.take() {
                match sheet.render(ui, &p, &props.tx) {
                    mcp_oauth_sheet::McpOAuthSheetOutcome::KeepOpen => {
                        self.oauth_sheet = Some(sheet);
                    }
                    mcp_oauth_sheet::McpOAuthSheetOutcome::Closed => {}
                    mcp_oauth_sheet::McpOAuthSheetOutcome::OpenEditServer(srv) => {
                        effects.push(MatrixSideEffect::OpenEditMcpServer(srv));
                    }
                    mcp_oauth_sheet::McpOAuthSheetOutcome::Succeeded { server_id, label } => {
                        self.auto_tested_mcp_servers.remove(&server_id);
                        let _ = props.tx.send(Command::TestMcpServer {
                            id: server_id.clone(),
                        });
                        self.open_inspector(ui, server_id);
                        effects.push(MatrixSideEffect::ShowToast {
                            message: format!("「{label}」OAuth 授权成功，正在探测工具列表…"),
                            is_error: false,
                        });
                    }
                }
            }
        });

        if let Some(src_id) = switch_mcp_source {
            self.mcp_directory.source_id = src_id;
            self.mcp_directory.source_menu_open = false;
            self.mcp_directory.page = zenpie_api::mcp_registry::SearchPage::default();
            self.mcp_directory.initialized = true;
            self.mcp_directory.start_search(ui, props, false, None);
        } else if trigger_refresh {
            match cap {
                Capability::Mcp => {
                    self.mcp_directory.initialized = true;
                    self.mcp_directory.start_search(ui, props, true, None);
                }
                Capability::Skills => {
                    self.skills_directory.initialized = true;
                    self.skills_directory.start_search(ui, props, true);
                }
            }
        } else if trigger_search_now && cap == Capability::Skills {
            self.skills_directory.initialized = true;
            self.skills_directory.start_search(ui, props, false);
        }

        effects
    }
}
