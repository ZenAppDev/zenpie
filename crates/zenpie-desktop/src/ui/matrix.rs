//! `MCP 服务` 与 `技能库` 工作台顶层容器：
//! - 顶部弹簧分段切换（`已添加 (N)` | `MCP市场` / `技能市场`）+ MCPs「管理市场源」文字链 + 右侧 `+ 手动添加 / 粘贴导入`
//! - `ShellView::live_matrix` 路由与缺失核心组件引导位于 `ui/matrix/shell_entry.rs`
//! - `zenpie-decl 1.1` 第三方扩展能力通用视图位于 `ui/matrix/third_party.rs`

mod app_grid;
mod external_skills;
mod grid_rows;
mod inspector;
mod inspector_cards;
mod mcp_directory;
mod mcp_guided_sheet;
mod mcp_header;
mod mcp_oauth_sheet;
mod mcp_sources_sheet;
#[cfg(test)]
mod mcp_tools_disclosure_tests;
pub(super) mod paste_import;
mod paste_mcp_steps;
mod paste_skill_steps;
mod shell_entry;
mod skill_meta;
pub(crate) use skill_meta::{refresh_remote_skill_meta_cache, refresh_skill_meta_cache};
#[cfg(test)]
mod remote_mcp_tests;
mod skills_directory;
mod skills_repo_sheet;
#[cfg(test)]
mod tests;
mod third_party;

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use cpui::Ui;
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    McpServerInfo, McpServerTestResult, PeerInfo, PoolKeyStatus, PoolStatus, ReflectedToolInfo,
};
use zenpie_decl::PluginUiDescribe;

use super::components::{c, label, padded_page};
use crate::matrix::catalog::{McpCuratedCatalogMeta, SkillsCuratedCatalogMeta};
use crate::matrix::{Capability, MatrixFilter, MatrixRow};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};

/// 页内顶部主切换页签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum MatrixPageTab {
    /// 已添加与分配（全宽二维 AI 工具激活矩阵）。
    #[default]
    Assigned,
    /// 市场（页内可浏览 MCP / 技能目录卡片网格）。
    Directory,
}

/// 窗口作用域的搜索与矩阵工作台状态容器（挂在 `ShellView.matrix_search`，随托盘隐藏自动释放）。
#[derive(Default)]
pub(super) struct MatrixSearchStore {
    workbench: MatrixWorkbenchState,
    third_party_action: Option<third_party::ThirdPartyPendingAction>,
}

/// 二维矩阵的一列已检测（或待清理残留分配的）AI 工具描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AgentColumnSpec {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) short_label: String,
    pub(super) stale_uninstalled: bool,
    pub(super) incompatible_reason: Option<String>,
}

#[derive(Clone)]
pub(super) struct WorkbenchProps {
    pub(super) palette: Palette,
    pub(super) reduce_motion: bool,
    pub(super) key_sheet_open: bool,
    pub(super) hide_accounts: bool,
    pub(super) workspace_is_local: bool,
    pub(super) capability: Capability,
    pub(super) plugin_id: String,
    pub(super) plugin_ui: Option<PluginUiDescribe>,
    pub(super) plugin_ui_loading: bool,
    pub(super) plugin_ui_error: Option<String>,
    pub(super) tx: UnboundedSender<Command>,
    pub(super) rows: Vec<MatrixRow>,
    pub(super) agent_columns: Vec<AgentColumnSpec>,
    pub(super) mcp_servers: Vec<McpServerInfo>,
    pub(super) reflected_tools: Vec<ReflectedToolInfo>,
    pub(super) mcp_test_results: BTreeMap<String, McpServerTestResult>,
    pub(super) keypools: Vec<PoolStatus>,
    pub(super) peers: Vec<PeerInfo>,
    pub(super) external_skills: Vec<zenpie_agent::ExternalSkill>,
    pub(super) external_skills_loading: bool,
    pub(super) current_entry_id: Option<String>,
    pub(super) live_status: Status,
    pub(super) live_message: Option<String>,
    pub(super) mcp_curated_meta: McpCuratedCatalogMeta,
    pub(super) skills_curated_meta: SkillsCuratedCatalogMeta,
}

