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
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{Sizable as _, VirtualListScrollHandle, h_flex, v_flex, v_virtual_list};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyBinding, MouseButton, ParentElement as _, Pixels, Render, ScrollStrategy,
    SharedString, Size, StatefulInteractiveElement as _, Styled, Subscription, Window, actions,
    div, px, size, svg,
};
use zenpie_api::McpServerInfo;
use zenpie_decl::LoadMode;

use crate::demo::{AssignmentSyncState, DemoAgent, DemoSkillMeta, EligibilityResult};
use crate::hub::parse_mcp_servers_json;
use crate::icons::{agent_icon_path, tool_icon_path};
use crate::matrix::{Capability, MatrixRow, PEER_PREFIX, SEARCH_TOOLS};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    AgentStrip, DetailDrawer, FilterInput, ListRow, OverflowTooltipText, PageHead, PageHeadKv,
    SegmentItem, SegmentedUnderline, StatusTone, ZpButton, ZpButtonVariant, compact_latency_ms,
    smart_truncate_path,
};
use crate::ui::state::{DangerAction, DesktopModel, DesktopStore, SystemSection};

const CAPABILITIES_KEY_CONTEXT: &str = "ZenPieCapabilities";
const GROUP_HEADER_HEIGHT_PX: f32 = 32.0;
const LIST_BLANK_TAIL_HEIGHT_PX: f32 = 32.0;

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

/// 能力页分组类别（严格与顶部分类筛选及天体仪环层一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityGroup {
    /// 远程 / 联邦 MCP 服务。
    Mcp,
    /// 内置联网搜索工具（`web_search` / `fetch`）。
    Search,
    /// 本机 Skills。
    Skills,
}

impl CapabilityGroup {
    /// 分组渲染固定顺序。
    pub const ALL: [Self; 3] = [Self::Mcp, Self::Search, Self::Skills];

    /// 稳定业务标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Search => "search",
            Self::Skills => "skills",
        }
    }

    /// 正式中文分组标题。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mcp => "MCP",
            Self::Search => "联网搜索",
            Self::Skills => "Skills",
        }
    }
}

/// 能力页分类筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CapabilityFilter {
    /// 全部能力（MCP、联网搜索与 Skills）。
    #[default]
    All,
    /// 仅 MCP 服务。
    Mcp,
    /// 仅联网搜索工具。
    Search,
    /// 仅本机 Skills。
    Skills,
}

impl CapabilityFilter {
    /// 稳定业务标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mcp => "mcp",
            Self::Search => "search",
            Self::Skills => "skills",
        }
    }

    /// 正式中文标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Mcp => "MCP",
            Self::Search => "联网搜索",
            Self::Skills => "Skills",
        }
    }

    /// 从分段标识解析。
    pub fn from_id(id: &str) -> Self {
        match id {
            "mcp" => Self::Mcp,
            "search" => Self::Search,
            "skills" => Self::Skills,
            _ => Self::All,
        }
    }

    /// 判断一行能力是否满足当前分类筛选。
    pub fn matches_row(self, row: &MatrixRow) -> bool {
        match self {
            Self::All => true,
            Self::Mcp => capability_group(row) == CapabilityGroup::Mcp,
            Self::Search => capability_group(row) == CapabilityGroup::Search,
            Self::Skills => capability_group(row) == CapabilityGroup::Skills,
        }
    }
}

#[cfg(test)]
fn register_test_target<E: gpui_kit::test::TestSupportExt + IntoElement>(
    el: E,
) -> gpui_kit::AnyElement {
    el.test_support().into_any_element()
}

#[cfg(not(test))]
#[inline]
fn register_test_target<E: IntoElement>(el: E) -> gpui_kit::AnyElement {
    el.into_any_element()
}

#[derive(Debug, Clone)]
enum DrawerSnapshot {
    Single(MatrixRow),
    Batch,
}

#[derive(Debug, Clone)]
enum CapListItem {
    GroupHeader {
        group: CapabilityGroup,
        count: usize,
    },
    Row(MatrixRow),
    BlankTail,
}

