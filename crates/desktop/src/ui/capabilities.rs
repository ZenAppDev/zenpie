//! ZenPie 能力页视图（`CapabilitiesView`）。
//!
//! 严格对齐 `DESIGN.md` 与 `PRODUCT.md`：
//! - 86px 实材质 `PageHead`：分子 24px Geist Pixel Square 读数 + 11px `ink-3` 分母/单位（`/ N 已启用`），
//!   两组键值（`接管的 Agent X / Y`、`待写入 N 处`），右侧 4 档无计数下划线分段（`全部` / `MCP` / `联网搜索` / `Skills`）
//!   与紧凑 24px `FilterInput`；
//! - 页头正下方 44px 无边框行内导入条（`ZpInputVariant::Inline` + `添加服务` 小按钮 + 底部 1px `line` 发丝线）；
//! - 分组列表（`MCP` / `联网搜索` / `Skills`）：30px 分组头 + 56px `ListRow`，左侧采用 LobeHub 单色 SVG 图标，
//!   副标题展示真实命令 / URL / 紧凑相对技能路径，名称右侧为无框单色 SVG `AgentStrip`（抽屉打开时仍可见），
//!   行尾右对齐 `常驻` / `按需` 与延迟读数（1.4s `event_lit_intensity()` 平滑褪色）；
//! - 原生桌面多选：单击、`⌘+单击`、`Shift+单击`、方向键 `↑↓`、`Enter` 开抽屉、`Esc` 关抽屉；
//! - 468px 右侧动画 `DetailDrawer`（无遮罩，列表保持可点，原地淡入切换，180ms 退场）：
//!   - 单选态：顶部横向 `cp-meta` 条（类型 | 延迟 + 测活 | 加载方式 `常驻`/`按需` 切换）、可点击 36px Agent 行
//!     （无框单色 SVG + 悬停显现 `分配`/`移除`）、独立 `写入位置`（精准配置文件与 JSON/TOML 键路径 + `预览 Diff`）、
//!     内凹 `bench` 底栏固定宽度二次确认 `移除服务`（未武装为幽灵按钮，武装后切换 `err-soft`）；
//!   - 多选批量态（`Interaction Convention #2` 绝不预选）：副标题列出实际选中工具名、可点击 36px Agent 行
//!     （无框单色 SVG + 等宽 `2 / 4` + 悬停显现 `全部分配`/`全部移除`），明确列出全部跳过原因。

use std::collections::HashMap;
use std::fmt;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, AsyncApp, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, MouseButton, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled, Subscription, Task, Window, actions,
    div, px, svg,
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
    AgentStrip, DetailDrawer, FilterInput, ListRow, PageHead, PageHeadKv, SegmentItem,
    SegmentedUnderline, StatusTone, ZpButton, ZpButtonVariant, ZpInput,
};
use crate::ui::state::{
    DangerAction, DesktopModel, DesktopStore, EVENT_LIT_DURATION_MS, SystemSection,
};

const CAPABILITIES_KEY_CONTEXT: &str = "ZenPieCapabilities";
const LIVE_FADE_TICK_MS: u64 = 33;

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

#[derive(Debug, Clone)]
enum DrawerSnapshot {
    Single(MatrixRow),
    Batch,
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
    live_fade_task: Option<Task<()>>,
    was_drawer_open: bool,
    last_drawer_snapshot: Option<DrawerSnapshot>,
    closing_drawer: Option<DrawerSnapshot>,
    drawer_close_task: Option<Task<()>>,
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

        let initial_open = store.read(cx).model().capabilities_drawer_open;
        let initial_snapshot = current_drawer_snapshot(store.read(cx).model());

        let mut view = Self {
            store: store.clone(),
            filter: CapabilityFilter::All,
            search_input,
            intake_input,
            intake_feedback: None,
            load_mode_overrides: HashMap::new(),
            lit_started_at: HashMap::new(),
            live_fade_task: None,
            was_drawer_open: initial_open,
            last_drawer_snapshot: initial_snapshot,
            closing_drawer: None,
            drawer_close_task: None,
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
                self.lit_started_at
                    .insert("intake:ok".to_string(), Instant::now());
                self.ensure_live_fade_loop(cx);
                cx.notify();
            }
            Err(err) => {
                self.intake_feedback = Some((SharedString::from(err), StatusTone::Err));
                cx.notify();
            }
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