#[derive(Clone)]
pub(super) struct InFlightCell {
    pub(super) expected_rows: Vec<MatrixRow>,
    pub(super) started_at: Instant,
}

#[derive(Clone)]
pub(super) struct FailedCellToggle {
    pub(super) retry_rows: Vec<MatrixRow>,
    pub(super) reason: String,
}

/// 从矩阵内部回调冒泡给 `ShellView` 执行的状态变更与弹窗请求。
pub(super) enum MatrixSideEffect {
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
    /// 跳转到插件管理并直接打开指定 `Slot::Tools` 插件的通用 `ui-decl` 配置抽屉。
    OpenPluginConfig {
        plugin_id: String,
    },
    /// Show a global toast notification from matrix sub-views.
    ShowToast {
        message: String,
        is_error: bool,
    },
}

/// `MCP 服务` 与 `技能库` 即时模式工作台全部状态。
#[derive(Default)]
pub(super) struct MatrixWorkbenchState {
    last_capability: Option<Capability>,
    mcp_tab: MatrixPageTab,
    skills_tab: MatrixPageTab,
    mcp_filter: MatrixFilter,
    skills_filter: MatrixFilter,
    mcp_query: String,
    skills_query: String,
    hovered_col: Option<String>,
    bulk_popover_col: Option<String>,
    status_hint: Option<String>,
    in_flight_cells: BTreeMap<(String, String), InFlightCell>,
    failed_cells: BTreeMap<(String, String), FailedCellToggle>,
    inspected_entry_id: Option<String>,
    last_inspected_entry_id: Option<String>,
    pending_delete_mcp: Option<String>,
    pending_delete_skill: Option<String>,
    pending_delete_external_skill: Option<String>,
    auto_tested_mcp_servers: BTreeMap<String, bool>,
    /// MCP server / reflected tool entry IDs whose "提供的接口" section is expanded (default collapsed).
    expanded_mcp_tools: BTreeSet<String>,
    skill_md_page: usize,
    skill_md_loaded_key: Option<(String, String)>,
    skill_md_content: Option<String>,
    skill_md_pending: Option<tokio::sync::oneshot::Receiver<Option<String>>>,
    skill_md_review_key: Option<(String, usize)>,
    skill_md_review_cached: String,
    external_skills_collapsed: bool,
    paste_sheet: Option<paste_import::PasteImportState>,
    oauth_sheet: Option<mcp_oauth_sheet::McpOAuthSheetState>,
    oauth_logout_call: Option<crate::ui::key_sheet::PendingHubCall>,
    mcp_sources_open: bool,
    mcp_directory: mcp_directory::McpDirectoryState,
    skills_directory: skills_directory::SkillsDirectoryState,
    #[cfg(test)]
    test_probes: MatrixAlignmentProbes,
}

/// Offscreen alignment & geometry probes populated only during `#[cfg(test)]` runs.
#[cfg(test)]
#[derive(Default)]
pub(super) struct MatrixAlignmentProbes {
    pub(super) header_col_centers: BTreeMap<String, f32>,
    pub(super) cell_centers: BTreeMap<(String, String), f32>,
    pub(super) row_ids_rendered: Vec<String>,
    pub(super) mcp_table_card_height: f32,
    pub(super) load_mode_col_rendered: bool,
    pub(super) switch_col_rendered: bool,
    pub(super) inspector_targets_card_rendered: bool,
    pub(super) inspector_load_mode_card_rendered: bool,
    pub(super) mcp_dir_categories_rendered: Vec<String>,
    pub(super) mcp_sources_drawer_rendered: bool,
    pub(super) mcp_sources_count_rendered: usize,
    pub(super) skills_dir_card_count: usize,
    pub(super) mcp_tools_disclosure_header_rect: Option<cpui::Rect>,
    pub(super) mcp_tools_disclosure_chevron_rect: Option<cpui::Rect>,
    pub(super) mcp_tools_disclosure_expanded: Option<bool>,
    pub(super) mcp_tools_items_rendered: usize,
}

