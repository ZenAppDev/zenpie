//! ZenPie 能力页视图（`CapabilitiesView`）。
//!
//! 严格对齐 `DESIGN.md` 与 `PRODUCT.md`：
//! - 86px 实材质 `PageHead`：分子 24px Geist Pixel Square 读数 + 11px `ink-3` 分母/单位（`/ N 已启用`），
//!   两组键值（`接管的 Agent X / Y`、`待写入 N 处`），右侧 4 档无计数下划线分段（`全部` / `MCP` / `联网搜索` / `Skills`）
//!   与紧凑 24px `FilterInput`；
//! - 页头正下方 44px `bench` 底无边框行内导入条（统一单条底部 `line` 发丝线 + `添加服务` 小按钮；反馈通过非挤动悬浮药丸呈递）；
//! - 虚拟化分组列表（`v_virtual_list` + `Scrollbar::vertical`，`MCP` / `联网搜索` / `Skills`）：32px 分组头 + 56px `ListRow`，
//!   左侧采用 LobeHub / Simple Icons 单色 SVG 图标，副标题展示真实命令 / URL / 紧凑相对技能路径，
//!   名称右侧为无框单色 SVG `AgentStrip`（抽屉打开时仍可见），行尾右对齐 `常驻` / `按需` 与紧凑延迟读数；
//! - 原生桌面多选：单击、`⌘+单击`、`Shift+单击`、方向键 `↑↓`、`Enter` 开抽屉、`Esc` 或点击列表下方兄弟空白区关抽屉；
//! - 468px 右侧动画 `DetailDrawer`（由 `gpui_kit::base::Presence` 驱动可打断进出场，静止零后台计时器，无遮罩列表保持可点）：
//!   - 单选态：顶部横向 3 列 `cp-meta`（24px 等高对齐：类型 | 延迟 + 测试连通 | 加载方式 `常驻`/`按需` 切换）、可点击 36px Agent 行
//!     （无框单色 SVG + 预留 6×6px 透明状态槽 + 悬停显现 `分配`/`移除`）、独立 `写入位置`（智能中部截断路径/尾键 + 固定 76px `已写入`/`预览变更` 槽位）、
//!     内凹 `bench` 底栏固定宽度二次确认 `移除服务`（未武装为幽灵按钮，武装后切换 `err-soft`）；
//!   - 多选批量态（`Interaction Convention #2` 绝不预选）：副标题以顿号列出实际选中工具名、可点击 36px Agent 行
//!     （无框单色 SVG + 等宽 `2 / 4` + 悬停显现 `全部分配`/`全部移除`），明确列出全部跳过原因。

use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::base::{Presence, Transition};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{VirtualListScrollHandle, v_flex, v_virtual_list};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyBinding, ParentElement as _, Pixels, Render, ScrollStrategy, SharedString,
    Size, StatefulInteractiveElement as _, Styled, Subscription, Window, actions, div, px, size,
};

use crate::matrix::MatrixRow;
use crate::theme::zp_tokens;
use crate::tokens::px_to_rems;
use crate::ui::components::StatusTone;
use crate::ui::shell::NavTab;
use crate::ui::state::DesktopStore;
use crate::ui::state_capabilities::SearchEngineRowDraft;
use crate::ui::state_navigation::GLOBAL_RULES_CAPABILITY_ID;

mod actions;
mod batch_drawer;
mod detail_drawer;
mod detail_drawer_sections;
mod filters;
mod helpers;
mod intake_actions;
mod intake_catalog;
mod intake_drawer;
mod list_row;
mod search_sources;
mod toolbar;

#[cfg(test)]
mod tests_core;
#[cfg(test)]
mod tests_drawers;

pub use filters::{CapabilityFilter, CapabilityGroup};
#[cfg(test)]
pub(crate) use helpers::search_pool_display_label;
pub use helpers::{
    agent_write_location, capability_assigned_counts, capability_group, capability_row_subtitle,
    compact_skill_path, filter_capability_rows, grouped_capability_rows,
    is_row_assigned_to_any_managed, is_search_capability, smart_truncate_key_path,
};

