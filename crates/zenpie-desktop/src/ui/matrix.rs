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
mod mcp_sources_sheet;
pub(super) mod paste_import;
mod paste_skill_steps;
mod shell_entry;
mod skill_meta;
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

use super::components::{c, hairline_h, label, segmented_control};
use crate::matrix::catalog::{McpCuratedCatalogMeta, SkillsCuratedCatalogMeta};
use crate::matrix::{Capability, MatrixFilter, MatrixRow};
use crate::pages::Status;
use crate::session::{Command, WorkspaceTarget};
use crate::tokens::{Palette, size, type_scale};

pub(super) const PASTE_IMPORT_SHEET_KEY: &str = "matrix-paste-import-sheet";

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
    pub(super) skills_checked: BTreeSet<String>,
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
    OpenEditMcpServer(McpServerInfo),
    /// 跳转到插件管理并直接打开指定 `Slot::Tools` 插件的通用 `ui-decl` 配置抽屉。
    OpenPluginConfig {
        plugin_id: String,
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
    skill_md_page: usize,
    external_skills_collapsed: bool,
    paste_sheet: Option<paste_import::PasteImportState>,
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
    pub(super) mcp_dir_categories_rendered: Vec<String>,
    pub(super) mcp_sources_drawer_rendered: bool,
    pub(super) mcp_sources_count_rendered: usize,
    pub(super) skills_dir_card_count: usize,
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
            self.paste_sheet = None;
            self.mcp_sources_open = false;
            ui.close_dialog(PASTE_IMPORT_SHEET_KEY);
        }
        self.last_capability = Some(props.capability);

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

    pub(super) fn cell_is_busy_dimmed(&self, key: &(String, String)) -> bool {
        self.in_flight_cells
            .get(key)
            .is_some_and(|f| f.started_at.elapsed() >= Duration::from_millis(300))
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
        self.bulk_popover_col = None;
    }

    pub(super) fn close_mcp_sources_drawer(&mut self) {
        self.mcp_sources_open = false;
    }

    pub(super) fn close_paste_sheet(&mut self, ui: &mut Ui<'_>) {
        if self.paste_sheet.take().is_some() {
            ui.close_dialog(PASTE_IMPORT_SHEET_KEY);
        }
    }

    pub(super) fn open_paste_sheet(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        prefill: Option<String>,
    ) {
        let agents: Vec<String> = props
            .agent_columns
            .iter()
            .filter(|c| !c.stale_uninstalled)
            .map(|c| c.id.clone())
            .collect();
        self.paste_sheet = Some(paste_import::PasteImportState::new(
            props.capability,
            props.plugin_id.clone(),
            agents,
            props.plugin_ui.as_ref(),
            prefill,
        ));
        self.bulk_popover_col = None;
        self.mcp_sources_open = false;
        ui.open_dialog(PASTE_IMPORT_SHEET_KEY);
    }

    pub(super) fn jump_to_assigned_entry(
        &mut self,
        ui: &mut Ui<'_>,
        cap: Capability,
        entry_id: String,
    ) {
        self.set_active_tab(cap, MatrixPageTab::Assigned);
        self.paste_sheet = None;
        ui.close_dialog(PASTE_IMPORT_SHEET_KEY);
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
        let entry_count = props.rows.len();
        let mut effects = Vec::new();
        let mut open_paste_req: Option<Option<String>> = None;
        let mut trigger_mcp_refresh = false;

        ui.column().fill().overflow_hidden().children(|ui| {
            ui.column().fill().children(|ui| {
                if cap == Capability::Mcp {
                    let failed_row_ids: Vec<String> = self
                        .failed_cells
                        .keys()
                        .map(|(rid, _)| rid.clone())
                        .collect();
                    let precomputed_rows = (active_tab == MatrixPageTab::Assigned)
                        .then(|| app_grid::compute_display_rows(props, &failed_row_ids));
                    let header_actions = self.render_mcp_page_header(
                        ui,
                        props,
                        precomputed_rows.as_deref().unwrap_or(&[]),
                    );
                    if let Some(prefill) = header_actions.open_paste {
                        open_paste_req = Some(prefill);
                    }
                    if header_actions.trigger_refresh {
                        trigger_mcp_refresh = true;
                    }

                    let active_tab_now = self.active_tab(cap);
                    if active_tab_now != MatrixPageTab::Directory
                        && self.mcp_directory.active_stream.is_some()
                    {
                        self.mcp_directory.poll_async(ui, props);
                    }
                    ui.column().fill().children(|ui| match active_tab_now {
                        MatrixPageTab::Assigned => {
                            self.render_app_grid_with_rows(
                                ui,
                                props,
                                &mut effects,
                                precomputed_rows,
                                false,
                            );
                        }
                        MatrixPageTab::Directory => {
                            self.render_mcp_directory_tab(ui, props);
                        }
                    });
                } else {
                    // Top bar for Skills: page title + segmented toggle (`已添加 (N)` | `技能市场`) + `+ 手动添加 / 粘贴导入`
                    ui.row()
                        .w_fill()
                        .px(24.0)
                        .py(14.0)
                        .items_center()
                        .justify_between()
                        .gap(16.0)
                        .children(|ui| {
                            ui.row().items_center().gap(16.0).children(|ui| {
                                label(ui, type_scale::H1, p.text_primary, cap.page_title());
                                let tab_opts = [
                                    format!("已添加 ({entry_count})"),
                                    "技能市场".to_string(),
                                ];
                                if let Some(idx) = segmented_control(
                                    ui,
                                    &p,
                                    &tab_opts,
                                    usize::from(active_tab == MatrixPageTab::Directory),
                                ) {
                                    let next = if idx == 1 {
                                        MatrixPageTab::Directory
                                    } else {
                                        MatrixPageTab::Assigned
                                    };
                                    self.set_active_tab(cap, next);
                                }
                            });
                            if ui.button("+ 手动添加 / 粘贴导入").primary().clicked() {
                                open_paste_req = Some(None);
                            }
                        });
                    hairline_h(ui, &p);

                    // Remote skills workspace notice banner
                    if !props.workspace_is_local {
                        ui.row()
                            .w_fill()
                            .mx(24.0)
                            .mt(12.0)
                            .px(14.0)
                            .py(9.0)
                            .rounded(size::CARD_RADIUS)
                            .bg(c(p.primary_container))
                            .border(1.0, c(p.hairline))
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .children(|ui| {
                                ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                    ui.icon(IconName::Server)
                                        .size(14.0)
                                        .text_color(c(p.on_primary_container));
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.on_primary_container,
                                        "正在管理远程服务器技能库：技能检索与安全审计在本地完成，安装、分配与删除直接写入当前远程服务器。",
                                    )
                                    .w_fill();
                                });
                                if ui.button("切回本机").outline().clicked() {
                                    let _ = props.tx.send(Command::SelectWorkspaceScope(
                                        WorkspaceTarget::Local,
                                    ));
                                }
                            });
                    }

                    // Main tab body
                    let active_tab_now = self.active_tab(cap);
                    ui.column().fill().children(|ui| match active_tab_now {
                        MatrixPageTab::Assigned => {
                            self.render_app_grid(ui, props, &mut effects);
                        }
                        MatrixPageTab::Directory => {
                            self.render_skills_directory_tab(ui, props, &mut effects);
                        }
                    });
                }
            });

            // Unified 520px in-page floating detail inspector drawer (overlays page without squeezing)
            self.render_inspector_sheet(ui, props, &mut effects);
        });

        if trigger_mcp_refresh {
            self.mcp_directory.initialized = true;
            self.mcp_directory.start_search(ui, props, true, None);
        }

        if let Some(prefill) = open_paste_req {
            self.open_paste_sheet(ui, props, prefill);
        }

        // 520px Paste-Import / Manual-Add sheet
        self.render_paste_import_sheet(ui, props, &mut effects);

        // 520px MCP market sources slide-over drawer
        self.render_mcp_sources_sheet(ui, props, &mut effects);

        effects
    }
}