/// 能力页主视图（观察 `Entity<DesktopStore>`，与工作台共享同一份分配真源）。
pub struct CapabilitiesView {
    store: Entity<DesktopStore>,
    filter: CapabilityFilter,
    search_input: Entity<InputState>,
    intake_input: Entity<InputState>,
    intake_feedback: Option<(SharedString, StatusTone)>,
    load_mode_overrides: HashMap<String, LoadMode>,
    lit_started_at: HashMap<String, Instant>,
    last_drawer_snapshot: Option<DrawerSnapshot>,
    list_scroll_handle: VirtualListScrollHandle,
    focus_handle: FocusHandle,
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
        let intake_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("粘贴 mcpServers JSON 配置"));

        let store_sub = cx.observe(&store, |this, store, cx| {
            this.sync_from_store(&store, cx);
            cx.notify();
        });
        let search_sub = cx.observe(&search_input, |_, _, cx| {
            cx.notify();
        });
        let intake_sub = cx.subscribe_in(
            &intake_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.intake_feedback.is_some() {
                        this.intake_feedback = None;
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => {
                    this.submit_intake(window, cx);
                }
                _ => {}
            },
        );

        let initial_snapshot = current_drawer_snapshot(store.read(cx).model());

        let mut view = Self {
            store: store.clone(),
            filter: CapabilityFilter::All,
            search_input,
            intake_input,
            intake_feedback: None,
            load_mode_overrides: HashMap::new(),
            lit_started_at: HashMap::new(),
            last_drawer_snapshot: initial_snapshot,
            list_scroll_handle: VirtualListScrollHandle::new(),
            focus_handle,
            _subscriptions: vec![store_sub, search_sub, intake_sub],
        };
        view.sync_lit_events(&store, cx);
        view
    }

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

    /// 解析并提交行内 `mcpServers` JSON 配置。
    pub fn submit_intake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.intake_input.read(cx).value();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            let input_focus = self.intake_input.read(cx).focus_handle(cx);
            window.focus(&input_focus, cx);
            self.intake_feedback = Some((
                SharedString::from("请先粘贴 mcpServers JSON 配置"),
                StatusTone::Neutral,
            ));
            cx.notify();
            return;
        }

        match parse_mcp_servers_json(trimmed, Some("mcp-hub".to_string()), Vec::new()) {
            Ok(reqs) => {
                let names: Vec<String> = reqs.iter().take(3).map(|r| r.label.clone()).collect();
                let suffix = if reqs.len() > 3 {
                    format!(" 等 {} 项", reqs.len())
                } else {
                    String::new()
                };
                self.intake_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
                self.intake_feedback = Some((
                    SharedString::from(format!("已识别：{}{suffix}", names.join("、"))),
                    StatusTone::Live,
                ));
                cx.notify();
            }
            Err(err) => {
                self.intake_feedback = Some((SharedString::from(err), StatusTone::Err));
                cx.notify();
            }
        }
    }

    /// 主动关闭行内导入反馈悬浮提示。
    pub fn clear_intake_feedback(&mut self, cx: &mut Context<Self>) {
        if self.intake_feedback.take().is_some() {
            cx.notify();
        }
    }

    /// 查询某项能力当前的有效加载方式（包含抽屉内交互切换结果）。
    pub fn effective_load_mode(&self, row: &MatrixRow) -> LoadMode {
        self.load_mode_overrides
            .get(&row.assignment.id)
            .copied()
            .unwrap_or(row.assignment.load_mode)
    }

    /// 在抽屉 `cp-meta` 中切换指定能力的加载方式（`常驻` / `按需`）。
    pub fn set_load_mode(&mut self, tool_id: &str, mode: LoadMode, cx: &mut Context<Self>) {
        self.load_mode_overrides.insert(tool_id.to_string(), mode);
        cx.notify();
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

    /// 计算当前筛选条件下的可见能力行列表（按 `MCP` / `联网搜索` / `Skills` 分组顺序排列，组内严格保序）。
    pub fn visible_rows(&self, cx: &App) -> Vec<MatrixRow> {
        let query = self.search_input.read(cx).value();
        let model = self.store.read(cx).model();
        let filtered = filter_capability_rows(model, self.filter, query.as_ref());
        grouped_capability_rows(&filtered)
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .collect()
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
        let query = self.search_input.read(cx).value();
        let groups = {
            let model = self.store.read(cx).model();
            let filtered = filter_capability_rows(model, self.filter, query.as_ref());
            grouped_capability_rows(&filtered)
        };
        let visible: Vec<String> = groups
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|r| r.assignment.id.clone()))
            .collect();
        let moved = self
            .store
            .update(cx, |s, cx| s.move_selection(delta, &visible, cx));
        if let Some(ref target_id) = moved {
            let flat = flatten_capability_items(&groups);
            if let Some(ix) = flat.iter().position(
                |item| matches!(item, CapListItem::Row(row) if row.assignment.id == *target_id),
            ) {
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

    /// 直接关闭能力详情 / 批量抽屉并归还焦点（用于点击空白区与抽屉关闭按钮）。
    pub fn close_drawer_direct(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_open = self.store.read(cx).model().capabilities_drawer_open;
        if is_open {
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

    fn sync_from_store(&mut self, store: &Entity<DesktopStore>, cx: &mut Context<Self>) {
        let (is_open, snapshot) = {
            let model = store.read(cx).model();
            (
                model.capabilities_drawer_open,
                current_drawer_snapshot(model),
            )
        };
        if is_open && snapshot.is_some() {
            self.last_drawer_snapshot = snapshot;
        }
        self.sync_lit_events(store, cx);
    }

    fn sync_lit_events(&mut self, store: &Entity<DesktopStore>, cx: &mut Context<Self>) {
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

    fn has_any_active_lit(&self, cx: &App) -> bool {
        let model = self.store.read(cx).model();
        model
            .mcp_servers()
            .iter()
            .any(|s| self.event_lit_intensity_for(model, &format!("mcp:{}", s.id)) > 0.0)
    }

    fn prune_finished_lit(&mut self, cx: &App) {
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

    // ---------------------------------------------------------------- 1. PageHead (86px)

    fn render_page_head(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.store.read(cx).model();
        let (assigned_count, total_count) = capability_assigned_counts(model);
        let (managed_agents, total_agents) = model.managed_agent_count();
        let pending_count = model.pending_write_count();

        let pending_kv = if pending_count > 0 {
            PageHeadKv::new("待写入", format!("{pending_count} 处")).tone(StatusTone::Warn)
        } else {
            PageHeadKv::new("待写入", "0 处")
        };

        let segments = vec![
            SegmentItem::new(CapabilityFilter::All.id(), CapabilityFilter::All.label()),
            SegmentItem::new(CapabilityFilter::Mcp.id(), CapabilityFilter::Mcp.label()),
            SegmentItem::new(
                CapabilityFilter::Search.id(),
                CapabilityFilter::Search.label(),
            ),
            SegmentItem::new(
                CapabilityFilter::Skills.id(),
                CapabilityFilter::Skills.label(),
            ),
        ];

        let filter_segment =
            SegmentedUnderline::new("capabilities-category-filter", segments, self.filter.id())
                .on_select(cx.listener(|this, id: &SharedString, _, cx| {
                    this.set_filter(CapabilityFilter::from_id(id.as_ref()), cx);
                }));

        let filter_input = div()
            .w(px_to_rems(168.0))
            .flex_shrink_0()
            .child(FilterInput::filter(
                "capabilities-filter-input",
                &self.search_input,
            ));

        PageHead::new(format!("{assigned_count}"))
            .readout_denominator(format!("{total_count}"))
            .readout_unit("已启用")
            .kv(PageHeadKv::new(
                "接管的 Agent",
                format!("{managed_agents} / {total_agents}"),
            ))
            .kv(pending_kv)
            .control(filter_segment)
            .control(filter_input)
    }

    // ---------------------------------------------------------------- 2. 44px Borderless Inline Intake Bar

    fn render_intake_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        h_flex()
            .id("capabilities-intake-bar")
            .w_full()
            .h(tokens.height.topbar)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .gap(tokens.spacing.sm)
            .child(register_test_target(
                div()
                    .id("capabilities-intake-input-wrap")
                    .flex_1()
                    .min_w_0()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.control, &fonts)
                    .child(Input::new(&self.intake_input).xsmall().appearance(false)),
            ))
            .child(register_test_target(
                div()
                    .id("capabilities-intake-submit-wrap")
                    .flex_shrink_0()
                    .child(
                        ZpButton::new("capabilities-intake-submit")
                            .primary()
                            .small()
                            .label("添加服务")
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.submit_intake(window, cx);
                            })),
                    ),
            ))
    }

    fn render_intake_feedback_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let (msg, tone) = self.intake_feedback.as_ref()?;
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let (dot_color, text_color, border_color) = match tone {
            StatusTone::Err => (Some(c.err), c.err_fg, c.err_line),
            StatusTone::Warn => (Some(c.warn), c.warn_fg, c.warn_line),
            StatusTone::Live => (Some(c.live), c.live_fg, c.line_strong),
            StatusTone::Neutral => (None, c.ink_2, c.line_strong),
        };

        Some(register_test_target(
            h_flex()
                .id("capabilities-intake-feedback")
                .absolute()
                .top(tokens.height.page_head + tokens.height.topbar + tokens.spacing.xs)
                .right(tokens.spacing.xl)
                .max_w(px_to_rems(420.0))
                .h(tokens.height.control)
                .px(tokens.spacing.md)
                .rounded(tokens.radius.md)
                .bg(c.slab)
                .border_1()
                .border_color(border_color)
                .shadow(tokens.shadow.overlay_shadows())
                .items_center()
                .gap(tokens.spacing.sm)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.clear_intake_feedback(cx);
                }))
                .when_some(dot_color, |this, dc| {
                    this.child(
                        div()
                            .size(tokens.layout.status_dot_size)
                            .flex_shrink_0()
                            .rounded(tokens.radius.full)
                            .bg(dc),
                    )
                })
                .child(
                    OverflowTooltipText::new("capabilities-intake-feedback-text", msg.clone())
                        .role(tokens.typography.control)
                        .color(text_color)
                        .flex_1(),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("关闭"),
                ),
        ))
    }

    // ---------------------------------------------------------------- 3. Grouped List & Rows

    fn render_group_header(
        &self,
        group: CapabilityGroup,
        count: usize,
        cx: &App,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        register_test_target(
            h_flex()
                .id(SharedString::from(format!("cap-group-{}", group.id())))
                .w_full()
                .h(px_to_rems(GROUP_HEADER_HEIGHT_PX))
                .flex_shrink_0()
                .px(tokens.spacing.xl)
                .bg(c.bench)
                .border_b_1()
                .border_color(c.line)
                .items_center()
                .gap(tokens.spacing.sm)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(group.label()),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(count.to_string()),
                ),
        )
    }

    fn render_list_row(
        &self,
        row: &MatrixRow,
        visible_order: &[String],
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let tool_id = row.assignment.id.clone();
        let capability = row.capability;
        let is_search = is_search_capability(row);
        let display_name = capability_display_name(row, model);
        let subtitle = capability_row_subtitle(row, model);
        let is_selected = model.is_capability_selected(&tool_id);
        let is_assigned = is_row_assigned_to_any_managed(model, row);

        // 为 AgentStrip 芯片挂载无框单色 LobeHub SVG 路径
        let chips: Vec<_> = model
            .capability_agent_chips(row)
            .into_iter()
            .map(|chip| {
                let path = agent_icon_path(chip.id.as_ref());
                chip.icon_path(path)
            })
            .collect();

        let icon_path = tool_icon_path(&tool_id, capability == Capability::Skills, is_search);

        let store_for_strip = self.store.clone();
        let tool_id_for_strip = tool_id.clone();
        let strip_id = SharedString::from(format!("cap-strip-{}-{}", capability.slot(), tool_id));

        // 阻止 AgentStrip 内点击事件冒泡到整行 ListRow，避免切换分配时误开/误关抽屉
        let agent_strip = div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(AgentStrip::new(strip_id, chips).on_toggle(
                move |agent_id: &SharedString, _, cx| {
                    store_for_strip.update(cx, |s, cx| {
                        s.toggle_tool_assignment(
                            agent_id.as_ref(),
                            capability,
                            &tool_id_for_strip,
                            cx,
                        );
                    });
                },
            ));

        // 行尾：固定列宽加载方式（常驻 / 按需）+ 紧凑延迟读数（固定左侧圆点预留位，零横向挤动，永不截断数字）
        let load_mode_text = load_mode_short_label(self.effective_load_mode(row));
        let test_result = if capability == Capability::Mcp {
            model.mcp_test_result(&tool_id)
        } else {
            None
        };
        let trace_latency = if capability == Capability::Mcp && test_result.is_none() {
            latest_mcp_trace_latency_ms(model, &tool_id)
        } else {
            None
        };
        let lit_intensity = if capability == Capability::Mcp {
            self.event_lit_intensity_for(model, &format!("mcp:{tool_id}"))
        } else {
            0.0
        };
        let lit_alpha = ease_out_cubic(lit_intensity);

        let latency_slot = {
            let base = h_flex()
                .w(px_to_rems(68.0))
                .flex_shrink_0()
                .items_baseline()
                .justify_end();
            if let Some(res) = test_result {
                if res.ok {
                    let fg = if lit_alpha > 0.01 {
                        c.ink_3.blend(c.live_fg.opacity(lit_alpha))
                    } else {
                        c.ink_3
                    };
                    let formatted =
                        compact_latency_ms(u32::try_from(res.latency_ms).unwrap_or(u32::MAX));
                    base.child(
                        div()
                            .relative()
                            .pl(px(9.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(6.0))
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.live)
                                    .opacity(lit_alpha),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(fg)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(formatted),
                            ),
                    )
                } else {
                    base.child(
                        div()
                            .relative()
                            .pl(px(9.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(5.0))
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.err),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(c.err_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("失败"),
                            ),
                    )
                }
            } else if let Some(ms) = trace_latency {
                let formatted = compact_latency_ms(u32::try_from(ms).unwrap_or(u32::MAX));
                base.child(
                    div()
                        .relative()
                        .pl(px(9.0))
                        .flex_shrink_0()
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(6.0))
                                .size(tokens.layout.status_dot_size)
                                .rounded(tokens.radius.full)
                                .bg(c.live)
                                .opacity(0.0),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(formatted),
                        ),
                )
            } else {
                base
            }
        };

        let trailing = h_flex()
            .items_baseline()
            .gap(tokens.spacing.lg)
            .child(
                div()
                    .w(px_to_rems(32.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(load_mode_text),
            )
            .child(latency_slot);

        let row_test_id = SharedString::from(format!("cap-row-{}-{}", capability.slot(), tool_id));
        let list_row_id =
            SharedString::from(format!("cap-list-row-{}-{}", capability.slot(), tool_id));
        let click_tool_id = tool_id;
        let visible_for_click = visible_order.to_vec();
        let store_for_row = self.store.clone();
        let focus_for_row = self.focus_handle.clone();

        let list_row = ListRow::new(list_row_id, display_name)
            .subtitle(subtitle)
            .leading_icon_path(icon_path)
            .selected(is_selected)
            .unused(!is_assigned)
            .middle(agent_strip)
            .trailing(trailing)
            .on_click(move |ev, window, cx| {
                cx.stop_propagation();
                window.focus(&focus_for_row, cx);
                let mods = ev.modifiers();
                store_for_row.update(cx, |s, cx| {
                    if mods.shift {
                        s.select_range(&click_tool_id, &visible_for_click, cx);
                    } else if mods.secondary(cx) || mods.platform || mods.control {
                        s.toggle_select(&click_tool_id, cx);
                    } else {
                        s.click_capability_row(&click_tool_id, cx);
                    }
                });
            });

        register_test_target(
            div()
                .id(row_test_id)
                .w_full()
                .h(tokens.height.list_row)
                .child(list_row),
        )
    }

    fn render_empty_state(&self, has_any_rows: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        if has_any_rows {
            let query = self.search_input.read(cx).value();
            let detail = if !query.trim().is_empty() {
                format!(
                    "在「{}」分类下未找到匹配「{}」的能力",
                    self.filter.label(),
                    query.trim()
                )
            } else {
                format!("「{}」分类下暂无能力条目", self.filter.label())
            };

            v_flex()
                .id("capabilities-empty-filtered")
                .flex_1()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xxl)
                .items_center()
                .justify_center()
                .gap(tokens.spacing.md)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_drawer_direct(window, cx);
                }))
                .child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.name, &fonts)
                        .child("没有匹配的能力"),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child(detail),
                )
                .child(
                    ZpButton::new("capabilities-clear-filter")
                        .label("清除筛选")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.clear_filters(window, cx);
                        })),
                )
        } else {
            let store_for_plugins = self.store.clone();
            v_flex()
                .id("capabilities-empty-catalog")
                .flex_1()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xxl)
                .items_center()
                .justify_center()
                .gap(tokens.spacing.md)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_drawer_direct(window, cx);
                }))
                .child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.name, &fonts)
                        .child("尚未配置任何能力"),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("新增能力默认不自动分配，可在上方粘贴配置或通过插件添加"),
                )
                .child(
                    ZpButton::new("capabilities-open-plugins")
                        .label("管理插件")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_for_plugins.update(cx, |s, cx| {
                                s.open_system_drawer(SystemSection::Plugins, cx);
                            });
                        }),
                )
        }
    }

    // ---------------------------------------------------------------- 4. Single DetailDrawer (468px)

    fn render_single_drawer(
        &self,
        row: &MatrixRow,
        closing: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let tool_id = row.assignment.id.clone();
        let capability = row.capability;
        let is_search = is_search_capability(row);
        let display_name = capability_display_name(row, model);
        let source_detail = capability_drawer_subtitle(row, model);
        let icon_path = tool_icon_path(&tool_id, capability == Capability::Skills, is_search);
        let mcp_server = find_mcp_server(model, &tool_id).cloned();
        let skill_meta = find_skill_meta(model, &tool_id).cloned();
        let test_result = model.mcp_test_result(&tool_id).cloned();
        let trace_latency = if capability == Capability::Mcp && test_result.is_none() {
            latest_mcp_trace_latency_ms(model, &tool_id)
        } else {
            None
        };
        let lit_intensity = if capability == Capability::Mcp {
            self.event_lit_intensity_for(model, &format!("mcp:{tool_id}"))
        } else {
            0.0
        };
        let lit_alpha = ease_out_cubic(lit_intensity);
        let load_mode = self.effective_load_mode(row);

        // ---- A. 横向 cp-meta 条（统一 24px 值行对齐：类型 | 延迟 + 测试连通 | 加载方式: 常驻/按需） ----
        let type_col = v_flex()
            .gap(tokens.spacing.xs)
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("类型"),
            )
            .child(
                h_flex().h(px_to_rems(24.0)).items_center().child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.control, &fonts)
                        .child(capability_group(row).label()),
                ),
            );

        let latency_col = if capability == Capability::Mcp {
            let (value_text, value_color, show_err_dot) = match &test_result {
                Some(res) if res.ok => {
                    let fg = if lit_alpha > 0.01 {
                        c.ink.blend(c.live_fg.opacity(lit_alpha))
                    } else {
                        c.ink
                    };
                    (
                        compact_latency_ms(u32::try_from(res.latency_ms).unwrap_or(u32::MAX)),
                        fg,
                        false,
                    )
                }
                Some(_) => ("失败".to_string(), c.err_fg, true),
                None => match trace_latency {
                    Some(ms) => (
                        compact_latency_ms(u32::try_from(ms).unwrap_or(u32::MAX)),
                        c.ink_2,
                        false,
                    ),
                    None => ("—".to_string(), c.ink_3, false),
                },
            };
            let test_btn = mcp_server.as_ref().map(|server| {
                let server_id = server.id.clone();
                ZpButton::new(SharedString::from(format!("cap-meta-probe-{server_id}")))
                    .ghost()
                    .small()
                    .label("测试连通")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.trigger_mcp_test(&server_id, cx);
                    }))
            });

            v_flex()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("延迟"),
                )
                .child(
                    h_flex()
                        .h(px_to_rems(24.0))
                        .items_center()
                        .gap(tokens.spacing.xs)
                        // 遵循 The Fixed Position Rule：5×5px 状态点永久挂载，仅驱动透明度显隐，零 9px 位移
                        .child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .flex_shrink_0()
                                .rounded(tokens.radius.full)
                                .bg(if show_err_dot { c.err } else { c.live })
                                .opacity(if show_err_dot { 1.0 } else { lit_alpha }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(value_color)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(value_text),
                        )
                        .when_some(test_btn, |el, btn| el.child(btn)),
                )
        } else {
            v_flex()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("来源"),
                )
                .child(
                    h_flex().h(px_to_rems(24.0)).items_center().child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.control, &fonts)
                            .child("本机技能库"),
                    ),
                )
        };

        let tool_id_static = tool_id.clone();
        let tool_id_dynamic = tool_id.clone();
        let is_static = load_mode == LoadMode::Static;
        let load_mode_col = v_flex()
            .gap(tokens.spacing.xs)
            .items_end()
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("加载方式"),
            )
            .child(
                h_flex()
                    .h(px_to_rems(24.0))
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .id(SharedString::from(format!("cap-load-static-{tool_id}")))
                            .px(tokens.spacing.xs)
                            .py(tokens.spacing.xxs)
                            .rounded(tokens.radius.sm)
                            .text_color(if is_static { c.ink } else { c.ink_3 })
                            .zp_text(tokens.typography.control, &fonts)
                            .when(is_static, |el| el.bg(c.bench))
                            .when(!is_static, |el| {
                                el.hover(move |s| s.bg(c.hover).text_color(c.ink_2))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.set_load_mode(&tool_id_static, LoadMode::Static, cx);
                            }))
                            .child("常驻"),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("cap-load-dynamic-{tool_id}")))
                            .px(tokens.spacing.xs)
                            .py(tokens.spacing.xxs)
                            .rounded(tokens.radius.sm)
                            .text_color(if !is_static { c.ink } else { c.ink_3 })
                            .zp_text(tokens.typography.control, &fonts)
                            .when(!is_static, |el| el.bg(c.bench))
                            .when(is_static, |el| {
                                el.hover(move |s| s.bg(c.hover).text_color(c.ink_2))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.set_load_mode(&tool_id_dynamic, LoadMode::Dynamic, cx);
                            }))
                            .child("按需"),
                    ),
            );

        let mut meta_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(type_col)
                    .child(latency_col)
                    .child(load_mode_col),
            );

        if let Some(ref skill) = skill_meta
            && !skill.summary.trim().is_empty()
        {
            meta_section = meta_section.child(
                div()
                    .w_full()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(skill.summary.clone()),
            );
        }

        if let Some(ref res) = test_result
            && !res.ok
            && let Some(ref msg) = res.message
        {
            meta_section = meta_section.child(
                div()
                    .w_full()
                    .text_color(c.err_fg)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(msg.clone()),
            );
        }

        // ---- B. Agent 分配（全宽可点击 36px 行，无框单色 SVG + 悬停显现 分配/移除） ----
        let managed_agents: Vec<DemoAgent> = model.managed_agents().into_iter().cloned().collect();
        let eligible_count = managed_agents
            .iter()
            .filter(|a| {
                model
                    .eligibility()
                    .check(&a.agent_id, capability, &tool_id)
                    .is_eligible()
            })
            .count();
        let assigned_agents_count = managed_agents
            .iter()
            .filter(|a| {
                matches!(
                    model.assignment_state(&a.agent_id, row).0,
                    AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite
                )
            })
            .count();

        let mut assignment_section = v_flex().w_full().border_b_1().border_color(c.line).child(
            h_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .pt(tokens.spacing.lg)
                .pb(tokens.spacing.sm)
                .items_baseline()
                .justify_between()
                .child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.headline, &fonts)
                        .child("Agent 分配"),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(format!("{assigned_agents_count} / {eligible_count}")),
                ),
        );

        if managed_agents.is_empty() {
            assignment_section = assignment_section.child(
                div()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("当前没有已接管的 Agent"),
            );
        } else {
            let mut rows_box = v_flex().w_full();
            for agent in &managed_agents {
                let (sync_state, unsupported_reason) = model.assignment_state(&agent.agent_id, row);
                let agent_svg = agent_icon_path(&agent.agent_id);
                let is_unsupported = sync_state == AssignmentSyncState::Unsupported;
                let is_active = matches!(
                    sync_state,
                    AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite
                );
                let icon_color = if is_active {
                    c.ink
                } else {
                    c.ink_3.opacity(0.45)
                };
                let name_color = if is_unsupported {
                    c.ink_3
                } else if is_active {
                    c.ink
                } else {
                    c.ink_2
                };

                let agent_id_click = agent.agent_id.clone();
                let tool_id_click = tool_id.clone();
                let store_click = self.store.clone();
                let row_group = SharedString::from(format!("cap-agent-{}", agent.agent_id));

                let right_el = if is_unsupported {
                    let reason_text =
                        unsupported_reason.unwrap_or_else(|| "当前 Agent 不支持该能力".to_string());
                    OverflowTooltipText::new(
                        SharedString::from(format!(
                            "cap-drawer-unsupported-{}-{}",
                            tool_id, agent.agent_id
                        )),
                        reason_text,
                    )
                    .role(tokens.typography.label)
                    .color(c.ink_3)
                    .max_w(px_to_rems(220.0))
                    .into_any_element()
                } else {
                    let (status_label, status_color, has_warn_dot, hover_action) = match sync_state
                    {
                        AssignmentSyncState::Synced => ("已写入", c.ink_3, false, "移除"),
                        AssignmentSyncState::Unassigned => ("未分配", c.ink_3, false, "分配"),
                        AssignmentSyncState::PendingWrite => ("待写入", c.warn_fg, true, "移除"),
                        AssignmentSyncState::PendingRemove => ("待移除", c.warn_fg, true, "恢复"),
                        AssignmentSyncState::Unsupported => ("不支持", c.ink_3, false, ""),
                    };

                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(tokens.spacing.md)
                        .child(
                            h_flex()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                // 预留永久 6×6px 透明圆点槽位，切换同步态零条件插入偏移
                                .child(
                                    div()
                                        .size(px(6.0))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            div()
                                                .size(px(4.0))
                                                .bg(c.warn)
                                                .opacity(if has_warn_dot { 1.0 } else { 0.0 }),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_color(status_color)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(status_label),
                                ),
                        )
                        .child(
                            div()
                                .w(px_to_rems(32.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .opacity(0.0)
                                .group_hover(row_group.clone(), |s| s.opacity(1.0))
                                .text_color(c.ink)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(hover_action),
                        )
                        .into_any_element()
                };

                rows_box = rows_box.child(
                    h_flex()
                        .id(SharedString::from(format!(
                            "cap-drawer-agent-{}-{}",
                            tool_id, agent.agent_id
                        )))
                        .group(row_group)
                        .w_full()
                        .h(px_to_rems(36.0))
                        .px(tokens.spacing.xl)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .when(!is_unsupported, |el| {
                            el.hover(move |s| s.bg(c.hover_on(c.slab)))
                                .active(move |s| s.bg(c.pressed_on(c.slab)))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_click.update(cx, |s, cx| {
                                        s.toggle_tool_assignment(
                                            &agent_id_click,
                                            capability,
                                            &tool_id_click,
                                            cx,
                                        );
                                    });
                                })
                        })
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(
                                    svg()
                                        .path(agent_svg)
                                        .size(px_to_rems(14.0))
                                        .text_color(icon_color)
                                        .flex_shrink_0(),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "cap-drawer-agent-name-{}-{}",
                                            tool_id, agent.agent_id
                                        )),
                                        agent.name.clone(),
                                    )
                                    .role(tokens.typography.control)
                                    .color(name_color)
                                    .flex_1(),
                                ),
                        )
                        .child(right_el),
                );
            }
            assignment_section = assignment_section.child(rows_box);
        }

        // ---- C. 写入位置（智能保留文件名与末级键名 + 固定 76px 右对齐 已写入/预览变更 槽位） ----
        let write_targets: Vec<(&DemoAgent, AssignmentSyncState)> = managed_agents
            .iter()
            .filter_map(|agent| {
                let (state, _) = model.assignment_state(&agent.agent_id, row);
                match state {
                    AssignmentSyncState::Synced
                    | AssignmentSyncState::PendingWrite
                    | AssignmentSyncState::PendingRemove => Some((agent, state)),
                    AssignmentSyncState::Unassigned | AssignmentSyncState::Unsupported => None,
                }
            })
            .collect();

        let mut write_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child("写入位置"),
            );

        if write_targets.is_empty() {
            write_section = write_section.child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.control, &fonts)
                    .child("尚未分配给任何 Agent"),
            );
        } else {
            let mut locations = v_flex().w_full().gap(tokens.spacing.sm);
            for (agent, state) in write_targets {
                let (file_path, key_path) = agent_write_location(agent, row);
                let display_file = smart_truncate_path(&file_path, 38);
                let display_key = smart_truncate_key_path(&key_path, 36);
                let is_pending = matches!(
                    state,
                    AssignmentSyncState::PendingWrite | AssignmentSyncState::PendingRemove
                );
                let agent_id_diff = agent.agent_id.clone();
                let store_diff = self.store.clone();

                let trailing_status = div()
                    .w(px_to_rems(76.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(if is_pending {
                        div()
                            .id(SharedString::from(format!(
                                "cap-write-diff-{}-{}",
                                tool_id, agent.agent_id
                            )))
                            .px(tokens.spacing.xs)
                            .py(tokens.spacing.xxs)
                            .rounded(tokens.radius.sm)
                            .text_color(c.warn_fg)
                            .zp_text(tokens.typography.label, &fonts)
                            .hover(move |s| s.bg(c.warn_soft))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                store_diff
                                    .update(cx, |s, cx| s.open_agent_diff(&agent_id_diff, cx));
                            })
                            .child("预览变更")
                            .into_any_element()
                    } else {
                        div()
                            .px(tokens.spacing.xs)
                            .py(tokens.spacing.xxs)
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("已写入")
                            .into_any_element()
                    });

                locations = locations.child(
                    h_flex()
                        .id(SharedString::from(format!(
                            "cap-write-loc-{}-{}",
                            tool_id, agent.agent_id
                        )))
                        .w_full()
                        .items_start()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(tokens.spacing.xxs)
                                .child(
                                    h_flex()
                                        .min_w_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            svg()
                                                .path(agent_icon_path(&agent.agent_id))
                                                .size(px_to_rems(12.0))
                                                .text_color(c.ink_2)
                                                .flex_shrink_0(),
                                        )
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "cap-write-file-{}-{}",
                                                    tool_id, agent.agent_id
                                                )),
                                                display_file,
                                            )
                                            .full_text(file_path)
                                            .role(tokens.typography.mono)
                                            .color(c.ink_2)
                                            .flex_1(),
                                        ),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "cap-write-key-{}-{}",
                                            tool_id, agent.agent_id
                                        )),
                                        display_key,
                                    )
                                    .full_text(key_path)
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .pl(px_to_rems(16.0))
                                    .w_full(),
                                ),
                        )
                        .child(trailing_status),
                );
            }
            write_section = write_section.child(locations);
        }

        // ---- D. 内凹 bench 底栏（幽灵「移除服务」→ 武装后切 err_soft，固定宽度不挤动） ----
        let mut drawer = DetailDrawer::new("cap-detail-drawer", display_name)
            .icon_path(icon_path)
            .subtitle(source_detail)
            .content_key(SharedString::from(format!("single:{tool_id}")))
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .child(meta_section)
            .child(assignment_section)
            .child(write_section);

        if let Some(ref server) = mcp_server {
            let danger_action = DangerAction::DeleteMcpServer {
                id: server.id.clone(),
            };
            let armed = model.is_danger_armed(&danger_action);
            let delete_label = if armed {
                "确认移除"
            } else {
                "移除服务"
            };
            let footer_note = if armed {
                "再次点击将从网关配置中移除该服务"
            } else if !server.auth_headers.is_empty() || server.auth_pool.is_some() {
                "密钥由本机密钥池保管"
            } else {
                "由内置 MCP Hub 托管"
            };
            let note_color = if armed { c.err_fg } else { c.ink_3 };
            let store_delete = self.store.clone();
            let server_id = server.id.clone();

            let footer = h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .child(
                    OverflowTooltipText::new(
                        SharedString::from(format!("cap-footer-note-{server_id}")),
                        footer_note,
                    )
                    .role(tokens.typography.label)
                    .color(note_color)
                    .flex_1(),
                )
                .child(
                    ZpButton::new(SharedString::from(format!("cap-delete-mcp-{server_id}")))
                        .with_variant(if armed {
                            ZpButtonVariant::Danger
                        } else {
                            ZpButtonVariant::Ghost
                        })
                        .fixed_width(px(84.0))
                        .label(delete_label)
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_delete.update(cx, |s, cx| {
                                s.trigger_danger_action(danger_action.clone(), cx);
                            });
                        }),
                );
            drawer = drawer.footer(footer);
        }

        drawer
    }

    // ---------------------------------------------------------------- 5. Batch DetailDrawer (468px)

    fn render_batch_drawer(&self, closing: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let selected_ids = &model.capabilities_selected_ids;
        let selected_count = selected_ids.len();
        let subtitle = format_batch_subtitle(selected_ids);

        let summaries = model.capabilities_batch_summary();
        let mut all_skipped: Vec<(String, String, String, String)> = Vec::new();
        for summary in &summaries {
            for skip in &summary.eligibility.skipped {
                all_skipped.push((
                    summary.agent_id.clone(),
                    summary.agent_name.clone(),
                    skip.label.clone(),
                    skip.reason.clone(),
                ));
            }
        }

        // 批量分配 Agent 列表（严格遵循 Interaction Convention #2：不预选，点击整行单次执行，无常驻按钮）
        let mut agent_section = v_flex().w_full().border_b_1().border_color(c.line).child(
            div()
                .px(tokens.spacing.xl)
                .pt(tokens.spacing.lg)
                .pb(tokens.spacing.sm)
                .text_color(c.ink)
                .zp_text(tokens.typography.headline, &fonts)
                .child("批量分配到 Agent"),
        );

        if summaries.is_empty() {
            agent_section = agent_section.child(
                div()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("当前没有已接管的 Agent"),
            );
        } else {
            let mut rows_box = v_flex().w_full();
            for summary in summaries {
                let agent_id = summary.agent_id.clone();
                let agent_svg = agent_icon_path(&agent_id);
                let eligible = summary.eligibility.eligible_count;
                let assigned = summary.eligibility.assigned_count;
                let interactive = eligible > 0;
                let assign_next = assigned < eligible;
                let hover_action = if assign_next {
                    "全部分配"
                } else {
                    "全部移除"
                };

                let store_click = self.store.clone();
                let agent_id_click = agent_id.clone();
                let row_group = SharedString::from(format!("cap-batch-row-{agent_id}"));
                let icon_color = if assigned > 0 {
                    c.ink
                } else {
                    c.ink_3.opacity(0.45)
                };
                let name_color = if interactive { c.ink } else { c.ink_3 };

                rows_box = rows_box.child(
                    h_flex()
                        .id(SharedString::from(format!("cap-batch-agent-{agent_id}")))
                        .group(row_group.clone())
                        .w_full()
                        .h(px_to_rems(36.0))
                        .px(tokens.spacing.xl)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .when(interactive, |el| {
                            el.hover(move |s| s.bg(c.hover_on(c.slab)))
                                .active(move |s| s.bg(c.pressed_on(c.slab)))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_click.update(cx, |s, cx| {
                                        s.batch_assign_selected_to_agent(
                                            &agent_id_click,
                                            assign_next,
                                            cx,
                                        );
                                    });
                                })
                        })
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(
                                    svg()
                                        .path(agent_svg)
                                        .size(px_to_rems(14.0))
                                        .text_color(icon_color)
                                        .flex_shrink_0(),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "cap-batch-agent-name-{agent_id}"
                                        )),
                                        summary.agent_name,
                                    )
                                    .role(tokens.typography.control)
                                    .color(name_color)
                                    .flex_1(),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_baseline()
                                .gap(tokens.spacing.md)
                                .child(
                                    div()
                                        .text_color(if assigned > 0 { c.ink_2 } else { c.ink_3 })
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .zp_tabular_nums()
                                        .child(format!("{assigned} / {eligible}")),
                                )
                                .child(
                                    div()
                                        .w(px_to_rems(52.0))
                                        .flex_shrink_0()
                                        .flex()
                                        .justify_end()
                                        .map(|el| {
                                            if interactive {
                                                el.opacity(0.0)
                                                    .group_hover(row_group, |s| s.opacity(1.0))
                                                    .text_color(c.ink)
                                                    .zp_text(tokens.typography.label, &fonts)
                                                    .child(hover_action)
                                            } else {
                                                el.text_color(c.ink_3)
                                                    .zp_text(tokens.typography.label, &fonts)
                                                    .child("不支持")
                                            }
                                        }),
                                ),
                        ),
                );
            }
            agent_section = agent_section.child(rows_box);
        }

        // 明确列出全部不支持的跳过组合与原因（绝不静默跳过）
        let skipped_section = if all_skipped.is_empty() {
            None
        } else {
            let mut section = v_flex()
                .id("cap-batch-skipped-section")
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .flex_shrink_0()
                                .rounded(tokens.radius.full)
                                .bg(c.warn),
                        )
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.headline, &fonts)
                                .zp_tabular_nums()
                                .child(format!("已跳过（{} 项不支持）", all_skipped.len())),
                        ),
                );
            let mut list = v_flex().w_full().gap(tokens.spacing.sm);
            for (ix, (agent_id, agent_name, tool_label, reason)) in
                all_skipped.into_iter().enumerate()
            {
                list = list.child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xxs)
                        .child(
                            h_flex()
                                .w_full()
                                .items_baseline()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            svg()
                                                .path(agent_icon_path(&agent_id))
                                                .size(px_to_rems(12.0))
                                                .text_color(c.ink_3)
                                                .flex_shrink_0(),
                                        )
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "cap-batch-skip-agent-{ix}-{agent_id}"
                                                )),
                                                agent_name,
                                            )
                                            .role(tokens.typography.control)
                                            .color(c.ink_2)
                                            .flex_1(),
                                        ),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "cap-batch-skip-tool-{ix}-{agent_id}"
                                        )),
                                        tool_label,
                                    )
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .max_w(px_to_rems(180.0)),
                                ),
                        )
                        .child(
                            div()
                                .pl(px_to_rems(16.0))
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(reason),
                        ),
                );
            }
            section = section.child(list);
            Some(section)
        };

        let store_clear = self.store.clone();
        let pending_agent = primary_pending_agent_id(model);
        let has_pending = pending_agent.is_some();
        let store_diff = self.store.clone();

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                ZpButton::new("cap-batch-clear-selection")
                    .ghost()
                    .label("取消多选")
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        store_clear.update(cx, |s, cx| s.clear_capabilities_selection(cx));
                    }),
            )
            // 遵循 The Fixed Position Rule：预留固定占位宽度，用透明度显隐
            .child(
                div()
                    .w(px_to_rems(88.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .when(!has_pending, |el| el.opacity(0.0))
                    .child(
                        ZpButton::new("cap-batch-preview-diff")
                            .primary()
                            .label("预览变更")
                            .disabled(!has_pending)
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                if let Some(ref agent_id) = pending_agent {
                                    store_diff.update(cx, |s, cx| s.open_agent_diff(agent_id, cx));
                                }
                            }),
                    ),
            );

        let content_key = SharedString::from(format!("batch:{}", selected_ids.join(",")));
        let mut drawer =
            DetailDrawer::new("cap-detail-drawer", format!("已选 {selected_count} 项能力"))
                .subtitle(subtitle)
                .content_key(content_key)
                .closing(closing)
                .on_close(cx.listener(|this, _, window, cx| {
                    this.close_drawer_direct(window, cx);
                }))
                .child(agent_section)
                .footer(footer);

        if let Some(skipped) = skipped_section {
            drawer = drawer.child(skipped);
        }
        drawer
    }
}

