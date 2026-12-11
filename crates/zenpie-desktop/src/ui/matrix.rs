//! `MCP 服务` 与 `技能库` 工作台顶层容器：
//! - 顶部弹簧分段切换（`已添加与分配 (N)` | `发现黄页`）+ 右侧 `+ 手动添加 / 粘贴导入`
//! - `ShellView::live_matrix` 路由与缺失核心组件引导位于 `ui/matrix/shell_entry.rs`
//! - `zenpie-decl 1.1` 第三方扩展能力通用视图位于 `ui/matrix/third_party.rs`

mod app_grid;
mod external_skills;
mod grid_rows;
mod inspector;
mod inspector_search;
mod mcp_directory;
mod mcp_guided_sheet;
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
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::AnyWindowHandle;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{Icon, IconName};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{McpServerInfo, McpServerTestResult, PeerInfo, PoolStatus};

use self::skill_meta::*;
pub(super) use self::third_party::ThirdPartyPendingAction;
use super::components::{c, text};
use super::hub_drawer::{DrawerConfig, SelectExistingCallback};
use super::motion::{
    ModalSheetSpec, SlideOverDrawerSpec, presence_modal_sheet, presence_slide_over_drawer,
    themed_segmented_tab_bar,
};
use super::state::row_key;
use super::*;
use crate::matrix::{Capability, MatrixFilter, MatrixRow};
use crate::session::{Command, WorkspaceTarget};

/// 页内顶部主切换页签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum MatrixPageTab {
    /// 已添加与分配（全宽二维 AI 工具激活矩阵）。
    #[default]
    Assigned,
    /// 发现黄页（页内可浏览 MCP / 技能目录卡片网格）。
    Directory,
}

/// 窗口作用域的搜索与矩阵子视图容器（挂在 `ShellView.matrix_search`，随托盘隐藏自动释放）。
#[derive(Default)]
pub(super) struct MatrixSearchStore {
    pub(super) mcp_query: String,
    pub(super) skills_query: String,
    pub(super) workbench: Option<Entity<MatrixWorkbenchView>>,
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
    pub(super) hide_accounts: bool,
    pub(super) workspace_is_local: bool,
    pub(super) capability: Capability,
    pub(super) plugin_id: String,
    pub(super) tx: UnboundedSender<Command>,
    pub(super) rows: Vec<MatrixRow>,
    pub(super) agent_columns: Vec<AgentColumnSpec>,
    pub(super) raw_agents: Vec<String>,
    pub(super) mcp_servers: Vec<McpServerInfo>,
    pub(super) mcp_settings: serde_json::Value,
    pub(super) mcp_test_results: BTreeMap<String, McpServerTestResult>,
    pub(super) keypools: Vec<PoolStatus>,
    pub(super) peers: Vec<PeerInfo>,
    pub(super) skills_checked: BTreeSet<String>,
    pub(super) external_skills: Vec<zenpie_agent::ExternalSkill>,
    pub(super) external_skills_loading: bool,
    pub(super) current_entry_id: Option<String>,
    pub(super) live_status: Status,
    pub(super) live_message: Option<String>,
}

impl PartialEq for WorkbenchProps {
    fn eq(&self, other: &Self) -> bool {
        self.palette == other.palette
            && self.reduce_motion == other.reduce_motion
            && self.hide_accounts == other.hide_accounts
            && self.workspace_is_local == other.workspace_is_local
            && self.capability == other.capability
            && self.plugin_id == other.plugin_id
            && self.rows == other.rows
            && self.agent_columns == other.agent_columns
            && self.raw_agents == other.raw_agents
            && self.mcp_servers == other.mcp_servers
            && self.mcp_settings == other.mcp_settings
            && self.mcp_test_results == other.mcp_test_results
            && self.keypools == other.keypools
            && self.peers == other.peers
            && self.skills_checked == other.skills_checked
            && self.external_skills == other.external_skills
            && self.external_skills_loading == other.external_skills_loading
            && self.current_entry_id == other.current_entry_id
            && self.live_status == other.live_status
            && self.live_message == other.live_message
    }
}

#[derive(Clone)]
pub(super) struct InFlightCell {
    pub(super) seq: u64,
    pub(super) expected_rows: Vec<MatrixRow>,
    pub(super) dim_visible: bool,
}

#[derive(Clone)]
pub(super) struct FailedCellToggle {
    pub(super) retry_rows: Vec<MatrixRow>,
    pub(super) reason: String,
}