    /// 触发指定 MCP 服务的连通性测活，并立即启动 1.4s `live` 平滑褪色循环。
    pub fn trigger_mcp_test(&mut self, server_id: &str, cx: &mut Context<Self>) {
        self.lit_started_at
            .insert(format!("mcp:{server_id}"), Instant::now());
        self.store
            .update(cx, |s, cx| s.test_mcp_server(server_id, cx));
        self.ensure_live_fade_loop(cx);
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

    /// 使用方向键按当前显示顺序移动选择（仅移动选择，不主动打开抽屉）。
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> Option<String> {
        let visible = self.visible_ids(cx);
        self.store
            .update(cx, |s, cx| s.move_selection(delta, &visible, cx))
    }

    /// 打开能力详情 / 批量抽屉（回车触发）。
    pub fn open_drawer(&mut self, cx: &mut Context<Self>) {
        self.store
            .update(cx, |s, cx| s.open_capabilities_drawer(cx));
    }

    /// 关闭能力详情 / 批量抽屉并归还焦点。
    pub fn close_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handled = self.store.update(cx, |s, cx| s.handle_escape(cx));
        if handled {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// 计算指定事件键当前的 1.4s 褪色强度（`1.0` 刚亮起 → `0.0` 褪回中性色）。
    pub fn event_lit_intensity_for(&self, model: &DesktopModel, key: &str) -> f32 {
        if key == "intake:ok" {
            return self
                .lit_started_at
                .get(key)
                .map_or(0.0, |started| local_instant_intensity(*started));
        }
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

        if is_open {
            self.closing_drawer = None;
            self.drawer_close_task = None;
            if snapshot.is_some() {
                self.last_drawer_snapshot = snapshot;
            }
        } else if self.was_drawer_open {
            if !cx.reduce_motion()
                && let Some(prev) = self.last_drawer_snapshot.clone()
            {
                let exit_dur = zp_tokens(cx).motion.drawer_exit;
                self.closing_drawer = Some(prev);
                self.drawer_close_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                    cx.background_executor().timer(exit_dur).await;
                    let _ = this.update(cx, |view, cx| {
                        view.closing_drawer = None;
                        view.drawer_close_task = None;
                        cx.notify();
                    });
                }));
            } else {
                self.closing_drawer = None;
                self.drawer_close_task = None;
            }
        }
        self.was_drawer_open = is_open;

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

