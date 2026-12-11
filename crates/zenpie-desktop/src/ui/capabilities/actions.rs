//! 能力页核心状态读写、选择导航、抽屉开关与输入同步。

use std::collections::HashMap;
use std::time::Instant;

use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::{App, AppContext as _, Context, Entity, ScrollStrategy, Window};
use zenpie_decl::LoadMode;

use crate::matrix::{Capability, MatrixRow};
use crate::ui::components::StatusTone;
use crate::ui::state::{DesktopModel, DesktopStore, IntakeTab};
#[cfg(test)]
use crate::ui::state_capabilities::SearchEngineRowDraft;
use crate::ui::state_capabilities::build_five_engine_search_drafts;
use crate::ui::state_navigation::GLOBAL_RULES_CAPABILITY_ID;

use super::filters::{CapabilityFilter, CapabilityGroup};
use super::helpers::{
    capability_display_name, current_drawer_snapshot, filter_capability_rows, find_mcp_server,
    flatten_capability_items, grouped_capability_rows, is_row_assigned_to_any_managed,
    search_pool_display_label,
};
use super::{CapListItem, CapabilitiesView};

impl CapabilitiesView {
    /// 当前分类筛选。
    pub const fn filter(&self) -> CapabilityFilter {
        self.filter
    }

    /// 切换分类筛选。
    pub fn set_filter(&mut self, filter: CapabilityFilter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            cx.notify();
        }
    }

    /// 获取筛选输入框实体（便于测试或外部聚焦）。
    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search_input
    }

    /// 获取行内导入输入框实体（便于测试或外部聚焦）。
    pub fn intake_input(&self) -> &Entity<InputState> {
        &self.intake_input
    }

    /// 读取最近一次行内导入校验反馈（供测试断言）。
    pub fn intake_feedback(&self) -> Option<(&str, StatusTone)> {
        self.intake_feedback
            .as_ref()
            .map(|(msg, tone)| (msg.as_ref(), *tone))
    }

    /// 主动关闭行内导入反馈悬浮提示。
    pub fn clear_intake_feedback(&mut self, cx: &mut Context<Self>) {
        if self.intake_feedback.take().is_some() {
            cx.notify();
        }
    }

    /// 查询某项能力当前的有效加载方式（直接读取共享状态仓库真源）。
    pub fn effective_load_mode(&self, row: &MatrixRow) -> LoadMode {
        row.assignment.load_mode
    }

    /// 在抽屉 `cp-meta` 中切换指定能力的加载方式（`常驻` / `按需`），同步持久化至 `DesktopStore`。
    pub fn set_load_mode(&mut self, tool_id: &str, mode: LoadMode, cx: &mut Context<Self>) {
        let capability = self
            .store
            .read(cx)
            .model()
            .find_matrix_row_by_id(tool_id)
            .map_or(Capability::Mcp, |r| r.capability);
        self.store.update(cx, |s, cx| {
            s.set_capability_load_mode(capability, tool_id, mode, cx);
        });
        cx.notify();
    }

    /// 获取智能接入抽屉内多行粘贴输入框实体（供测试使用）。
    pub fn smart_paste_input(&self) -> &Entity<TextareaState> {
        &self.smart_paste_input
    }

    /// 获取远程 MCP 编辑名称输入框（供测试使用）。
    pub fn mcp_edit_label_input(&self) -> &Entity<InputState> {
        &self.mcp_edit_label
    }

    /// 获取远程 MCP 编辑地址输入框（供测试使用）。
    pub fn mcp_edit_url_input(&self) -> &Entity<InputState> {
        &self.mcp_edit_url
    }

    /// 获取远程 MCP 编辑请求头多行输入框（供测试使用）。
    pub fn mcp_edit_headers_input(&self) -> &Entity<TextareaState> {
        &self.mcp_edit_headers
    }

    /// 获取联网搜索配置草稿快照（供测试验证 5 引擎顺序与开关）。
    #[cfg(test)]
    pub(crate) fn search_drafts(&self) -> &[SearchEngineRowDraft] {
        &self.search_drafts
    }

    /// 获取指定搜索引擎的 URL 输入框实体（供测试验证）。
    pub fn search_url_input(&self, id: &str) -> Option<&Entity<InputState>> {
        self.search_url_inputs.get(id)
    }

    /// 获取指定搜索引擎的 API Key 输入框实体（供测试验证）。
    pub fn search_key_input(&self, id: &str) -> Option<&Entity<InputState>> {
        self.search_key_inputs.get(id)
    }

    /// 获取官方目录 / 技能路径输入框（供测试使用）。
    pub fn catalog_query_input(&self) -> &Entity<InputState> {
        &self.catalog_query_input
    }

    /// 触发指定 MCP 服务的连通性测试，并记录 1.4s `live` 褪色起点（由渲染帧驱动，无后台轮询计时器）。
    pub fn trigger_mcp_test(&mut self, server_id: &str, cx: &mut Context<Self>) {
        self.lit_started_at
            .insert(format!("mcp:{server_id}"), Instant::now());
        self.store
            .update(cx, |s, cx| s.test_mcp_server(server_id, cx));
        cx.notify();
    }

    /// 清除分类与关键词筛选。
    pub fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter = CapabilityFilter::All;
        self.search_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        cx.notify();
    }

    /// 计算当前筛选条件下的可见能力行列表（与虚拟列表渲染顺序严格一致：组内启用优先、按冻结快照保序）。
    pub fn visible_rows(&self, cx: &App) -> Vec<MatrixRow> {
        let query = self.search_input.read(cx).value();
        let model = self.store.read(cx).model();
        let filtered = filter_capability_rows(model, self.filter, query.as_ref());
        let mut groups = grouped_capability_rows(&filtered);
        let mut id_set: Vec<String> = groups
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|r| r.assignment.id.clone()))
            .collect();
        id_set.sort();
        let sig = (self.filter, query.trim().to_lowercase(), id_set);
        if self.frozen_sort_sig == sig && !self.frozen_row_order.is_empty() {
            let pos: HashMap<&str, usize> = self
                .frozen_row_order
                .iter()
                .enumerate()
                .map(|(ix, id)| (id.as_str(), ix))
                .collect();
            for (_, rows) in groups.iter_mut() {
                rows.sort_by(|a, b| {
                    let pa = pos
                        .get(a.assignment.id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX);
                    let pb = pos
                        .get(b.assignment.id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX);
                    pa.cmp(&pb)
                        .then_with(|| a.assignment.id.cmp(&b.assignment.id))
                });
            }
        } else {
            for (_, rows) in groups.iter_mut() {
                rows.sort_by(|a, b| {
                    let a_on = is_row_assigned_to_any_managed(model, a);
                    let b_on = is_row_assigned_to_any_managed(model, b);
                    b_on.cmp(&a_on)
                        .then_with(|| {
                            capability_display_name(a, model)
                                .to_lowercase()
                                .cmp(&capability_display_name(b, model).to_lowercase())
                        })
                        .then_with(|| a.assignment.id.cmp(&b.assignment.id))
                });
            }
        }
        groups.into_iter().flat_map(|(_, rows)| rows).collect()
    }

    /// 返回当前可见能力行的稳定 ID 顺序（与界面视觉渲染顺序完全一致，供 Shift 范围选择与方向键使用）。
    pub fn visible_ids(&self, cx: &App) -> Vec<String> {
        self.visible_rows(cx)
            .into_iter()
            .map(|row| row.assignment.id)
            .collect()
    }

    /// 使用方向键按当前显示顺序移动选择（仅移动选择，不主动打开抽屉），并自动滚动目标行入视野。
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> Option<String> {
        self.keyboard_nav_active = true;
        let query = self.search_input.read(cx).value();
        let groups = {
            let model = self.store.read(cx).model();
            let filtered = filter_capability_rows(model, self.filter, query.as_ref());
            let mut groups = grouped_capability_rows(&filtered);
            self.apply_frozen_sort_order(model, query.as_ref(), &mut groups);
            groups
        };
        let include_rules = self
            .filter
            .matches_global_rules(query.as_ref(), self.store.read(cx).model());
        let mut visible: Vec<String> = groups
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|r| r.assignment.id.clone()))
            .collect();
        if include_rules {
            visible.push(GLOBAL_RULES_CAPABILITY_ID.to_string());
        }
        let moved = self
            .store
            .update(cx, |s, cx| s.move_selection(delta, &visible, cx));
        if let Some(ref target_id) = moved {
            let mut flat = flatten_capability_items(&groups);
            if include_rules {
                flat.push(CapListItem::GroupHeader {
                    group: CapabilityGroup::Rules,
                    count: 1,
                });
                flat.push(CapListItem::GlobalRules);
            }
            if let Some(ix) = flat.iter().position(|item| match item {
                CapListItem::Row(row) => row.assignment.id == *target_id,
                CapListItem::GlobalRules => target_id == GLOBAL_RULES_CAPABILITY_ID,
                _ => false,
            }) {
                self.list_scroll_handle
                    .scroll_to_item(ix, ScrollStrategy::Top);
            }
        }
        moved
    }

    /// 打开能力详情 / 批量抽屉（回车触发）。
    pub fn open_drawer(&mut self, cx: &mut Context<Self>) {
        self.store
            .update(cx, |s, cx| s.open_capabilities_drawer(cx));
    }

    /// 按 `Topmost First` 响应 `Esc`（优先解除二次确认，否则关闭抽屉并归还焦点）。
    pub fn close_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handled = self.store.update(cx, |s, cx| s.handle_escape(cx));
        if handled {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// 直接关闭当前打开的右侧抽屉（智能接入 / 联网搜索配置 / 能力详情）并归还焦点。
    pub fn close_drawer_direct(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (intake_open, search_open, cap_open) = {
            let model = self.store.read(cx).model();
            (
                model.intake_drawer().is_some(),
                model.is_search_drawer_open(),
                model.capabilities_drawer_open,
            )
        };
        if intake_open {
            self.store.update(cx, |s, cx| s.close_intake_drawer(cx));
            window.focus(&self.focus_handle, cx);
        } else if search_open {
            self.store.update(cx, |s, cx| s.close_search_drawer(cx));
            window.focus(&self.focus_handle, cx);
        } else if cap_open {
            self.store
                .update(cx, |s, cx| s.close_capabilities_drawer(cx));
            window.focus(&self.focus_handle, cx);
        }
    }

    /// 计算指定事件键当前的 1.4s 褪色强度（`1.0` 刚亮起 → `0.0` 褪回中性色）。
    pub fn event_lit_intensity_for(&self, model: &DesktopModel, key: &str) -> f32 {
        if !model.is_demo() {
            return model.event_lit_intensity(key, model.now_ms());
        }
        let base_now = model.now_ms();
        let effective_now = self.lit_started_at.get(key).map_or(base_now, |started| {
            base_now.saturating_add(started.elapsed().as_millis() as u64)
        });
        model.event_lit_intensity(key, effective_now)
    }

    pub(super) fn sync_from_store(&mut self, store: &Entity<DesktopStore>, cx: &mut Context<Self>) {
        let (snapshot, search_open, selected_ids) = {
            let model = store.read(cx).model();
            (
                current_drawer_snapshot(model),
                model.is_search_drawer_open(),
                model.capabilities_selected_ids.clone(),
            )
        };
        if snapshot.is_some() {
            self.last_drawer_snapshot = snapshot;
        }
        if !search_open {
            self.search_drawer_seeded = false;
            self.expanded_search_engine_id = None;
        }
        if self.last_batch_selection_sig != selected_ids {
            self.last_batch_selection_sig = selected_ids;
            self.batch_skipped_expanded = false;
        }
        self.sync_lit_events(store, cx);
    }

    pub(super) fn sync_drawer_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 1. 远程 MCP 单选编辑表单同步（仅在切换服务 ID 时重置输入内容，不打断用户输入）
        let selected_mcp = {
            let model = self.store.read(cx).model();
            if model.capabilities_drawer_open && model.capabilities_selected_ids.len() == 1 {
                find_mcp_server(model, &model.capabilities_selected_ids[0]).cloned()
            } else {
                None
            }
        };
        match selected_mcp {
            Some(server) => {
                if self.editing_mcp_server_id.as_deref() != Some(server.id.as_str()) {
                    self.editing_mcp_server_id = Some(server.id.clone());
                    self.mcp_edit_error = None;
                    self.mcp_edit_label.update(cx, |inp, cx| {
                        inp.set_value(server.label.clone(), window, cx);
                    });
                    self.mcp_edit_url.update(cx, |inp, cx| {
                        inp.set_value(server.url.clone(), window, cx);
                    });
                    self.mcp_edit_headers.update(cx, |ta, cx| {
                        ta.set_value("", window, cx);
                    });
                }
            }
            None => {
                self.editing_mcp_server_id = None;
            }
        }

        // 2. 5 引擎内置联网搜索配置抽屉草稿同步
        let search_open = self.store.read(cx).model().is_search_drawer_open();
        if search_open && !self.search_drawer_seeded {
            let search_cfg = self.store.read(cx).model().mcp_search().clone();
            self.search_drafts = build_five_engine_search_drafts(&search_cfg);
            self.search_form_error = None;
            for row in &self.search_drafts {
                let id = row.source.id.clone();
                let base_url = row.source.base_url.clone();
                let url_placeholder = if row.source.kind == "searxng" {
                    "必填：https://searx.example.com".to_string()
                } else {
                    format!("默认：{}", row.source.base_url)
                };
                let url_entity = self
                    .search_url_inputs
                    .entry(id.clone())
                    .or_insert_with(|| {
                        cx.new(|cx| InputState::new(window, cx).placeholder(url_placeholder))
                    })
                    .clone();
                url_entity.update(cx, |inp, cx| {
                    inp.set_value(base_url, window, cx);
                });

                let pool_label = search_pool_display_label(row.display_name);
                let key_placeholder = if row.allows_anonymous {
                    format!("可选 API Key（写入{pool_label}）")
                } else {
                    format!("输入 API Key（写入{pool_label}）")
                };
                let key_entity = self
                    .search_key_inputs
                    .entry(id)
                    .or_insert_with(|| {
                        cx.new(|cx| InputState::new(window, cx).placeholder(key_placeholder))
                    })
                    .clone();
                key_entity.update(cx, |inp, cx| {
                    inp.set_value("", window, cx);
                });
            }
            self.search_drawer_seeded = true;
        }

        // 3. 智能入库 / 官方目录抽屉输入状态同步
        let intake_snap = self.store.read(cx).model().intake_drawer().cloned();
        if let Some(draft) = intake_snap {
            // 手动 URL 单条表单
            if draft.tab == IntakeTab::Smart && draft.parsed_mcp_batch.len() == 1 {
                let req = &draft.parsed_mcp_batch[0];
                if self.manual_mcp_seeded_url.as_deref() != Some(req.url.as_str()) {
                    self.manual_mcp_seeded_url = Some(req.url.clone());
                    self.manual_mcp_label.update(cx, |inp, cx| {
                        inp.set_value(req.label.clone(), window, cx);
                    });
                    self.manual_mcp_url.update(cx, |inp, cx| {
                        inp.set_value(req.url.clone(), window, cx);
                    });
                    self.manual_mcp_headers.update(cx, |ta, cx| {
                        ta.set_value("", window, cx);
                    });
                }
            } else {
                self.manual_mcp_seeded_url = None;
            }

            // 官方 MCP 注册表审阅动态 Header 输入框
            if let Some(ref preview) = draft.mcp_preview {
                let key = format!("{}@{}", preview.listing.name, preview.listing.version);
                if self.registry_preview_key.as_deref() != Some(key.as_str()) {
                    self.registry_preview_key = Some(key);
                    self.registry_endpoint_ix = 0;
                    self.registry_header_inputs.clear();
                    for ep in &preview.endpoints {
                        for field in &ep.headers {
                            self.registry_header_inputs
                                .entry(field.name.clone())
                                .or_insert_with(|| {
                                    let ph = if field.description.is_empty() {
                                        format!("输入 {}", field.name)
                                    } else {
                                        field.description.clone()
                                    };
                                    cx.new(|cx| InputState::new(window, cx).placeholder(ph))
                                });
                        }
                    }
                }
            } else {
                self.registry_preview_key = None;
            }
        } else {
            self.manual_mcp_seeded_url = None;
            self.registry_preview_key = None;
        }

        // 4. 跨 Agent 全局规则（AGENTS.md）抽屉编辑器同步
        let rules_drawer_open = {
            let model = self.store.read(cx).model();
            model.capabilities_drawer_open
                && model.capabilities_selected_ids.len() == 1
                && model.capabilities_selected_ids[0] == GLOBAL_RULES_CAPABILITY_ID
        };
        if rules_drawer_open {
            let content = self.store.read(cx).model().global_rules().content.clone();
            if !self.global_rules_editor_seeded || self.global_rules_last_synced != content {
                self.global_rules_editor.update(cx, |ta, cx| {
                    ta.set_value(content.clone(), window, cx);
                });
                self.global_rules_last_synced = content;
                self.global_rules_editor_seeded = true;
            }
        } else {
            self.global_rules_editor_seeded = false;
        }
    }

    pub(super) fn sync_lit_events(&mut self, store: &Entity<DesktopStore>, cx: &mut Context<Self>) {
        let lit_keys: Vec<String> = {
            let model = store.read(cx).model();
            let now_ms = model.now_ms();
            model
                .mcp_servers()
                .iter()
                .map(|s| format!("mcp:{}", s.id))
                .filter(|k| model.is_event_lit(k, now_ms))
                .collect()
        };

        let now_instant = Instant::now();
        for key in lit_keys {
            self.lit_started_at.entry(key).or_insert(now_instant);
        }
    }

    pub(super) fn has_any_active_lit(&self, cx: &App) -> bool {
        let model = self.store.read(cx).model();
        model
            .mcp_servers()
            .iter()
            .any(|s| self.event_lit_intensity_for(model, &format!("mcp:{}", s.id)) > 0.0)
    }

    pub(super) fn prune_finished_lit(&mut self, cx: &App) {
        if self.lit_started_at.is_empty() {
            return;
        }
        let model = self.store.read(cx).model();
        let now_ms = model.now_ms();
        if model.is_demo() {
            // 演示模式下模型时钟静止：保留已褪完的本地起始时间戳以维持 0.0，仅清理已移除的服务键
            self.lit_started_at
                .retain(|key, _| model.is_event_lit(key, now_ms));
        } else {
            self.lit_started_at
                .retain(|key, _| model.event_lit_intensity(key, now_ms) > 0.0);
        }
    }
}