use helpers::{current_drawer_snapshot, flatten_capability_items, responsive_agent_strip_cap};

const CAPABILITIES_KEY_CONTEXT: &str = "ZenPieCapabilities";
const GROUP_HEADER_HEIGHT_PX: f32 = 32.0;
const LIST_BLANK_TAIL_HEIGHT_PX: f32 = 8.0;
const BATCH_SKIPPED_PREVIEW_CAP: usize = 50;

const SMART_PASTE_TEMPLATE_MCP_JSON: &str = "{\n  \"mcpServers\": {\n    \"my-server\": {\n      \"url\": \"https://mcp.example.com/mcp\"\n    }\n  }\n}";
const SMART_PASTE_TEMPLATE_MCP_URL: &str = "https://mcp.example.com/mcp";
const SMART_PASTE_TEMPLATE_GITHUB_SKILL: &str = "ZenAppDev/zenpie-skills";
const SMART_PASTE_TEMPLATE_LOCAL_SKILL: &str = "~/skills/my-skill";

actions!(
    zenpie_capabilities,
    [
        SelectNextCapability,
        SelectPrevCapability,
        OpenCapabilityDrawer,
        CloseCapabilityDrawer,
    ]
);

/// 注册能力页快捷键（方向键移动选择、回车打开抽屉、Esc 关闭最上层）。
pub fn bind_capabilities_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("down", SelectNextCapability, Some(CAPABILITIES_KEY_CONTEXT)),
        KeyBinding::new("up", SelectPrevCapability, Some(CAPABILITIES_KEY_CONTEXT)),
        KeyBinding::new(
            "enter",
            OpenCapabilityDrawer,
            Some(CAPABILITIES_KEY_CONTEXT),
        ),
        KeyBinding::new(
            "escape",
            CloseCapabilityDrawer,
            Some(CAPABILITIES_KEY_CONTEXT),
        ),
    ]);
}

fn register_test_target<E: gpui_kit::TestSupportExt + IntoElement>(el: E) -> gpui_kit::AnyElement {
    el.test_support().into_any_element()
}

#[derive(Debug, Clone)]
enum DrawerSnapshot {
    Single(MatrixRow),
    GlobalRules,
    Batch,
    SearchConfig,
    Intake,
}

#[derive(Debug, Clone)]
enum CapListItem {
    GroupHeader {
        group: CapabilityGroup,
        count: usize,
    },
    Row(MatrixRow),
    GlobalRules,
    BlankTail,
}