struct WindowBoundInput {
    handle: AnyWindowHandle,
    input: Entity<InputState>,
    _sub: Subscription,
}

pub(super) struct MatrixWorkbenchView {
    pub(super) shell: WeakEntity<ShellView>,
    pub(super) props: Option<WorkbenchProps>,
    pub(super) mcp_tab: MatrixPageTab,
    pub(super) skills_tab: MatrixPageTab,
    pub(super) mcp_filter: MatrixFilter,
    pub(super) skills_filter: MatrixFilter,
    mcp_search: Option<WindowBoundInput>,
    skills_search: Option<WindowBoundInput>,
    pub(super) mcp_query: String,
    pub(super) skills_query: String,
    pub(super) hovered_col: Option<String>,
    pub(super) bulk_popover_col: Option<String>,
    pub(super) status_hint: Option<String>,
    pub(super) in_flight_cells: BTreeMap<(String, String), InFlightCell>,
    pub(super) failed_cells: BTreeMap<(String, String), FailedCellToggle>,
    next_seq: u64,
    pub(super) inspected_entry_id: Option<String>,
    pub(super) last_inspected_entry_id: Option<String>,
    pub(super) pending_delete_mcp: Option<String>,
    pub(super) pending_delete_skill: Option<String>,
    pub(super) skill_md_page: usize,
    pub(super) external_skills_collapsed: bool,
    pub(super) paste_sheet_open: bool,
    paste_sheet_prefill: Option<String>,
    paste_sheet: Option<Entity<paste_import::PasteImportView>>,
    mcp_directory: Option<Entity<mcp_directory::McpDirectoryView>>,
    skills_directory: Option<Entity<skills_directory::SkillsDirectoryView>>,
}

impl MatrixWorkbenchView {
    pub(super) fn new(
        shell: WeakEntity<ShellView>,
        mcp_query: String,
        skills_query: String,
    ) -> Self {
        Self {
            shell,
            props: None,
            mcp_tab: MatrixPageTab::Assigned,
            skills_tab: MatrixPageTab::Assigned,
            mcp_filter: MatrixFilter::All,
            skills_filter: MatrixFilter::All,
            mcp_search: None,
            skills_search: None,
            mcp_query,
            skills_query,
            hovered_col: None,
            bulk_popover_col: None,
            status_hint: None,
            in_flight_cells: BTreeMap::new(),
            failed_cells: BTreeMap::new(),
            next_seq: 1,
            inspected_entry_id: None,
            last_inspected_entry_id: None,
            pending_delete_mcp: None,
            pending_delete_skill: None,
            skill_md_page: 0,
            external_skills_collapsed: false,
            paste_sheet_open: false,
            paste_sheet_prefill: None,
            paste_sheet: None,
            mcp_directory: None,
            skills_directory: None,
        }
    }