impl Render for CapabilitiesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let rem_size = window.rem_size();

        // 仅在 1.4s 事件褪色窗口内由渲染帧平滑驱动，静止零后台计时器
        self.prune_finished_lit(cx);
        if self.has_any_active_lit(cx) && !cx.reduce_motion() {
            window.request_animation_frame();
        }

        let query = self.search_input.read(cx).value();
        let (total_rows, filtered_rows, drawer_open, active_snapshot) = {
            let model = self.store.read(cx).model();
            let total = model.matrix_rows().len();
            let filtered = filter_capability_rows(model, self.filter, query.as_ref());
            let snap = current_drawer_snapshot(model);
            (total, filtered, model.capabilities_drawer_open, snap)
        };

        let groups = grouped_capability_rows(&filtered_rows);
        let visible_ids = Rc::new(
            groups
                .iter()
                .flat_map(|(_, rows)| rows.iter().map(|r| r.assignment.id.clone()))
                .collect::<Vec<_>>(),
        );

        let list_body = if groups.is_empty() {
            self.render_empty_state(total_rows > 0, cx)
                .into_any_element()
        } else {
            let mut flat_items = flatten_capability_items(&groups);
            flat_items.push(CapListItem::BlankTail);

            let header_h = px_to_rems(GROUP_HEADER_HEIGHT_PX).to_pixels(rem_size);
            let row_h = tokens.height.list_row.to_pixels(rem_size);
            let tail_h = px_to_rems(LIST_BLANK_TAIL_HEIGHT_PX).to_pixels(rem_size);

            let mut total_list_height = px(0.0);
            let item_sizes: Vec<Size<Pixels>> = flat_items
                .iter()
                .map(|item| {
                    let h = match item {
                        CapListItem::GroupHeader { .. } => header_h,
                        CapListItem::Row(_) => row_h,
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
                                            CapListItem::Row(row) => {
                                                this.render_list_row(row, &visible_ids_rc, cx)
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
                // 列表下方兄弟空白区：点击关闭抽屉（绝不作为行的祖先，彻底杜绝冒泡吞并）
                .child(register_test_target(
                    div()
                        .id("capabilities-list-blank-area")
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_drawer_direct(window, cx);
                        })),
                ))
                .into_any_element()
        };

        // 由 gpui_kit::base::Presence 驱动抽屉进出场生命周期，彻底移除手动 background_executor timer
        let drawer_present = drawer_open && active_snapshot.is_some();
        if drawer_present {
            self.last_drawer_snapshot = active_snapshot.clone();
        }
        let drawer_dur = if drawer_present {
            tokens.motion.drawer_enter
        } else {
            tokens.motion.drawer_exit
        };
        let drawer_presence = Presence::new("cap-detail-drawer-host", drawer_present)
            .transition(Transition::new(drawer_dur).easing(tokens.motion.gpui_ease_drawer()))
            .sample(window, cx);

        let drawer_overlay = if drawer_present {
            match active_snapshot {
                Some(DrawerSnapshot::Batch) => {
                    Some(self.render_batch_drawer(false, cx).into_any_element())
                }
                Some(DrawerSnapshot::Single(row)) => Some(
                    self.render_single_drawer(&row, false, cx)
                        .into_any_element(),
                ),
                None => None,
            }
        } else if drawer_presence.should_render() {
            match self.last_drawer_snapshot.clone() {
                Some(DrawerSnapshot::Batch) => {
                    Some(self.render_batch_drawer(true, cx).into_any_element())
                }
                Some(DrawerSnapshot::Single(row)) => {
                    Some(self.render_single_drawer(&row, true, cx).into_any_element())
                }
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

// ============================================================================
// 纯函数辅助（供视图与单元测试共用）
// ============================================================================

/// 判断一行能力是否属于内置联网搜索分组（与天体仪及矩阵判定保持一致）。
pub fn is_search_capability(row: &MatrixRow) -> bool {
    row.capability == Capability::Mcp && SEARCH_TOOLS.iter().any(|(id, _)| *id == row.assignment.id)
}

/// 将矩阵行归类到 `MCP` / `联网搜索` / `Skills` 分组。
pub fn capability_group(row: &MatrixRow) -> CapabilityGroup {
    match row.capability {
        Capability::Skills => CapabilityGroup::Skills,
        Capability::Mcp if is_search_capability(row) => CapabilityGroup::Search,
        Capability::Mcp => CapabilityGroup::Mcp,
    }
}

/// 按 `MCP` / `联网搜索` / `Skills` 分组整理可见行（严格保留组内原始稳定顺序，过滤空组）。
pub fn grouped_capability_rows(rows: &[MatrixRow]) -> Vec<(CapabilityGroup, Vec<MatrixRow>)> {
    let mut out = Vec::new();
    for group in CapabilityGroup::ALL {
        let items: Vec<MatrixRow> = rows
            .iter()
            .filter(|row| capability_group(row) == group)
            .cloned()
            .collect();
        if !items.is_empty() {
            out.push((group, items));
        }
    }
    out
}

/// 按分类与关键词筛选能力行，严格保留原始列表顺序（状态变化不重排）。
pub fn filter_capability_rows(
    model: &DesktopModel,
    filter: CapabilityFilter,
    raw_query: &str,
) -> Vec<MatrixRow> {
    let query = raw_query.trim().to_lowercase();
    model
        .matrix_rows()
        .iter()
        .filter(|row| {
            if !filter.matches_row(row) {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            let name = capability_display_name(row, model).to_lowercase();
            let id = row.assignment.id.to_lowercase();
            let group_label = capability_group(row).label().to_lowercase();
            let source = capability_drawer_subtitle(row, model).to_lowercase();
            let row_sub = capability_row_subtitle(row, model).to_lowercase();
            name.contains(&query)
                || id.contains(&query)
                || group_label.contains(&query)
                || source.contains(&query)
                || row_sub.contains(&query)
        })
        .cloned()
        .collect()
}

/// 统计 `(至少被一个已接管 Agent 分配的能力数, 能力总数)`。
pub fn capability_assigned_counts(model: &DesktopModel) -> (usize, usize) {
    let total = model.matrix_rows().len();
    let assigned = model
        .matrix_rows()
        .iter()
        .filter(|row| is_row_assigned_to_any_managed(model, row))
        .count();
    (assigned, total)
}

/// 判断一项能力是否至少分配给了一个已接管且支持该能力的 Agent。
pub fn is_row_assigned_to_any_managed(model: &DesktopModel, row: &MatrixRow) -> bool {
    model.managed_agents().into_iter().any(|agent| {
        matches!(
            model
                .eligibility()
                .check(&agent.agent_id, row.capability, &row.assignment.id),
            EligibilityResult::Eligible
        ) && row.assignment.visible_to(Some(&agent.agent_id))
    })
}

/// 生成某项能力在目标 Agent 原生配置中的 `(配置文件路径, 写入键路径)`。
pub fn agent_write_location(agent: &DemoAgent, row: &MatrixRow) -> (String, String) {
    match row.capability {
        Capability::Mcp => {
            let file = agent
                .config_path
                .clone()
                .unwrap_or_else(|| format!("~/.config/{}/settings.json", agent.agent_id));
            let key = match agent.agent_id.as_str() {
                "zed" => format!("context_servers.{}", row.assignment.id),
                "codex" => format!("mcp_servers.{}", row.assignment.id),
                "opencode" => format!("mcp.{}", row.assignment.id),
                _ => format!("mcpServers.{}", row.assignment.id),
            };
            (file, key)
        }
        Capability::Skills => {
            let skills_root = agent
                .private_state
                .skills_dir
                .clone()
                .unwrap_or_else(|| format!("~/.{}/skills", agent.agent_id));
            let file = format!("{skills_root}/{}", row.assignment.id);
            (file, "SKILL.md".to_string())
        }
    }
}

/// 将本机 Skill 完整路径压缩为清晰可区分的相对路径（如 `skills/rust-review`）。
pub fn compact_skill_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_manifest = trimmed
        .strip_suffix("/SKILL.md")
        .or_else(|| trimmed.strip_suffix("/skill.md"))
        .unwrap_or(trimmed);
    if let Some(idx) = without_manifest.find("skills/") {
        return without_manifest[idx..].to_string();
    }
    without_manifest.to_string()
}

/// 智能截断 JSON / TOML 键路径：优先完整保留末级键名（如 `….my-unique-server`），
/// 极端超长单段则中部截断并保留可区分的尾部字符，绝不从末尾硬切掉末级键名。
#[must_use]
pub fn smart_truncate_key_path(key_path: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if key_path.chars().count() <= max_chars {
        return key_path.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }

    if let Some((prefix, tail)) = key_path.rsplit_once('.')
        && !tail.is_empty()
    {
        let tail_chars = tail.chars().count();
        // 优先保留尽量多的前缀字符 + `….` + 完整末级键
        if tail_chars + 2 <= max_chars {
            let head_budget = max_chars - tail_chars - 2;
            if head_budget >= 3 {
                let head: String = prefix.chars().take(head_budget).collect();
                return format!("{head}….{tail}");
            }
            return format!("….{tail}");
        }
    }

    // 单段超长或末级键本身超过预算：保留约 2/3 尾部区分后缀
    let chars: Vec<char> = key_path.chars().collect();
    let budget = max_chars - 1;
    let head_len = if budget >= 4 { budget / 3 } else { 0 };
    let tail_len = budget - head_len;
    let mut out = String::with_capacity(key_path.len());
    for &ch in &chars[..head_len] {
        out.push(ch);
    }
    out.push('…');
    for &ch in &chars[chars.len() - tail_len..] {
        out.push(ch);
    }
    out
}

fn flatten_capability_items(groups: &[(CapabilityGroup, Vec<MatrixRow>)]) -> Vec<CapListItem> {
    let cap = groups.iter().map(|(_, rows)| 1 + rows.len()).sum();
    let mut out = Vec::with_capacity(cap);
    for (group, rows) in groups {
        out.push(CapListItem::GroupHeader {
            group: *group,
            count: rows.len(),
        });
        for row in rows {
            out.push(CapListItem::Row(row.clone()));
        }
    }
    out
}

fn current_drawer_snapshot(model: &DesktopModel) -> Option<DrawerSnapshot> {
    if !model.capabilities_drawer_open {
        return None;
    }
    if model.capabilities_selected_ids.len() > 1 {
        Some(DrawerSnapshot::Batch)
    } else if model.capabilities_selected_ids.len() == 1 {
        model
            .find_matrix_row_by_id(&model.capabilities_selected_ids[0])
            .cloned()
            .map(DrawerSnapshot::Single)
    } else {
        None
    }
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

fn load_mode_short_label(mode: LoadMode) -> &'static str {
    match mode {
        LoadMode::Static => "常驻",
        LoadMode::Dynamic => "按需",
        _ => "常驻",
    }
}

fn format_batch_subtitle(selected_ids: &[String]) -> String {
    const MAX_LISTED: usize = 5;
    if selected_ids.len() <= MAX_LISTED {
        selected_ids.join("、")
    } else {
        let head = selected_ids[..MAX_LISTED].join("、");
        format!("{head} 等 {} 项", selected_ids.len())
    }
}

fn primary_pending_agent_id(model: &DesktopModel) -> Option<String> {
    model
        .pending_assignments()
        .first()
        .map(|p| p.agent_id.clone())
        .or_else(|| {
            model
                .managed_agents()
                .into_iter()
                .find(|a| a.pending_sync)
                .map(|a| a.agent_id.clone())
        })
}

fn capability_display_name(row: &MatrixRow, model: &DesktopModel) -> String {
    if !row.assignment.label.trim().is_empty() {
        return row.assignment.label.clone();
    }
    if row.capability == Capability::Skills
        && let Some(skill) = find_skill_meta(model, &row.assignment.id)
        && !skill.name.trim().is_empty()
    {
        return skill.name.clone();
    }
    if row.capability == Capability::Mcp
        && let Some(server) = find_mcp_server(model, &row.assignment.id)
        && !server.label.trim().is_empty()
    {
        return server.label.clone();
    }
    row.assignment.id.clone()
}

fn find_mcp_server<'a>(model: &'a DesktopModel, id: &str) -> Option<&'a McpServerInfo> {
    model.mcp_servers().iter().find(|s| s.id == id)
}

fn find_skill_meta<'a>(model: &'a DesktopModel, id: &str) -> Option<&'a DemoSkillMeta> {
    model.skills().iter().find(|s| s.id == id)
}