/// 能力页主视图（观察 `Entity<DesktopStore>`，与工作台共享同一份分配真源）。
pub struct CapabilitiesView {
    store: Entity<DesktopStore>,
    filter: CapabilityFilter,
    search_input: Entity<InputState>,
    intake_input: Entity<InputState>,
    intake_feedback: Option<(SharedString, StatusTone)>,
    lit_started_at: HashMap<String, Instant>,
    last_drawer_snapshot: Option<DrawerSnapshot>,
    keyboard_nav_active: bool,
    list_scroll_handle: VirtualListScrollHandle,
    focus_handle: FocusHandle,
    // 远程 MCP 服务可写详情编辑表单
    editing_mcp_server_id: Option<String>,
    mcp_edit_label: Entity<InputState>,
    mcp_edit_url: Entity<InputState>,
    mcp_edit_headers: Entity<TextareaState>,
    mcp_edit_error: Option<SharedString>,
    // 5 引擎内置联网搜索配置抽屉草稿
    search_drafts: Vec<SearchEngineRowDraft>,
    search_url_inputs: HashMap<String, Entity<InputState>>,
    search_key_inputs: HashMap<String, Entity<InputState>>,
    expanded_search_engine_id: Option<String>,
    search_form_error: Option<SharedString>,
    search_drawer_seeded: bool,
    // 智能入库与官方目录抽屉输入状态
    smart_paste_input: Entity<TextareaState>,
    catalog_query_input: Entity<InputState>,
    manual_mcp_label: Entity<InputState>,
    manual_mcp_url: Entity<InputState>,
    manual_mcp_headers: Entity<TextareaState>,
    manual_mcp_seeded_url: Option<String>,
    registry_endpoint_ix: usize,
    registry_header_inputs: HashMap<String, Entity<InputState>>,
    registry_preview_key: Option<String>,
    intake_drawer_error: Option<SharedString>,
    // 批量跳过列表展开态与新增行滚入跟踪
    batch_skipped_expanded: bool,
    last_batch_selection_sig: Vec<String>,
    last_scrolled_highlight_id: Option<String>,
    // 跨 Agent 全局规则（AGENTS.md）抽屉编辑状态
    global_rules_editor: Entity<TextareaState>,
    global_rules_editor_seeded: bool,
    global_rules_last_synced: String,
    // 冻结组内排序键：就地切换 AgentStrip 不跳行，仅在切换筛选/搜索/能力集合变更时重排
    frozen_row_order: Vec<String>,
    frozen_sort_sig: (CapabilityFilter, String, Vec<String>),
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for CapabilitiesView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CapabilitiesView")
            .field("filter", &self.filter)
            .finish()
    }
}

impl Focusable for CapabilitiesView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CapabilitiesView {
    /// 创建能力页视图并订阅 `DesktopStore`、筛选输入框与行内导入输入框变化。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选能力"));
        let intake_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("粘贴 mcpServers JSON、MCP URL、GitHub owner/repo 或本地技能路径")
        });
        let mcp_edit_label = cx.new(|cx| InputState::new(window, cx).placeholder("服务展示名称"));
        let mcp_edit_url =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://mcp.example.com/mcp"));
        let mcp_edit_headers = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Authorization: Bearer <token>")
                .rows(3)
        });
        let smart_paste_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(
                    "粘贴 mcpServers JSON、Streamable HTTP MCP URL、GitHub owner/repo 或本地技能目录路径…",
                )
                .rows(6)
        });
        let catalog_query_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索目录、输入 owner/repo 或本地技能目录路径")
        });
        let manual_mcp_label = cx.new(|cx| InputState::new(window, cx).placeholder("服务名称"));
        let manual_mcp_url =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://mcp.example.com/mcp"));
        let manual_mcp_headers = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("可选鉴权头（每行 Header: Value）")
                .rows(3)
        });
        let global_rules_editor = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("编写跨 Agent 共享的全局指令（AGENTS.md Markdown）…")
                .rows(14)
        });

        let store_sub = cx.observe(&store, |this, store, cx| {
            this.sync_from_store(&store, cx);
            cx.notify();
        });
        let search_sub = cx.observe(&search_input, |_, _, cx| {
            cx.notify();
        });
        let rules_editor_sub = cx.observe(&global_rules_editor, |_, _, cx| {
            cx.notify();
        });
        let smart_paste_sub = cx.observe(&smart_paste_input, |this, _, cx| {
            if this.intake_drawer_error.is_some() {
                this.intake_drawer_error = None;
            }
            cx.notify();
        });
        let intake_sub = cx.subscribe_in(
            &intake_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.intake_feedback = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.submit_intake(window, cx);
                }
                _ => {}
            },
        );
        let catalog_sub = cx.subscribe_in(
            &catalog_query_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_catalog_query(window, cx);
                }
            },
        );

        // 名称与地址是设置行：回车或失焦时提交，值没变就不写。
        let [mcp_label_sub, mcp_url_sub] = [&mcp_edit_label, &mcp_edit_url].map(|input| {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit_mcp_fields_if_changed(window, cx);
                }
            })
        });

        let initial_snapshot = current_drawer_snapshot(store.read(cx).model());

        let mut view = Self {
            store: store.clone(),
            filter: CapabilityFilter::All,
            search_input,
            intake_input,
            intake_feedback: None,
            lit_started_at: HashMap::new(),
            last_drawer_snapshot: initial_snapshot,
            keyboard_nav_active: false,
            list_scroll_handle: VirtualListScrollHandle::new(),
            focus_handle,
            editing_mcp_server_id: None,
            mcp_edit_label,
            mcp_edit_url,
            mcp_edit_headers,
            mcp_edit_error: None,
            search_drafts: Vec::new(),
            search_url_inputs: HashMap::new(),
            search_key_inputs: HashMap::new(),
            expanded_search_engine_id: None,
            search_form_error: None,
            search_drawer_seeded: false,
            smart_paste_input,
            catalog_query_input,
            manual_mcp_label,
            manual_mcp_url,
            manual_mcp_headers,
            manual_mcp_seeded_url: None,
            registry_endpoint_ix: 0,
            registry_header_inputs: HashMap::new(),
            registry_preview_key: None,
            intake_drawer_error: None,
            batch_skipped_expanded: false,
            last_batch_selection_sig: Vec::new(),
            last_scrolled_highlight_id: None,
            global_rules_editor,
            global_rules_editor_seeded: false,
            global_rules_last_synced: String::new(),
            frozen_row_order: Vec::new(),
            frozen_sort_sig: (CapabilityFilter::All, String::new(), Vec::new()),
            _subscriptions: vec![
                store_sub,
                search_sub,
                rules_editor_sub,
                smart_paste_sub,
                intake_sub,
                catalog_sub,
                mcp_label_sub,
                mcp_url_sub,
            ],
        };
        view.sync_lit_events(&store, cx);
        view
    }
}