    pub(super) fn sync(&mut self, next: WorkbenchProps, cx: &mut Context<Self>) {
        let cap_changed = self
            .props
            .as_ref()
            .is_some_and(|prev| prev.capability != next.capability);
        if cap_changed {
            self.bulk_popover_col = None;
            self.hovered_col = None;
            self.inspected_entry_id = None;
            self.last_inspected_entry_id = None;
            self.pending_delete_mcp = None;
            self.pending_delete_skill = None;
            self.paste_sheet_open = false;
            self.paste_sheet_prefill = None;
            self.paste_sheet = None;
        }
        if self.props.as_ref() == Some(&next) {
            return;
        }

        let mut resolved_keys = Vec::new();
        for (key, inflight) in &self.in_flight_cells {
            let all_landed = inflight.expected_rows.iter().all(|exp| {
                next.rows
                    .iter()
                    .any(|r| r.plugin_id == exp.plugin_id && r.assignment == exp.assignment)
            });
            if all_landed {
                resolved_keys.push((key.clone(), None));
            } else if next.live_status == Status::Error {
                let err_msg = next
                    .live_message
                    .clone()
                    .unwrap_or_else(|| "同步失败，点击重试".into());
                resolved_keys.push((key.clone(), Some((inflight.expected_rows.clone(), err_msg))));
            }
        }
        for (k, err_opt) in resolved_keys {
            self.in_flight_cells.remove(&k);
            if let Some((retry_rows, reason)) = err_opt {
                self.failed_cells
                    .insert(k, FailedCellToggle { retry_rows, reason });
            }
        }

        self.props = Some(next);
        cx.notify();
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

    pub(super) fn active_query(&self, cap: Capability) -> &str {
        match cap {
            Capability::Mcp => &self.mcp_query,
            Capability::Skills => &self.skills_query,
        }
    }

    pub(super) fn ensure_search_input(
        &mut self,
        cap: Capability,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let wh = window.window_handle();
        let slot = match cap {
            Capability::Mcp => &mut self.mcp_search,
            Capability::Skills => &mut self.skills_search,
        };
        if let Some(existing) = slot
            && existing.handle == wh
        {
            return existing.input.clone();
        }

        let placeholder = match cap {
            Capability::Mcp => "搜索已添加的 MCP 服务、地址或远程服务器…",
            Capability::Skills => "搜索已添加的技能名称、路径或来源…",
        };
        let initial = match cap {
            Capability::Mcp => self.mcp_query.clone(),
            Capability::Skills => self.skills_query.clone(),
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(initial)
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let val = state.read(cx).value().to_string();
                    match cap {
                        Capability::Mcp => this.mcp_query = val.clone(),
                        Capability::Skills => this.skills_query = val.clone(),
                    }
                    let _ = this.shell.update(cx, |shell, _| {
                        let mut store = shell.matrix_search.borrow_mut();
                        match cap {
                            Capability::Mcp => store.mcp_query = val,
                            Capability::Skills => store.skills_query = val,
                        }
                    });
                    cx.notify();
                }
            },
        );
        let handle_input = input.clone();
        *slot = Some(WindowBoundInput {
            handle: wh,
            input,
            _sub: sub,
        });
        handle_input
    }

    pub(super) fn clear_search_input(
        &mut self,
        cap: Capability,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match cap {
            Capability::Mcp => {
                self.mcp_query.clear();
                if let Some(s) = &self.mcp_search {
                    s.input.update(cx, |st, cx| st.set_value("", window, cx));
                }
            }
            Capability::Skills => {
                self.skills_query.clear();
                if let Some(s) = &self.skills_search {
                    s.input.update(cx, |st, cx| st.set_value("", window, cx));
                }
            }
        }
        let _ = self.shell.update(cx, |shell, _| {
            let mut store = shell.matrix_search.borrow_mut();
            match cap {
                Capability::Mcp => store.mcp_query.clear(),
                Capability::Skills => store.skills_query.clear(),
            }
        });
        cx.notify();
    }

    pub(super) fn open_inspector(&mut self, entry_id: String, cx: &mut Context<Self>) {
        self.last_inspected_entry_id = Some(entry_id.clone());
        self.inspected_entry_id = Some(entry_id);
        self.pending_delete_mcp = None;
        self.pending_delete_skill = None;
        self.skill_md_page = 0;
        self.bulk_popover_col = None;
        cx.notify();
    }

    pub(super) fn open_paste_sheet(&mut self, prefill: Option<String>, cx: &mut Context<Self>) {
        self.paste_sheet_prefill = prefill;
        self.paste_sheet_open = true;
        self.paste_sheet = None;
        self.bulk_popover_col = None;
        cx.notify();
    }

    pub(super) fn jump_to_assigned_entry(
        &mut self,
        cap: Capability,
        entry_id: String,
        cx: &mut Context<Self>,
    ) {
        self.set_active_tab(cap, MatrixPageTab::Assigned);
        self.paste_sheet_open = false;
        self.open_inspector(entry_id, cx);
    }

    pub(super) fn dispatch_row_mutation(
        &mut self,
        cell_key: Option<(String, String)>,
        batch: Vec<MatrixRow>,
        cx: &mut Context<Self>,
    ) {
        if batch.is_empty() {
            return;
        }
        let Some(props) = &mut self.props else {
            return;
        };

        for updated in &batch {
            if let Some(existing) = props.rows.iter_mut().find(|r| {
                r.plugin_id == updated.plugin_id && r.assignment.id == updated.assignment.id
            }) {
                *existing = updated.clone();
            }
        }
        let batch_for_shell = batch.clone();
        let _ = self.shell.update(cx, |shell, _| {
            if let Some(live) = &mut shell.live {
                for updated in &batch_for_shell {
                    live.selected
                        .insert(updated.plugin_id.clone(), updated.assignment.id.clone());
                    live.edit(&updated.plugin_id, |draft| {
                        *draft = updated.clone();
                    });
                    live.drafts.remove(&row_key(updated));
                    if let Some(saved) = live
                        .rows
                        .iter_mut()
                        .find(|r| row_key(r) == row_key(updated))
                    {
                        *saved = updated.clone();
                    }
                }
            }
        });

        let send_ok = if batch.len() == 1 {
            props.tx.send(Command::SaveMatrix(batch[0].clone())).is_ok()
        } else {
            props
                .tx
                .send(Command::SaveMatrixBatch(batch.clone()))
                .is_ok()
        };

        if let Some(key) = cell_key {
            self.failed_cells.remove(&key);
            if !send_ok {
                self.failed_cells.insert(
                    key,
                    FailedCellToggle {
                        retry_rows: batch,
                        reason: "本地服务连接已断开，点击重试".into(),
                    },
                );
                self.status_hint = Some("本地服务连接已断开，点击 ⚠ 单元格可重试保存".into());
                cx.notify();
                return;
            }

            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            self.in_flight_cells.insert(
                key.clone(),
                InFlightCell {
                    seq,
                    expected_rows: batch,
                    dim_visible: false,
                },
            );
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(entry) = this.in_flight_cells.get_mut(&key)
                        && entry.seq == seq
                        && !entry.dim_visible
                    {
                        entry.dim_visible = true;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn ensure_mcp_directory(
        &mut self,
        props: &WorkbenchProps,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<mcp_directory::McpDirectoryView> {
        let wb_weak = cx.entity().downgrade();
        let entity = if let Some(existing) = &self.mcp_directory {
            existing.clone()
        } else {
            let created = cx.new(|cx| {
                mcp_directory::McpDirectoryView::new(props.clone(), wb_weak.clone(), window, cx)
            });
            self.mcp_directory = Some(created.clone());
            created
        };
        entity.update(cx, |v, cx| v.sync(props.clone(), cx));
        entity
    }

    fn ensure_skills_directory(
        &mut self,
        props: &WorkbenchProps,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<skills_directory::SkillsDirectoryView> {
        let wb_weak = cx.entity().downgrade();
        let entity = if let Some(existing) = &self.skills_directory {
            existing.clone()
        } else {
            let created = cx.new(|cx| {
                skills_directory::SkillsDirectoryView::new(
                    props.clone(),
                    wb_weak.clone(),
                    window,
                    cx,
                )
            });
            self.skills_directory = Some(created.clone());
            created
        };
        entity.update(cx, |v, cx| v.sync(props.clone(), cx));
        entity
    }

    fn build_paste_sheet_card(
        &mut self,
        props: &WorkbenchProps,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let wb_weak = cx.entity().downgrade();
        let prefill = self.paste_sheet_prefill.take();
        let entity = if let Some(existing) = &self.paste_sheet {
            existing.clone()
        } else {
            let on_select_existing: Option<SelectExistingCallback> = Some(Rc::new({
                let wb_jump = wb_weak.clone();
                let cap = props.capability;
                move |server_id: String, _window: &mut Window, cx: &mut App| {
                    let _ = wb_jump.update(cx, |wb, cx| {
                        wb.jump_to_assigned_entry(cap, server_id, cx);
                    });
                }
            }));
            let cfg = DrawerConfig {
                capability: props.capability,
                plugin: props.plugin_id.clone(),
                tx: props.tx.clone(),
                agents: props
                    .agent_columns
                    .iter()
                    .filter(|c| !c.stale_uninstalled)
                    .map(|c| c.id.clone())
                    .collect(),
                existing_mcp: props.mcp_servers.clone(),
                on_select_existing,
                reduce_motion: props.reduce_motion,
            };
            let created = cx.new(|cx| {
                paste_import::PasteImportView::new(cfg, prefill, Some(wb_weak), window, cx)
            });
            self.paste_sheet = Some(created.clone());
            created
        };
        entity.update(cx, |v, cx| {
            v.sync_context(props.palette, props.mcp_servers.clone(), cx);
        });
        paste_import::wrap_modal_card(&props.palette, entity, cx)
    }
}

impl Render for MatrixWorkbenchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(props) = self.props.clone() else {
            return div().size_full().into_any_element();
        };
        let p = props.palette;
        let cap = props.capability;
        let active_tab = self.active_tab(cap);
        let row_refs: Vec<&MatrixRow> = props.rows.iter().collect();
        let entry_count = visible_matrix_entry_count(Some(cap), &row_refs);

        let view_weak_tabs = cx.entity().downgrade();
        let top_tabs = themed_segmented_tab_bar(
            SharedString::from(format!("matrix-top-tabs-{}", cap.slot())),
            [
                format!("已添加与分配 ({entry_count})"),
                "发现黄页".to_string(),
            ],
            usize::from(active_tab == MatrixPageTab::Directory),
            false,
            &p,
            move |idx, _, cx| {
                let next_tab = if *idx == 1 {
                    MatrixPageTab::Directory
                } else {
                    MatrixPageTab::Assigned
                };
                let _ = view_weak_tabs.update(cx, |this, cx| {
                    this.set_active_tab(cap, next_tab);
                    cx.notify();
                });
            },
        );

        let top_header = div()
            .w_full()
            .flex_shrink_0()
            .px(px(24.))
            .py(px(14.))
            .border_b_1()
            .border_color(c(p.hairline))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(text(type_scale::H1, p.text_primary, cap.page_title()))
                    .child(
                        div()
                            .debug_selector({
                                let slot = cap.slot();
                                move || format!("matrix-top-switch-{slot}")
                            })
                            .child(top_tabs),
                    ),
            )
            .child(
                div().flex_none().flex().items_center().gap(px(8.)).child(
                    div()
                        .debug_selector(|| "matrix-open-paste-import".to_string())
                        .child(
                            Button::new("matrix-open-paste-btn")
                                .label("+ 手动添加 / 粘贴导入")
                                .primary()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_paste_sheet(None, cx);
                                })),
                        ),
                ),
            );

        let remote_skills_banner = (cap == Capability::Skills && !props.workspace_is_local).then(
            || {
                let tx_local = props.tx.clone();
                div()
                    .mx(px(24.))
                    .mt(px(12.))
                    .px(px(14.))
                    .py(px(9.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.primary_container))
                    .border_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Icon::new(IconName::Network)
                                    .size(px(14.))
                                    .text_color(c(p.on_primary_container)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.on_primary_container,
                                "正在管理远程服务器技能库：技能检索与安全审计在本地完成，安装、分配与删除直接写入当前远程服务器。",
                            )),
                    )
                    .child(
                        Button::new("skills-switch-back-local")
                            .label("切回本机")
                            .outline()
                            .compact()
                            .on_click(move |_, _, _| {
                                let _ = tx_local
                                    .send(Command::SelectWorkspaceScope(WorkspaceTarget::Local));
                            }),
                    )
            },
        );

        let body: AnyElement = match (cap, active_tab) {
            (_, MatrixPageTab::Assigned) => self.render_app_grid(&props, window, cx),
            (Capability::Mcp, MatrixPageTab::Directory) => {
                let dir = self.ensure_mcp_directory(&props, window, cx);
                dir.into_any_element()
            }
            (Capability::Skills, MatrixPageTab::Directory) => {
                let dir = self.ensure_skills_directory(&props, window, cx);
                dir.into_any_element()
            }
        };

        let inspector_overlay = presence_slide_over_drawer(
            SlideOverDrawerSpec {
                presence_id: "matrix-detail-inspector",
                backdrop_id: "matrix-inspector-backdrop",
                is_open: self.inspected_entry_id.is_some(),
                width_px: 480.0,
                palette: &p,
            },
            window,
            cx,
            |this, _, _, cx| {
                this.inspected_entry_id = None;
                this.pending_delete_mcp = None;
                this.pending_delete_skill = None;
                cx.notify();
            },
            |window, cx| self.build_inspector_panel(&props, window, cx),
        );

        let paste_overlay = presence_modal_sheet(
            ModalSheetSpec {
                presence_id: "matrix-paste-import-sheet",
                backdrop_id: "matrix-paste-import-backdrop",
                is_open: self.paste_sheet_open,
                top_pad: 42.0,
                palette: &p,
            },
            window,
            cx,
            |this, _, _, cx| {
                this.paste_sheet_open = false;
                cx.notify();
            },
            |window, cx| self.build_paste_sheet_card(&props, window, cx),
        );

        div()
            .id("matrix-workbench-root")
            .debug_selector(|| "matrix-workbench-root".to_string())
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(top_header)
            .when_some(remote_skills_banner, |d, b| d.child(b))
            .child(div().flex_1().min_h_0().w_full().child(body))
            .when_some(inspector_overlay, |d, el| d.child(el))
            .when_some(paste_overlay, |d, el| d.child(el))
            .into_any_element()
    }
}