fn latest_mcp_trace_latency_ms(model: &DesktopModel, tool_id: &str) -> Option<u64> {
    model
        .trace_rows()
        .iter()
        .filter(|tr| tr.kind == "mcp" && tr.total_ms > 0)
        .filter(|tr| {
            tr.target == tool_id
                || tr.target.starts_with(&format!("{tool_id}/"))
                || tr.hops.iter().any(|h| {
                    h.target == "mcp"
                        && h.model
                            .as_deref()
                            .is_some_and(|m| m == tool_id || m.starts_with(&format!("{tool_id}/")))
                })
        })
        .max_by_key(|tr| tr.started_at_ms)
        .map(|tr| tr.total_ms)
}

/// 列表行副标题：展示真实命令 / URL / 紧凑相对技能路径（不再重复无意义的 `MCP` / `Skill` 标签）。
pub fn capability_row_subtitle(row: &MatrixRow, model: &DesktopModel) -> String {
    match row.capability {
        Capability::Mcp => {
            if is_search_capability(row) {
                if row.assignment.id == "web_search" {
                    let sources: Vec<&str> = model
                        .mcp_search()
                        .sources
                        .iter()
                        .filter(|s| s.enabled)
                        .map(|s| s.id.as_str())
                        .collect();
                    if !sources.is_empty() {
                        return format!("mcp-hub/web_search ({})", sources.join(", "));
                    }
                }
                format!("{}/{}", row.plugin_id, row.assignment.id)
            } else if let Some(peer) = row.assignment.id.strip_prefix(PEER_PREFIX) {
                format!("peer:{peer}")
            } else if let Some(server) = find_mcp_server(model, &row.assignment.id) {
                strip_url_scheme(&server.url)
            } else {
                format!("{}/{}", row.plugin_id, row.assignment.id)
            }
        }
        Capability::Skills => {
            let full = find_skill_meta(model, &row.assignment.id)
                .map(|s| s.source_path.as_str())
                .unwrap_or("");
            if full.is_empty() {
                format!("skills/{}", row.assignment.id)
            } else {
                compact_skill_path(full)
            }
        }
    }
}