impl Render for CapabilitiesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let rem_size = window.rem_size();

        // 双入口上下文总线：处理 `⌘K` 粘贴直通与工作台「+ 添加能力」自动聚焦 44px 智能输入条
        if self.store.read(cx).model().active_tab == NavTab::Capabilities {
            let queued_payload = if self.store.read(cx).model().queued_paste_payload().is_some() {
                self.store.update(cx, |s, cx| {
                    let _ = s.take_focus_intake_for(NavTab::Capabilities, cx);
                    s.take_queued_paste_payload(cx)
                })
            } else {
                None
            };
            if let Some(payload) = queued_payload {
                self.intake_input.update(cx, |inp, cx| {
                    inp.set_value(payload, window, cx);
                });
                self.submit_intake(window, cx);
            } else if self.store.update(cx, |s, cx| {
                s.take_focus_intake_for(NavTab::Capabilities, cx)
            }) {
                let input_focus = self.intake_input.read(cx).focus_handle(cx);
                window.focus(&input_focus, cx);
            }
        }

        // 同步各可写抽屉输入控件（仅在切换对象或打开抽屉瞬间初始化，不覆盖用户输入）
        self.sync_drawer_inputs(window, cx);

        // 仅在 1.4s 事件褪色窗口内由渲染帧平滑驱动，静止零后台计时器
        self.prune_finished_lit(cx);
        if self.has_any_active_lit(cx) && !cx.reduce_motion() {
            window.request_animation_frame();
        }

        let query = self.search_input.read(cx).value();
        let (total_rows, filtered_rows, include_rules, active_snapshot, highlight_id) = {
            let model = self.store.read(cx).model();
            let total = model.matrix_rows().len();
            let filtered = filter_capability_rows(model, self.filter, query.as_ref());
            let rules_match = self.filter.matches_global_rules(query.as_ref(), model);
            let snap = current_drawer_snapshot(model);
            let hl = model.newly_added_highlight_id().map(ToString::to_string);
            (total, filtered, rules_match, snap, hl)
        };

        let mut groups = grouped_capability_rows(&filtered_rows);
        {
            let model = self.store.read(cx).model().clone();
            self.apply_frozen_sort_order(&model, query.as_ref(), &mut groups);
        }
        let mut visible_ids_vec: Vec<String> = groups
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|r| r.assignment.id.clone()))
            .collect();
        if include_rules {
            visible_ids_vec.push(GLOBAL_RULES_CAPABILITY_ID.to_string());
        }
        let visible_ids = Rc::new(visible_ids_vec);

        let drawer_open_now = active_snapshot.is_some();
        let max_visible_chips =
            responsive_agent_strip_cap(f32::from(window.viewport_size().width), drawer_open_now);

        let list_body = if groups.is_empty() && !include_rules {
            if highlight_id.is_none() {
                self.last_scrolled_highlight_id = None;
            }
            self.render_empty_state(total_rows > 0, cx)
                .into_any_element()
        } else {
            let mut flat_items = flatten_capability_items(&groups);
            if include_rules {
                flat_items.push(CapListItem::GroupHeader {
                    group: CapabilityGroup::Rules,
                    count: 1,
                });
                flat_items.push(CapListItem::GlobalRules);
            }
            flat_items.push(CapListItem::BlankTail);

            match highlight_id {
                Some(ref hl) => {
                    if self.last_scrolled_highlight_id.as_deref() != Some(hl.as_str()) {
                        if let Some(ix) = flat_items.iter().position(|item| {
                            matches!(item, CapListItem::Row(row) if row.assignment.id == *hl)
                        }) {
                            self.list_scroll_handle
                                .scroll_to_item(ix, ScrollStrategy::Top);
                        }
                        self.last_scrolled_highlight_id = Some(hl.clone());
                    }
                }
                None => {
                    self.last_scrolled_highlight_id = None;
                }
            }

            let header_h = px_to_rems(GROUP_HEADER_HEIGHT_PX).to_pixels(rem_size);
            let row_h = tokens.height.list_row.to_pixels(rem_size);
            let tail_h = px_to_rems(LIST_BLANK_TAIL_HEIGHT_PX).to_pixels(rem_size);

            let mut total_list_height = px(0.0);
            let item_sizes: Vec<Size<Pixels>> = flat_items
                .iter()
                .map(|item| {
                    let h = match item {
                        CapListItem::GroupHeader { .. } => header_h,
                        CapListItem::Row(_) | CapListItem::GlobalRules => row_h,
                        CapListItem::BlankTail => tail_h,
                    };
                    total_list_height += h;
                    size(px(0.0), h)
                })
                .collect();

            let items_rc = Rc::new(flat_items);
            let visible_ids_rc = visible_ids.clone();
            let item_sizes_rc = Rc::new(item_sizes);

            v_flex()
                .id("capabilities-list-host")
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(total_list_height)
                        .flex_shrink(1.0)
                        .min_h_0()
                        .child(
                            v_virtual_list(
                                cx.entity(),
                                "capabilities-list",
                                item_sizes_rc,
                                move |this, range, _window, cx| {
                                    range
                                        .filter_map(|ix| items_rc.get(ix))
                                        .map(|item| match item {
                                            CapListItem::GroupHeader { group, count } => this
                                                .render_group_header(*group, *count, cx)
                                                .into_any_element(),
                                            CapListItem::Row(row) => this.render_list_row(
                                                row,
                                                &visible_ids_rc,
                                                max_visible_chips,
                                                cx,
                                            ),
                                            CapListItem::GlobalRules => {
                                                this.render_global_rules_row(max_visible_chips, cx)
                                            }
                                            CapListItem::BlankTail => register_test_target(
                                                div()
                                                    .id("capabilities-list-tail-blank")
                                                    .w_full()
                                                    .h(px_to_rems(LIST_BLANK_TAIL_HEIGHT_PX))
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.close_drawer_direct(window, cx);
                                                        },
                                                    )),
                                            ),
                                        })
                                        .collect::<Vec<_>>()
                                },
                            )
                            .track_scroll(&self.list_scroll_handle)
                            .size_full(),
                        )
                        .child(div().absolute().inset_0().child(
                            Scrollbar::vertical(&self.list_scroll_handle).viewport_from_layout(),
                        )),
                )
                .child(register_test_target(
                    div()
                        .id("capabilities-list-blank-area")
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .flex()
                        .flex_col()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_drawer_direct(window, cx);
                        }))
                        .when(
                            self.filter == CapabilityFilter::All
                                && total_rows == 0
                                && groups.is_empty()
                                && include_rules
                                && query.trim().is_empty(),
                            |el| el.child(self.render_empty_state(false, cx)),
                        ),
                ))
                .into_any_element()
        };

        // 由 gpui_kit::base::Presence 驱动抽屉进出场生命周期，彻底移除手动 background_executor timer
        let drawer_present = active_snapshot.is_some();
        if drawer_present {
            self.last_drawer_snapshot = active_snapshot.clone();
        }
        let drawer_dur = if drawer_present && self.keyboard_nav_active {
            std::time::Duration::ZERO
        } else if drawer_present {
            tokens.motion.drawer_enter
        } else {
            tokens.motion.drawer_exit
        };
        let drawer_presence = Presence::new("cap-detail-drawer-host", drawer_present)
            .transition(Transition::new(drawer_dur).easing(tokens.motion.gpui_ease_drawer()))
            .sample(window, cx);
        let drawer_progress = drawer_presence.progress.clamp(0.0, 1.0);

        let drawer_overlay = if drawer_present {
            match active_snapshot {
                Some(DrawerSnapshot::Batch) => Some(
                    self.render_batch_drawer(false, drawer_progress, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::Single(row)) => Some(
                    self.render_single_drawer(&row, false, drawer_progress, rem_size, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::GlobalRules) => Some(
                    self.render_global_rules_drawer(false, drawer_progress, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::SearchConfig) => Some(
                    self.render_search_config_drawer(false, drawer_progress, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::Intake) => Some(
                    self.render_intake_drawer(false, drawer_progress, cx)
                        .into_any_element(),
                ),
                None => None,
            }
        } else if drawer_presence.should_render() {
            match self.last_drawer_snapshot.clone() {
                Some(DrawerSnapshot::Batch) => Some(
                    self.render_batch_drawer(true, drawer_progress, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::Single(row)) => Some(
                    self.render_single_drawer(&row, true, drawer_progress, rem_size, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::GlobalRules) => Some(
                    self.render_global_rules_drawer(true, drawer_progress, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::SearchConfig) => Some(
                    self.render_search_config_drawer(true, drawer_progress, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::Intake) => Some(
                    self.render_intake_drawer(true, drawer_progress, cx)
                        .into_any_element(),
                ),
                None => None,
            }
        } else {
            self.last_drawer_snapshot = None;
            None
        };

        let intake_feedback_overlay = self.render_intake_feedback_overlay(cx);

        v_flex()
            .id("zenpie-capabilities-page")
            .relative()
            .key_context(CAPABILITIES_KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(c.bench)
            .on_action(cx.listener(|this, _: &SelectNextCapability, _, cx| {
                this.move_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectPrevCapability, _, cx| {
                this.move_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenCapabilityDrawer, _, cx| {
                this.open_drawer(cx);
            }))
            .on_action(cx.listener(|this, _: &CloseCapabilityDrawer, window, cx| {
                this.close_drawer(window, cx);
            }))
            .child(self.render_page_head(cx))
            .child(self.render_intake_bar(cx))
            .child(
                div()
                    .id("capabilities-body-zone")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(list_body)
                    // 468px 右侧详情/批量抽屉叠在列表右侧，无遮罩，列表保持可点击
                    .when_some(drawer_overlay, |this, drawer| {
                        this.child(register_test_target(
                            div()
                                .id("cap-drawer-host")
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .flex()
                                .child(drawer),
                        ))
                    }),
            )
            .when_some(intake_feedback_overlay, |this, pill| this.child(pill))
    }
}