        if self.has_any_active_lit(cx) {
            self.ensure_live_fade_loop(cx);
        }
    }

    fn has_any_active_lit(&self, cx: &App) -> bool {
        let model = self.store.read(cx).model();
        if self.event_lit_intensity_for(model, "intake:ok") > 0.0 {
            return true;
        }
        model
            .mcp_servers()
            .iter()
            .any(|s| self.event_lit_intensity_for(model, &format!("mcp:{}", s.id)) > 0.0)
    }

    fn prune_finished_lit(&mut self, cx: &App) {
        let model = self.store.read(cx).model();
        let expired: Vec<String> = self
            .lit_started_at
            .keys()
            .filter(|k| self.event_lit_intensity_for(model, k) <= 0.0)
            .cloned()
            .collect();
        for key in expired {
            self.lit_started_at.remove(&key);
        }
    }

    fn ensure_live_fade_loop(&mut self, cx: &mut Context<Self>) {
        if self.live_fade_task.is_some() || !self.has_any_active_lit(cx) {
            return;
        }
        let step_ms = if cx.reduce_motion() {
            EVENT_LIT_DURATION_MS + 16
        } else {
            LIVE_FADE_TICK_MS
        };
        self.live_fade_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(step_ms))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        view.prune_finished_lit(cx);
                        cx.notify();
                        if view.has_any_active_lit(cx) {
                            true
                        } else {
                            view.live_fade_task = None;
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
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
        let model = self.store.read(cx).model();
        let intake_lit = self.event_lit_intensity_for(model, "intake:ok");

        let feedback_el = self.intake_feedback.as_ref().map(|(msg, tone)| {
            let fg = match tone {
                StatusTone::Err => c.err_fg,
                StatusTone::Warn => c.warn_fg,
                StatusTone::Live => {
                    let alpha = ease_out_cubic(intake_lit);
                    if alpha > 0.01 {
                        c.ink_3.blend(c.live_fg.opacity(alpha))
                    } else {
                        c.ink_3
                    }
                }
                StatusTone::Neutral => c.ink_3,
            };
            let tip = msg.clone();
            div()
                .id("capabilities-intake-feedback")
                .max_w(px_to_rems(280.0))
                .truncate()
                .text_color(fg)
                .zp_text(tokens.typography.label, &fonts)
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(msg.clone())
        });

        h_flex()
            .id("capabilities-intake-bar")
            .w_full()
            .h(tokens.height.topbar)
            .flex_shrink_0()
            .bg(c.slab)
            .items_center()
            // 左侧 8px 补齐 ZpInput::inline 内置 16px 内边距，使文字严格对齐全局 24px 边距线
            .child(
                div()
                    .w(tokens.spacing.sm)
                    .h_full()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(c.line),
            )
            .child(div().flex_1().min_w_0().child(
                ZpInput::inline("capabilities-intake-input", &self.intake_input).prefix_icon(None),
            ))
            .child(
                h_flex()
                    .h_full()
                    .flex_shrink_0()
                    .pr(tokens.spacing.xl)
                    .bg(c.slab)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .when_some(feedback_el, |this, el| this.child(el))
                    .child(
                        ZpButton::new("capabilities-intake-submit")
                            .primary()
                            .small()
                            .label("添加服务")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_intake(window, cx);
                            })),
                    ),
            )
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

        h_flex()
            .id(SharedString::from(format!("cap-group-{}", group.id())))
            .w_full()
            .h(px_to_rems(30.0))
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
            )
    }

    fn render_list_row(
        &self,
        row: &MatrixRow,
        visible_order: &[String],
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

        // 行尾：固定列宽加载方式（常驻 / 按需）+ 延迟读数（1.4s 平滑褪色）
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

        let latency_slot = h_flex()
            .w(px_to_rems(64.0))
            .flex_shrink_0()
            .items_center()
            .justify_end()
            .gap(tokens.spacing.xs)
            .map(|slot| {
                if let Some(res) = test_result {
                    if res.ok {
                        let fg = if lit_alpha > 0.01 {
                            c.ink_3.blend(c.live_fg.opacity(lit_alpha))
                        } else {
                            c.ink_3
                        };
                        slot.when(lit_alpha > 0.01, |el| {
                            el.child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.live.opacity(lit_alpha)),
                            )
                        })
                        .child(
                            div()
                                .text_color(fg)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(format!("{}ms", res.latency_ms)),
                        )
                    } else {
                        slot.child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .rounded(tokens.radius.full)
                                .bg(c.err),
                        )
                        .child(
                            div()
                                .text_color(c.err_fg)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("失败"),
                        )
                    }
                } else if let Some(ms) = trace_latency {
                    slot.child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(format!("{ms}ms")),
                    )
                } else {
                    slot
                }
            });

        let trailing = h_flex()
            .items_center()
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

        let row_id = SharedString::from(format!("cap-row-{}-{}", capability.slot(), tool_id));
        let click_tool_id = tool_id;
        let visible_for_click = visible_order.to_vec();
        let store_for_row = self.store.clone();
        let focus_for_row = self.focus_handle.clone();

        ListRow::new(row_id, display_name)
            .subtitle(subtitle)
            .leading_icon_path(icon_path)
            .selected(is_selected)
            .unused(!is_assigned)
            .middle(agent_strip)
            .trailing(trailing)
            .on_click(move |ev, window, cx| {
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
            })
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
                        .child(
                            "新增能力默认对已有 Agent 不可见，可在上方粘贴配置或前往插件中枢接入",
                        ),
                )
                .child(
                    ZpButton::new("capabilities-open-plugins")
                        .label("管理内置中枢与插件")
                        .on_click(move |_, _, cx| {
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

        // ---- A. 横向 cp-meta 条（类型 | 延迟 + 测活 | 加载方式: 常驻/按需） ----
        let type_col = v_flex()
            .gap(tokens.spacing.xs)
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("类型"),
            )
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.control, &fonts)
                    .child(capability_group(row).label()),
            );

        let latency_col = if capability == Capability::Mcp {
            let (value_text, value_color, show_err_dot) = match &test_result {
                Some(res) if res.ok => {
                    let fg = if lit_alpha > 0.01 {
                        c.ink.blend(c.live_fg.opacity(lit_alpha))
                    } else {
                        c.ink
                    };
                    (format!("{}ms", res.latency_ms), fg, false)
                }
                Some(_) => ("失败".to_string(), c.err_fg, true),
                None => match trace_latency {
                    Some(ms) => (format!("{ms}ms"), c.ink_2, false),
                    None => ("—".to_string(), c.ink_3, false),
                },
            };
            let test_btn = mcp_server.as_ref().map(|server| {
                let server_id = server.id.clone();
                ZpButton::new(SharedString::from(format!("cap-meta-probe-{server_id}")))
                    .ghost()
                    .small()
                    .label("测活")
                    .on_click(cx.listener(move |this, _, _, cx| {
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
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .when(lit_alpha > 0.01 && !show_err_dot, |el| {
                            el.child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.live.opacity(lit_alpha)),
                            )
                        })
                        .when(show_err_dot, |el| {
                            el.child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.err),
                            )
                        })
                        .child(
                            div()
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
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.control, &fonts)
                        .child("本机技能库"),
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
                .items_center()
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
                    let reason_tip = reason_text.clone();
                    div()
                        .id(SharedString::from(format!(
                            "cap-drawer-unsupported-{}-{}",
                            tool_id, agent.agent_id
                        )))
                        .max_w(px_to_rems(220.0))
                        .truncate()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .tooltip(move |window, cx| {
                            Tooltip::new(reason_tip.clone()).build(window, cx)
                        })
                        .child(reason_text)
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
                                .when(has_warn_dot, |el| el.child(div().size(px(4.0)).bg(c.warn)))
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
                                    div()
                                        .truncate()
                                        .text_color(name_color)
                                        .zp_text(tokens.typography.control, &fonts)
                                        .child(agent.name.clone()),
                                ),
                        )
                        .child(right_el),
                );
            }
            assignment_section = assignment_section.child(rows_box);
        }

        // ---- C. 写入位置（精准配置文件 + JSON/TOML 键路径 + 内联 warn_fg 预览 Diff） ----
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
                    .child("尚未分配给任何 Agent，新增能力默认对已有 Agent 不可见"),
            );
        } else {
            let mut locations = v_flex().w_full().gap(tokens.spacing.sm);
            for (agent, state) in write_targets {
                let (file_path, key_path) = agent_write_location(agent, row);
                let is_pending = matches!(
                    state,
                    AssignmentSyncState::PendingWrite | AssignmentSyncState::PendingRemove
                );
                let file_tip = file_path.clone();
                let key_tip = key_path.clone();
                let agent_id_diff = agent.agent_id.clone();
                let store_diff = self.store.clone();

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
                                            div()
                                                .id(SharedString::from(format!(
                                                    "cap-write-file-{}-{}",
                                                    tool_id, agent.agent_id
                                                )))
                                                .min_w_0()
                                                .truncate()
                                                .text_color(c.ink_2)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(file_tip.clone()).build(window, cx)
                                                })
                                                .child(file_path),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "cap-write-key-{}-{}",
                                            tool_id, agent.agent_id
                                        )))
                                        .pl(px_to_rems(16.0))
                                        .truncate()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(key_tip.clone()).build(window, cx)
                                        })
                                        .child(key_path),
                                ),
                        )
                        .when(is_pending, |el| {
                            el.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "cap-write-diff-{}-{}",
                                        tool_id, agent.agent_id
                                    )))
                                    .flex_shrink_0()
                                    .px(tokens.spacing.xs)
                                    .py(tokens.spacing.xxs)
                                    .rounded(tokens.radius.sm)
                                    .text_color(c.warn_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .hover(move |s| s.bg(c.warn_soft))
                                    .on_click(move |_, _, cx| {
                                        store_diff.update(cx, |s, cx| {
                                            s.open_agent_diff(&agent_id_diff, cx)
                                        });
                                    })
                                    .child("预览 Diff"),
                            )
                        }),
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
                this.close_drawer(window, cx);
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
                "凭据由本机密钥池保管"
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
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(note_color)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(footer_note),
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
                                    div()
                                        .truncate()
                                        .text_color(name_color)
                                        .zp_text(tokens.typography.control, &fonts)
                                        .child(summary.agent_name),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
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
                                .rounded(tokens.radius.full)
                                .bg(c.warn),
                        )
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.headline, &fonts)
                                .zp_tabular_nums()
                                .child(format!("跳过的不兼容项（{}）", all_skipped.len())),
                        ),
                );
            let mut list = v_flex().w_full().gap(tokens.spacing.sm);
            for (agent_id, agent_name, tool_label, reason) in all_skipped {
                list = list.child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xxs)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    h_flex()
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
                                            div()
                                                .truncate()
                                                .text_color(c.ink_2)
                                                .zp_text(tokens.typography.control, &fonts)
                                                .child(agent_name),
                                        ),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child(tool_label),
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
                            .label("预览 Diff")
                            .disabled(!has_pending)
                            .on_click(move |_, _, cx| {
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
                    this.close_drawer(window, cx);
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;

        let query = self.search_input.read(cx).value();
        let (total_rows, filtered_rows, drawer_open, active_snapshot) = {
            let model = self.store.read(cx).model();
            let total = model.matrix_rows().len();
            let filtered = filter_capability_rows(model, self.filter, query.as_ref());
            let snap = current_drawer_snapshot(model);
            (total, filtered, model.capabilities_drawer_open, snap)
        };

        let groups = grouped_capability_rows(&filtered_rows);
        let visible_ids: Vec<String> = groups
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|r| r.assignment.id.clone()))
            .collect();

        let list_body = if groups.is_empty() {
            self.render_empty_state(total_rows > 0, cx)
                .into_any_element()
        } else {
            let mut list_scroll = v_flex()
                .id("capabilities-list-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar();
            for (group, rows) in &groups {
                list_scroll = list_scroll.child(self.render_group_header(*group, rows.len(), cx));
                for row in rows {
                    list_scroll = list_scroll.child(self.render_list_row(row, &visible_ids, cx));
                }
            }
            list_scroll.into_any_element()
        };

        let drawer_overlay = if drawer_open {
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
        } else if let Some(closing_snap) = self.closing_drawer.clone() {
            match closing_snap {
                DrawerSnapshot::Batch => {
                    Some(self.render_batch_drawer(true, cx).into_any_element())
                }
                DrawerSnapshot::Single(row) => {
                    Some(self.render_single_drawer(&row, true, cx).into_any_element())
                }
            }
        } else {
            None
        };

        v_flex()
            .id("zenpie-capabilities-page")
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
                    // 点击列表空白处关闭详情抽屉（DESIGN.md Detail Drawer 规范）
                    .on_click(cx.listener(|this, _, window, cx| {
                        let is_open = this.store.read(cx).model().capabilities_drawer_open;
                        if is_open {
                            this.store
                                .update(cx, |s, cx| s.close_capabilities_drawer(cx));
                            window.focus(&this.focus_handle, cx);
                        }
                    }))
                    .child(list_body)
                    // 468px 右侧详情/批量抽屉叠在列表右侧，无遮罩，列表保持可点击
                    .when_some(drawer_overlay, |this, drawer| {
                        this.child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .flex()
                                .child(drawer),
                        )
                    }),
            )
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

fn local_instant_intensity(started: Instant) -> f32 {
    let elapsed = started.elapsed().as_millis() as u64;
    if elapsed >= EVENT_LIT_DURATION_MS {
        return 0.0;
    }
    1.0 - (elapsed as f32 / EVENT_LIT_DURATION_MS as f32)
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
        selected_ids.join(" · ")
    } else {
        let head = selected_ids[..MAX_LISTED].join(" · ");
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
    use gpui_kit::{Pixels, size};

    use super::*;
    use crate::demo::{DemoDataset, DemoMode};
    use crate::theme::apply_theme;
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

            // 3. 测活点亮 1.4s 褪色强度读数
            store.update(cx, |s, cx| s.click_capability_row("context7", cx));
            view.update(cx, |v, cx| v.trigger_mcp_test("context7", cx));
            let initial_intensity = {
                let model = store.read(cx).model();
                view.read(cx).event_lit_intensity_for(model, "mcp:context7")
            };
            assert!(
                initial_intensity > 0.8,
                "刚测活时亮起强度应接近 1.0，实际 {initial_intensity}"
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

            // 点击预览 Diff 跨页跳转至工作台并打开对应 Agent 的 Sync Diff 模态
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
}