impl MatrixWorkbenchState {
    pub(super) fn sync_with_props(&mut self, props: &WorkbenchProps, ui: &mut Ui<'_>) {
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
            self.paste_sheet = None;
            self.oauth_sheet = None;
            self.oauth_logout_call = None;
            self.mcp_sources_open = false;
            self.mcp_directory.guided = None;
            self.skills_directory.modal = None;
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

    pub(super) fn cell_is_busy_dimmed(&self, row_id: &str, col_id: &str) -> bool {
        if self.in_flight_cells.is_empty() {
            return false;
        }
        self.in_flight_cells
            .iter()
            .find(|((r, c), _)| r == row_id && c == col_id)
            .is_some_and(|(_, f)| f.started_at.elapsed() >= Duration::from_millis(300))
    }

    pub(super) fn failed_cell(&self, row_id: &str, col_id: &str) -> Option<&FailedCellToggle> {
        if self.failed_cells.is_empty() {
            return None;
        }
        self.failed_cells
            .iter()
            .find(|((r, c), _)| r == row_id && c == col_id)
            .map(|(_, entry)| entry)
    }

    pub(super) fn mcp_tools_expanded(&self, entry_key: &str) -> bool {
        self.expanded_mcp_tools.contains(entry_key)
    }

    pub(super) fn set_mcp_tools_expanded(&mut self, entry_key: &str, expanded: bool) {
        if expanded {
            if !self.expanded_mcp_tools.contains(entry_key) {
                self.expanded_mcp_tools.insert(entry_key.to_string());
            }
        } else {
            self.expanded_mcp_tools.remove(entry_key);
        }
    }

    pub(super) fn active_query(&self, cap: Capability) -> &str {
        match cap {
            Capability::Mcp => self.mcp_query.as_str(),
            Capability::Skills => self.skills_query.as_str(),
        }
    }

    pub(super) fn active_tab(&self, cap: Capability) -> MatrixPageTab {
        match cap {
            Capability::Mcp => self.mcp_tab,
            Capability::Skills => self.skills_tab,
        }
    }

    pub(super) fn set_active_tab(&mut self, cap: Capability, tab: MatrixPageTab) {
        match cap {
            Capability::Mcp => self.mcp_tab = tab,
            Capability::Skills => self.skills_tab = tab,
        }
        self.bulk_popover_col = None;
    }

    pub(super) fn active_filter(&self, cap: Capability) -> MatrixFilter {
        match cap {
            Capability::Mcp => self.mcp_filter,
            Capability::Skills => self.skills_filter,
        }
    }

    pub(super) fn set_active_filter(&mut self, cap: Capability, filter: MatrixFilter) {
        match cap {
            Capability::Mcp => self.mcp_filter = filter,
            Capability::Skills => self.skills_filter = filter,
        }
        self.bulk_popover_col = None;
    }

    pub(super) fn active_query_mut(&mut self, cap: Capability) -> &mut String {
        match cap {
            Capability::Mcp => &mut self.mcp_query,
            Capability::Skills => &mut self.skills_query,
        }
    }

    pub(super) fn open_inspector(&mut self, _ui: &mut Ui<'_>, entry_id: String) {
        self.last_inspected_entry_id = Some(entry_id.clone());
        self.inspected_entry_id = Some(entry_id);
        self.mcp_sources_open = false;
        self.pending_delete_mcp = None;
        self.pending_delete_skill = None;
        self.skill_md_page = 0;
        self.bulk_popover_col = None;
    }

    pub(super) fn close_inspector(&mut self) {
        self.inspected_entry_id = None;
        self.pending_delete_mcp = None;
        self.pending_delete_skill = None;
    }

    pub(super) fn open_mcp_sources_drawer(&mut self) {
        self.mcp_sources_open = true;
        self.close_inspector();
        self.paste_sheet = None;
        self.mcp_directory.guided = None;
        self.bulk_popover_col = None;
    }

    pub(super) fn close_mcp_sources_drawer(&mut self) {
        self.mcp_sources_open = false;
    }

    pub(super) fn close_paste_sheet(&mut self, _ui: &mut Ui<'_>) {
        self.paste_sheet = None;
    }

    pub(super) fn open_mcp_oauth_sheet(&mut self, server: McpServerInfo) {
        self.oauth_sheet = Some(mcp_oauth_sheet::McpOAuthSheetState::open(server));
    }

    pub(super) fn dispatch_mcp_oauth_logout(
        &mut self,
        tx: &UnboundedSender<Command>,
        server_id: String,
    ) {
        self.oauth_logout_call = Some(crate::ui::key_sheet::PendingHubCall::start(
            tx,
            crate::hub::Request::McpOAuthLogout { server_id },
        ));
    }

    pub(super) fn open_paste_sheet(
        &mut self,
        _ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        prefill: Option<String>,
    ) {
        let agents: Vec<String> =
            if props.capability == Capability::Mcp && !props.workspace_is_local {
                Vec::new()
            } else {
                props
                    .agent_columns
                    .iter()
                    .filter(|c| !c.stale_uninstalled)
                    .map(|c| c.id.clone())
                    .collect()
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
        self.mcp_sources_open = false;
        self.mcp_directory.guided = None;
        self.skills_directory.modal = None;
    }

    pub(super) fn jump_to_assigned_entry(
        &mut self,
        ui: &mut Ui<'_>,
        cap: Capability,
        entry_id: String,
    ) {
        self.set_active_tab(cap, MatrixPageTab::Assigned);
        self.paste_sheet = None;
        self.mcp_directory.guided = None;
        self.skills_directory.modal = None;
        self.open_inspector(ui, entry_id);
    }

    pub(super) fn record_cell_dispatch(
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

    /// 渲染 `MCP 服务` / `技能库` 完整工作台并返回需要 `ShellView` 处理的副作用列表。
    pub(super) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
    ) -> Vec<MatrixSideEffect> {
        self.sync_with_props(props, ui);

        #[cfg(test)]
        {
            self.test_probes = MatrixAlignmentProbes::default();
        }

        let p = props.palette;
        let cap = props.capability;
        let active_tab = self.active_tab(cap);
        let mut effects = Vec::new();
        let mut open_paste_req: Option<Option<String>> = None;
        let mut trigger_refresh = false;
        let mut trigger_search_now = false;

        ui.column().fill().overflow_hidden().children(|ui| {
            padded_page(ui).gap(12.0).children(|ui| {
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
                if header_actions.trigger_refresh {
                    trigger_refresh = true;
                }
                if header_actions.trigger_search_now {
                    trigger_search_now = true;
                }

                // Remote workspace notice banner for both MCPs and Skills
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
                        .py(9.0)
                        .rounded(size::CARD_RADIUS)
                        .bg(c(p.primary_container))
                        .border(1.0, c(p.hairline))
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.row()
                                .w_fill()
                                .min_w(220.0)
                                .items_center()
                                .gap(8.0)
                                .children(|ui| {
                                    ui.icon(IconName::Server)
                                        .size(14.0)
                                        .text_color(c(p.on_primary_container));
                                    label(ui, type_scale::SUB, p.on_primary_container, banner_text)
                                        .w_fill();
                                });
                        });
                }

                let active_tab_now = self.active_tab(cap);
                if active_tab_now != MatrixPageTab::Directory {
                    match cap {
                        Capability::Mcp if self.mcp_directory.active_stream.is_some() => {
                            self.mcp_directory.poll_async(ui, props);
                        }
                        Capability::Skills if self.skills_directory.active_stream.is_some() => {
                            self.skills_directory.poll_async(ui, props);
                        }
                        _ => {}
                    }
                }
                ui.column().fill().children(|ui| match (cap, active_tab_now) {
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

            // Unified 520px in-page floating drawers (overlay page without squeezing)
            self.render_inspector_sheet(ui, props, &mut effects);
            self.render_mcp_sources_sheet(ui, props, &mut effects);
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
                        Ok(crate::hub::Response::McpOAuthLoggedOut(out)) => {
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

        if trigger_refresh {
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