fn capability_drawer_subtitle(row: &MatrixRow, model: &DesktopModel) -> String {
    match row.capability {
        Capability::Mcp => {
            if is_search_capability(row) {
                format!("{}/{}", row.plugin_id, row.assignment.id)
            } else if let Some(peer) = row.assignment.id.strip_prefix(PEER_PREFIX) {
                format!("peer:{peer}")
            } else if let Some(server) = find_mcp_server(model, &row.assignment.id) {
                server.url.clone()
            } else {
                format!("{}/{}", row.plugin_id, row.assignment.id)
            }
        }
        Capability::Skills => find_skill_meta(model, &row.assignment.id)
            .map(|s| s.source_path.clone())
            .unwrap_or_else(|| format!("~/.zenpie/skills/{}/SKILL.md", row.assignment.id)),
    }
}

fn strip_url_scheme(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed)
        .to_string()
}

// ============================================================================
// 单元测试与 GPUI 无头交互集成测试
// ============================================================================

#[cfg(test)]
mod tests {
    use gpui_kit::test::{ClickOptions, TestWindowExt as _};
    use gpui_kit::{Bounds, Modifiers, Pixels, WindowBounds, WindowOptions, point, size};

    use super::*;
    use crate::demo::{DemoDataset, DemoMode};
    use crate::theme::{apply_theme, register_fonts};
    use crate::tokens::{ThemeMode, size as win_size};
    use crate::ui::components::AgentChipState;
    use crate::ui::shell::NavTab;
    use crate::ui::state::{AssignmentToggleOutcome, DangerClickOutcome};

    #[test]
    fn filter_groups_and_subtitles_preserve_order_and_distinguish_paths() {
        let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
        let (assigned, total) = capability_assigned_counts(&model);
        assert!(total >= 8);
        assert!(assigned > 0 && assigned < total);

        let all = filter_capability_rows(&model, CapabilityFilter::All, "");
        assert_eq!(all.len(), total);

        let mcp = filter_capability_rows(&model, CapabilityFilter::Mcp, "");
        let search = filter_capability_rows(&model, CapabilityFilter::Search, "");
        let skills = filter_capability_rows(&model, CapabilityFilter::Skills, "");
        assert!(!mcp.is_empty());
        assert!(!search.is_empty());
        assert!(!skills.is_empty());
        assert_eq!(mcp.len() + search.len() + skills.len(), total);
        assert!(
            mcp.iter()
                .all(|r| capability_group(r) == CapabilityGroup::Mcp)
        );
        assert!(
            search
                .iter()
                .all(|r| capability_group(r) == CapabilityGroup::Search)
        );
        assert!(
            skills
                .iter()
                .all(|r| capability_group(r) == CapabilityGroup::Skills)
        );

        // 分组顺序固定为 MCP -> 联网搜索 -> Skills
        let groups = grouped_capability_rows(&all);
        let group_kinds: Vec<CapabilityGroup> = groups.iter().map(|(g, _)| *g).collect();
        assert_eq!(
            group_kinds,
            vec![
                CapabilityGroup::Mcp,
                CapabilityGroup::Search,
                CapabilityGroup::Skills
            ]
        );

        // 技能路径压缩后保留唯一目录名，避免截断成相同前缀
        assert_eq!(
            compact_skill_path("~/.zenpie/data/skills/rust-review/SKILL.md"),
            "skills/rust-review"
        );
        let skill_sub = capability_row_subtitle(&skills[0], &model);
        assert!(skill_sub.starts_with("skills/"), "实际副标题: {skill_sub}");

        // 写入位置准确映射不同 Agent 的配置键
        let claude = model.find_agent("claude").expect("claude agent");
        let zed = model.find_agent("zed").expect("zed agent");
        let codex = model.find_agent("codex").expect("codex agent");
        let ctx_row = model.find_matrix_row_by_id("context7").expect("context7");
        assert_eq!(
            agent_write_location(claude, ctx_row).1,
            "mcpServers.context7"
        );
        assert_eq!(
            agent_write_location(zed, ctx_row).1,
            "context_servers.context7"
        );
        assert_eq!(
            agent_write_location(codex, ctx_row).1,
            "mcp_servers.context7"
        );

        let filtered = filter_capability_rows(&model, CapabilityFilter::All, "context7");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].assignment.id, "context7");

        let miss = filter_capability_rows(&model, CapabilityFilter::All, "__no_such_tool__");
        assert!(miss.is_empty());

        // 批量副标题使用顿号分隔（绝不出现 `·` 中点拼接）
        let sub_short = format_batch_subtitle(&["context7".into(), "github".into()]);
        assert_eq!(sub_short, "context7、github");
        assert!(!sub_short.contains('·'));
        let sub_long = format_batch_subtitle(&[
            "a".into(),
            "b".into(),
            "c".into(),
            "d".into(),
            "e".into(),
            "f".into(),
        ]);
        assert_eq!(sub_long, "a、b、c、d、e 等 6 项");
        assert!(!sub_long.contains('·'));

        // 键路径智能截断：保留完整末级键名，绝不截掉尾部标识
        assert_eq!(
            smart_truncate_key_path("mcpServers.context7", 36),
            "mcpServers.context7"
        );
        let long_key = "context_servers.acme-enterprise-observability-server-042";
        let truncated_key = smart_truncate_key_path(long_key, 36);
        assert!(truncated_key.chars().count() <= 36);
        assert!(
            truncated_key.ends_with("-042"),
            "截断后应保留尾部区分标识，实际: {truncated_key}"
        );
        let dotted_key = "very_long_section_namespace.my-target-mcp";
        let truncated_dotted = smart_truncate_key_path(dotted_key, 24);
        assert!(truncated_dotted.chars().count() <= 24);
        assert!(
            truncated_dotted.ends_with(".my-target-mcp"),
            "点分键路径应保留完整末级键名，实际: {truncated_dotted}"
        );
    }

    #[gpui_kit::test]
    fn capabilities_view_renders_normal_worst_case_and_min_window_cleanly(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        // 1. Normal 数据集 + 960x640 最小窗口
        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let store_for_win = store.clone();
        let min_size = size(
            Pixels::from(win_size::MIN_WINDOW.0),
            Pixels::from(win_size::MIN_WINDOW.1),
        );
        let win = cx.open_window(min_size, |window, cx| {
            CapabilitiesView::new(store_for_win, window, cx)
        });

        let mut vcx = gpui_kit::VisualTestContext::from_window(win.into(), cx);
        let view = win.root(&mut vcx).expect("capabilities root entity");

        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(view.read(cx).filter(), CapabilityFilter::All);
            assert!(view.read(cx).visible_rows(cx).len() >= 8);
        });

        // 2. WorstCase 压力数据集 + 深色主题
        cx.update(|cx| {
            apply_theme(ThemeMode::Dark, cx);
        });
        let worst_store =
            cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Capabilities, cx));
        let (worst_view, worst_vcx) =
            cx.add_window_view(|window, cx| CapabilitiesView::new(worst_store.clone(), window, cx));
        worst_vcx.update(|window, cx| {
            let first_id = worst_view.read(cx).visible_ids(cx)[0].clone();
            worst_store.update(cx, |s, cx| s.click_capability_row(&first_id, cx));
            window.draw(cx).clear(cx);
            assert!(worst_store.read(cx).model().capabilities_drawer_open);
        });
    }

    #[gpui_kit::test]
    fn capabilities_inline_intake_load_mode_and_fade_intensity_work(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let (view, vcx) =
            cx.add_window_view(|window, cx| CapabilitiesView::new(store.clone(), window, cx));

        vcx.update(|window, cx| {
            // 1. 行内 JSON 导入校验：无效 JSON 给出错误反馈，合法 mcpServers JSON 识别并清空输入框
            let intake = view.read(cx).intake_input().clone();
            intake.update(cx, |state, cx| {
                state.set_value("{invalid", window, cx);
            });
            view.update(cx, |v, cx| v.submit_intake(window, cx));
            assert_eq!(
                view.read(cx).intake_feedback().map(|(_, t)| t),
                Some(StatusTone::Err)
            );
            window.draw(cx).clear(cx);

            intake.update(cx, |state, cx| {
                state.set_value(
                    r#"{"mcpServers":{"notion":{"url":"https://mcp.notion.com/mcp"}}}"#,
                    window,
                    cx,
                );
            });
            view.update(cx, |v, cx| v.submit_intake(window, cx));
            assert_eq!(
                view.read(cx).intake_feedback().map(|(_, t)| t),
                Some(StatusTone::Live)
            );
            assert!(view.read(cx).intake_input().read(cx).value().is_empty());

            // 2. 加载方式（常驻 / 按需）交互切换
            let ctx_row = store
                .read(cx)
                .model()
                .find_matrix_row_by_id("context7")
                .expect("context7")
                .clone();
            assert_eq!(
                view.read(cx).effective_load_mode(&ctx_row),
                LoadMode::Static
            );
            view.update(cx, |v, cx| {
                v.set_load_mode("context7", LoadMode::Dynamic, cx)
            });
            assert_eq!(
                view.read(cx).effective_load_mode(&ctx_row),
                LoadMode::Dynamic
            );

            // 3. 测试连通点亮 1.4s 褪色强度读数
            store.update(cx, |s, cx| s.click_capability_row("context7", cx));
            view.update(cx, |v, cx| v.trigger_mcp_test("context7", cx));
            let initial_intensity = {
                let model = store.read(cx).model();
                view.read(cx).event_lit_intensity_for(model, "mcp:context7")
            };
            assert!(
                initial_intensity > 0.8,
                "刚测试连通时亮起强度应接近 1.0，实际 {initial_intensity}"
            );
            window.draw(cx).clear(cx);
        });
    }

    #[gpui_kit::test]
    fn capabilities_agent_strip_toggle_and_unsupported_reason_sync_with_store(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let (_view, vcx) =
            cx.add_window_view(|window, cx| CapabilitiesView::new(store.clone(), window, cx));

        vcx.update(|window, cx| {
            let initial_pending = store.read(cx).model().pending_write_count();

            // 1. 切换 pi 对 github (MCP) 的分配 -> 进入 PendingWrite，与工作台共享真源
            let toggled = store.update(cx, |s, cx| {
                s.toggle_tool_assignment("pi", Capability::Mcp, "github", cx)
            });
            assert!(matches!(
                toggled,
                AssignmentToggleOutcome::Toggled {
                    assigned: true,
                    sync_state: AssignmentSyncState::PendingWrite,
                    ..
                }
            ));
            assert_eq!(
                store.read(cx).model().pending_write_count(),
                initial_pending + 1
            );

            // 2. Zed 对 Skills 必须显式给出不支持原因（绝不静默禁用/修改）
            let skill_row = store
                .read(cx)
                .model()
                .find_matrix_row_by_id("rust-review")
                .expect("normal 数据集应包含 rust-review")
                .clone();
            let chips = store.read(cx).model().capability_agent_chips(&skill_row);
            let zed_chip = chips
                .iter()
                .find(|chip| chip.id.as_ref() == "zed")
                .expect("已接管 Agent 条应包含 zed");
            match &zed_chip.state {
                AgentChipState::Unsupported(reason) => {
                    assert!(reason.contains("Zed"), "应显式包含 Zed 不支持原因");
                }
                other => panic!("期望 Zed Skill 芯片为 Unsupported，实际为 {other:?}"),
            }
            // 未接管的 dsh 不应占 AgentStrip 位置（Interaction Convention #7）
            assert!(!chips.iter().any(|chip| chip.id.as_ref() == "dsh"));

            // 打开 rust-review 单选抽屉渲染不支持原因
            store.update(cx, |s, cx| s.click_capability_row("rust-review", cx));
            window.draw(cx).clear(cx);
            assert!(store.read(cx).model().capabilities_drawer_open);

            // 3. 测试 MCP 连通点亮 1.4s live 延迟 + 二次点击删除远程 MCP 服务
            store.update(cx, |s, cx| {
                s.click_capability_row("context7", cx);
                s.test_mcp_server("context7", cx);
            });
            {
                let model = store.read(cx).model();
                assert!(model.mcp_test_result("context7").is_some_and(|r| r.ok));
                assert!(model.is_event_lit("mcp:context7", model.now_ms()));
            }
            window.draw(cx).clear(cx);

            let del = DangerAction::DeleteMcpServer {
                id: "context7".to_string(),
            };
            let first = store.update(cx, |s, cx| s.trigger_danger_action(del.clone(), cx));
            assert!(matches!(first, DangerClickOutcome::Armed(_)));
            assert!(
                store
                    .read(cx)
                    .model()
                    .find_matrix_row_by_id("context7")
                    .is_some()
            );
            window.draw(cx).clear(cx);

            let second = store.update(cx, |s, cx| s.trigger_danger_action(del, cx));
            assert!(matches!(second, DangerClickOutcome::Confirmed(_)));
            assert!(
                store
                    .read(cx)
                    .model()
                    .find_matrix_row_by_id("context7")
                    .is_none()
            );
            window.draw(cx).clear(cx);
        });
    }

    #[gpui_kit::test]
    fn capabilities_multi_select_batch_drawer_never_preselects_and_lists_skipped(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let (view, vcx) =
            cx.add_window_view(|window, cx| CapabilitiesView::new(store.clone(), window, cx));

        vcx.update(|window, cx| {
            let visible = view.read(cx).visible_ids(cx);
            let pending_before = store.read(cx).model().pending_write_count();

            // 多选 MCP + Skill 进入批量抽屉：绝不预选或自动改动分配状态
            store.update(cx, |s, cx| {
                s.select_single("context7", cx);
                s.select_range("rust-review", &visible, cx);
            });
            window.draw(cx).clear(cx);

            {
                let model = store.read(cx).model();
                assert!(model.is_capabilities_batch_mode());
                assert!(model.capabilities_drawer_open);
                assert_eq!(
                    model.pending_write_count(),
                    pending_before,
                    "进入批量模式绝不能预选或自动修改任何分配"
                );
                let summaries = model.capabilities_batch_summary();
                let zed = summaries
                    .iter()
                    .find(|row| row.agent_id == "zed")
                    .expect("批量汇总应包含 Zed");
                assert!(
                    !zed.eligibility.skipped.is_empty(),
                    "批量抽屉必须显式列出 Zed 跳过的 Skills 及原因"
                );
            }

            // 显式点击一次后执行批量分配，跳过组合被报告
            let report = store.update(cx, |s, cx| {
                s.batch_assign_selected_to_agent("zed", true, cx)
            });
            assert!(!report.skipped.is_empty());
            window.draw(cx).clear(cx);

            // 点击预览变更跨页跳转至工作台并打开对应 Agent 的 Sync Diff 模态
            let target_agent =
                primary_pending_agent_id(store.read(cx).model()).expect("应存在待写入 Agent");
            store.update(cx, |s, cx| s.open_agent_diff(&target_agent, cx));
            {
                let model = store.read(cx).model();
                assert_eq!(model.active_tab, NavTab::Workbench);
                assert!(model.sync_diff_modal.is_some());
            }
        });
    }

    #[gpui_kit::test]
    fn capabilities_empty_filter_clears_and_empty_dataset_renders(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let (view, vcx) =
            cx.add_window_view(|window, cx| CapabilitiesView::new(store.clone(), window, cx));

        vcx.update(|window, cx| {
            let input = view.read(cx).search_input().clone();
            input.update(cx, |state, cx| {
                state.set_value("zzzz-nonexistent", window, cx);
            });
            view.update(cx, |v, cx| v.set_filter(CapabilityFilter::Skills, cx));
            window.draw(cx).clear(cx);
            assert!(view.read(cx).visible_rows(cx).is_empty());

            // 点击「清除筛选」后恢复全部能力
            view.update(cx, |v, cx| v.clear_filters(window, cx));
            window.draw(cx).clear(cx);
            assert_eq!(view.read(cx).filter(), CapabilityFilter::All);
            assert!(view.read(cx).search_input().read(cx).value().is_empty());
            assert!(!view.read(cx).visible_rows(cx).is_empty());
        });

        // 零数据空状态渲染验证
        let empty_store = cx.new(|cx| {
            DesktopStore::from_demo_dataset(DemoDataset::empty(), NavTab::Capabilities, cx)
        });
        let (empty_view, empty_vcx) =
            cx.add_window_view(|window, cx| CapabilitiesView::new(empty_store.clone(), window, cx));
        empty_vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(empty_view.read(cx).visible_rows(cx).is_empty());
        });
    }

    #[gpui_kit::test]
    async fn capabilities_real_click_opens_drawer_supports_multiselect_and_blank_area_closes(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let store_clone = store.clone();
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| CapabilitiesView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open capabilities real-click test window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(!store.read(cx).model().capabilities_drawer_open);
            assert!(window.try_find("cap-drawer-host").is_none());
            // 静止态零活跃褪色事件，不会请求持续动画帧或后台计时器
            assert!(!view.read(cx).has_any_active_lit(cx));

            // 1. 真实鼠标点击渲染出的 cap-row-mcp-context7：必须打开 468px 详情抽屉，严禁冒泡到空白区自杀关闭
            window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
            {
                let model = store.read(cx).model();
                assert!(
                    model.capabilities_drawer_open,
                    "真实点击能力行后抽屉必须保持打开（不得被父容器冒泡关闭）"
                );
                assert_eq!(model.capabilities_selected_ids, vec!["context7"]);
            }
            assert!(
                window.try_find("cap-drawer-host").is_some(),
                "468px 抽屉宿主元素应在点击后渲染"
            );

            // 2. 抽屉打开状态下真实点击另一行：原地切换且抽屉继续保持打开
            window.click_at("cap-row-mcp-github", point(px(80.0), px(28.0)), cx);
            {
                let model = store.read(cx).model();
                assert!(model.capabilities_drawer_open);
                assert_eq!(model.capabilities_selected_ids, vec!["github"]);
            }

            // 3. Shift + 真实点击第三行：进入多选批量抽屉，抽屉仍保持打开
            window.click_with_options(
                "cap-row-mcp-postgres-ro",
                ClickOptions::new()
                    .with_offset(point(px(80.0), px(28.0)))
                    .with_modifiers(Modifiers::shift()),
                cx,
            );
            {
                let model = store.read(cx).model();
                assert!(
                    model.capabilities_drawer_open,
                    "Shift 多选真实点击后批量抽屉必须保持打开"
                );
                assert!(model.is_capabilities_batch_mode());
                assert!(model.capabilities_selected_ids.len() >= 2);
            }

            // 4. 真实点击列表下方兄弟空白区：干净关闭抽屉并将焦点归还视图
            window.click_at(
                "capabilities-list-blank-area",
                point(px(80.0), px(20.0)),
                cx,
            );
            assert!(
                !store.read(cx).model().capabilities_drawer_open,
                "点击列表空白区后抽屉应关闭"
            );
            assert!(view.read(cx).focus_handle(cx).is_focused(window));

            // 5. 再次单击打开，再单击同一行可原地切换关闭
            window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
            assert!(store.read(cx).model().capabilities_drawer_open);
            window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
            assert!(!store.read(cx).model().capabilities_drawer_open);

            // 6. 分组头严格对齐 4px 网格 32px，且行内导入反馈悬浮药丸绝不挤动输入框宽度（Fixed Position P10）
            let mcp_group_bounds = window.find("cap-group-mcp").bounds();
            assert_eq!(
                mcp_group_bounds.size.height,
                px(GROUP_HEADER_HEIGHT_PX),
                "分组头高度应对齐 4px 网格 32px"
            );
            let input_width_before = window
                .find("capabilities-intake-input-wrap")
                .bounds()
                .size
                .width;
            window.click("capabilities-intake-submit-wrap", cx);
            assert!(view.read(cx).intake_feedback().is_some());
            assert!(window.try_find("capabilities-intake-feedback").is_some());
            let input_width_after = window
                .find("capabilities-intake-input-wrap")
                .bounds()
                .size
                .width;
            assert_eq!(
                input_width_before, input_width_after,
                "展示导入反馈悬浮药丸前后输入框宽度不得变化"
            );
            window.click("capabilities-intake-feedback", cx);
            assert!(view.read(cx).intake_feedback().is_none());
            assert!(window.try_find("capabilities-intake-feedback").is_none());

            // 7. Cmd/Ctrl + 真实点击多选增减，批量抽屉保持打开
            window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
            assert!(store.read(cx).model().capabilities_drawer_open);
            window.click_with_options(
                "cap-row-mcp-linear-docs",
                ClickOptions::new()
                    .with_offset(point(px(80.0), px(28.0)))
                    .with_modifiers(Modifiers::secondary_key(cx)),
                cx,
            );
            {
                let model = store.read(cx).model();
                assert!(model.capabilities_drawer_open);
                assert!(model.is_capabilities_batch_mode());
                assert_eq!(model.capabilities_selected_ids.len(), 2);
            }
            window.click_at(
                "capabilities-list-blank-area",
                point(px(80.0), px(20.0)),
                cx,
            );
            assert!(!store.read(cx).model().capabilities_drawer_open);
        })
        .expect("run capabilities real-click integration test");

        // 8. WorstCase（210+ 项）虚拟化验证：仅挂载可见视口行，尾部离屏行不渲染，且首行真实点击打开抽屉
        let worst_store =
            cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Capabilities, cx));
        let worst_store_clone = worst_store.clone();
        let (worst_handle, worst_view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1200.0), px(720.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| {
                        cx.new(|cx| CapabilitiesView::new(worst_store_clone, window, cx))
                    },
                )
            })
            .await
            .expect("open worst-case virtualized capabilities window");

        cx.update_window(worst_handle, |_, window, cx| {
            window.render_frame(cx);
            let rows = worst_view.read(cx).visible_rows(cx);
            assert!(rows.len() > 100, "WorstCase 应包含 100+ 项能力以验证虚拟化");
            let first = &rows[0];
            let last = rows.last().expect("non-empty worst-case rows");
            let first_id = format!(
                "cap-row-{}-{}",
                first.capability.slot(),
                first.assignment.id
            );
            let last_id = format!("cap-row-{}-{}", last.capability.slot(), last.assignment.id);
            assert!(
                window
                    .try_find(SharedString::from(first_id.clone()))
                    .is_some(),
                "可见首行应挂载在虚拟列表中"
            );
            assert!(
                window.try_find(SharedString::from(last_id)).is_none(),
                "离屏尾行不应被虚拟列表提前渲染"
            );

            window.click_at(SharedString::from(first_id), point(px(80.0), px(28.0)), cx);
            assert!(
                worst_store.read(cx).model().capabilities_drawer_open,
                "虚拟化列表真实点击首行后抽屉应打开"
            );
        })
        .expect("run worst-case virtualization real-click test");
    }
}
