//! ZenPie 桌面端工作台页面（`WorkbenchView`）。
//!
//! 严格遵循 `DESIGN.md` Layout / Fixed Position / Last-Resort Truncation / Iconography /
//! Components / Interaction Conventions 规范：
//! - **左 256px Agent 侧栏**（`bench` 底 + 右侧 `1px line` 发丝线，统一 `24px` 左右边距对齐上方 Hero 遥测）：
//!   - 固定顺序渲染全部已安装 Agent，状态变化绝不重排（`The Fixed Position Rule`）；
//!   - 56px 双行对象行：无框 `15px` 单色品牌 SVG + Agent 名称 + `mono` 精简模型标识（`strip_model_display_noise` + `OverflowTooltipText`），
//!     右上角固定 `6×6px` 状态圆点槽位（平静健康时透明，待写入 / 限流用 `warn`，异常用 `err`，运行中用 `live`，详情收于悬停提示，零行内文字挤占）；
//!   - 末行与底栏之间仅保留单条 `1px` 发丝线（无 2px 双线叠压）；
//!   - 底部 `40px` 侧栏底栏（`全局规则` 图标精确对齐 `x=24px` + 重新扫描触发器），点击 `全局规则` 滑出右侧 `DetailDrawer` 而不推挤页面；
//!   - 悬停侧栏 Agent 行发出 [`WorkbenchEvent::HoverAgent`] 驱动上方天体仪游标与连线高亮；
//!   - 支持 `↑` / `↓` 键盘导航（经 [`bind_workbench_keys`] 注册）；
//! - **右详情区**（`flex_1` + `min_w_0` + `overflow_hidden`）：
//!   - 56px 详情标题栏：单色 Agent SVG + 单行 `Title` + 智能头部/中部截断可复制的 `mono` 配置文件路径（`smart_truncate_path` + `OverflowTooltipText`）、
//!     接管方式 `SegmentedUnderline`（`合并接管` / `完全接管` / `不接管`）、单个固定宽度 `预览 Diff` 按钮；
//!   - 48px 单行不换行路由条（4px 网格对齐）：锁定宽度的 `224×32px` 模型选择器触发器（展开 `392px` 悬浮 `base::Popover`，含自动聚焦搜索、
//!     `42px` 供应商图标快筛轨、`224px` 滚动模型清单与真实延迟读数，支持 `↑/↓/Enter/Esc`，零纵向页面推挤）+ 固定 `112px` 密钥池 `MeterSegments` +
//!     固定 `184px` 备用模型槽位（未显式指定且无额外备用池时显示 `"备用 自动"`）+ 紧凑 `策略` 悬浮 `base::Popover`；
//!   - 工具勾选框网格：4 档无数字噪声分类页签（`全部` / `MCP` / `联网搜索` / `Skills`）+ 紧凑 `152px` `FilterInput` +
//!     基于 `uniform_list` 虚拟化的 2 列 `48px` `CheckboxGridCell`（附 `Scrollbar::vertical` 与 `> 12px` 滚动收起 Hero 信号）+
//!     底部无框安静 `保留本机` 行（横向可滚 + `ScrollEdgeFade`）；
//! - 零 `DesktopModel::clone()`，严禁 `unsafe`、`.unwrap()` 与裸 hex/rgb 字面量。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Pixels, Render,
    ScrollHandle, ScrollStrategy, Styled, Subscription, Task, TestSupportExt as _,
    UniformListScrollHandle, Window, actions, div, point, px,
};

use crate::theme::zp_tokens;
use crate::ui::components::responsive_drawer_width;
use crate::ui::orrery_hero::{OrreryHeroEvent, OrreryHeroView};
use crate::ui::state::{DesktopStore, RuntimeConsoleTab};
use crate::ui::sync_modal::SyncDiffModal;

mod detail;
mod helpers;
mod model_picker;
mod policy_popover;
mod routing_strip;
mod sidebar;
mod snapshot;
mod tool_cells;
mod tools_section;

#[cfg(test)]
mod tests_core;
#[cfg(test)]
mod tests_interactions;

pub use helpers::{
    ModelPickerOption, ModelPickerProviderItem, ToolCategoryFilter, apply_agent_context_cap,
    apply_agent_reasoning_effort, available_model_options, available_models_for_agent,
    filter_model_options, filter_tool_rows, format_context_tokens, format_global_default_label,
    is_search_row, model_picker_latency_ms, model_picker_providers, takeover_mode_from_segment_id,
    takeover_mode_label, takeover_segment_id, tool_load_mode_label, tool_trailing_meta,
};

use snapshot::{
    FrozenSortCtx, ModelPickerTarget, PickerEntry, PickerExitSnapshot, PolicyExitSnapshot,
    SnapshotBuildParams, WorkbenchRenderSnapshot, build_backup_picker_entries,
    build_picker_entries,
};

const WORKBENCH_KEY_CONTEXT: &str = "ZenPieWorkbench";

/// 路由条小号计量竖条最大展示段数，防止极限 16 把密钥在 112px 固定槽内挤断右侧计数。
const MAX_ROUTING_METER_SEGMENTS: usize = 8;

/// 工具网格向下滚动超过该阈值时自动请求收起展开态天体仪 Hero。
const HERO_COLLAPSE_SCROLL_THRESHOLD_PX: f32 = 12.0;

/// 悬浮二维模型选择器估算总高度（36px 维度切换条 + 38px 搜索栏 + 224px 列表体 + 36px 底部快捷接入栏 + 12px 余量），用于上下自动翻转。
const MODEL_PICKER_FLIP_HEIGHT_PX: f32 = 346.0;

/// 悬浮策略面板估算总高度（含 4 维度同步开关、上下文上限、思考强度与全局规则入口），用于上下自动翻转。
const POLICY_POPOVER_FLIP_HEIGHT_PX: f32 = 300.0;

/// 窄详情区自适应阈值：可用宽度 `< 560px` 时工具网格降为 1 列，详情头内联配置路径收敛为复制图标按钮。
const NARROW_DETAIL_WIDTH_THRESHOLD_PX: f32 = 560.0;

actions!(
    zenpie_workbench,
    [
        SelectPrevAgent,
        SelectNextAgent,
        MoveAgentUp,
        MoveAgentDown,
        DismissWorkbenchOverlay,
    ]
);

const WORKBENCH_NAV_KEY_CONTEXT: &str = "ZenPieWorkbench && !Input";

/// 注册工作台键盘导航快捷键（`↑` / `↓` 切换 Agent 或移动模型选择器高亮，`⌥↑` / `⌥↓` 调整 Agent 排序，`Esc` 收起悬浮浮层）。
pub fn bind_workbench_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevAgent, Some(WORKBENCH_NAV_KEY_CONTEXT)),
        KeyBinding::new("down", SelectNextAgent, Some(WORKBENCH_NAV_KEY_CONTEXT)),
        KeyBinding::new("alt-up", MoveAgentUp, Some(WORKBENCH_NAV_KEY_CONTEXT)),
        KeyBinding::new("alt-down", MoveAgentDown, Some(WORKBENCH_NAV_KEY_CONTEXT)),
        KeyBinding::new(
            "escape",
            DismissWorkbenchOverlay,
            Some(WORKBENCH_KEY_CONTEXT),
        ),
    ]);
}

/// 工作台向 `AppShell` 发出的跨视图语义事件契约。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkbenchEvent {
    /// Sidebar agent row hovered (`Some(agent_id)`) or unhovered (`None`) -> drives Orrery TPS/TTFT vernier spring & conduit highlight!
    HoverAgent(Option<String>),
    /// User scrolled detail > 12px or opened model picker / toggled a tool -> auto-collapse Expanded Orrery to Operational 86px!
    RequestCollapseHero,
    /// Interactive click in Demo mode (agent/tool) -> optional subtle route voyage trigger in Demo mode only.
    DemoActionTriggered {
        agent_id: String,
        tool_id: Option<String>,
    },
}

impl EventEmitter<WorkbenchEvent> for WorkbenchView {}

/// ZenPie 桌面端工作台视图（`Entity<WorkbenchView>`）。
pub struct WorkbenchView {
    store: Entity<DesktopStore>,
    filter_input: Entity<InputState>,
    filter_was_focused: bool,
    tool_category: ToolCategoryFilter,
    sidebar_scroll_handle: ScrollHandle,
    sidebar_row_bounds: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    drag_drop_target: Option<(String, bool)>,
    tools_scroll_handle: UniformListScrollHandle,
    frozen_tool_keys: Vec<String>,
    frozen_sort_ctx: Option<FrozenSortCtx>,
    scroll_collapsed_emitted: bool,
    popover_scroll_baseline: Option<(Pixels, Pixels)>,
    hovered_agent_id: Option<String>,
    model_picker_open: bool,
    model_picker_target: ModelPickerTarget,
    model_picker_search: Entity<InputState>,
    model_picker_provider: Option<String>,
    model_picker_highlighted_ix: usize,
    model_picker_scroll_handle: UniformListScrollHandle,
    model_picker_trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    model_picker_last_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    model_picker_last_snapshot: Option<PickerExitSnapshot>,
    model_picker_trigger_focus: FocusHandle,
    pool_meter_focus: FocusHandle,
    policy_panel_open: bool,
    policy_trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    policy_last_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    policy_last_snapshot: Option<PolicyExitSnapshot>,
    focus_handle: FocusHandle,
    render_sync_modal: bool,
    rollback_arm_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for WorkbenchView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkbenchView")
            .field("tool_category", &self.tool_category)
            .field("hovered_agent_id", &self.hovered_agent_id)
            .field("model_picker_open", &self.model_picker_open)
            .field("model_picker_target", &self.model_picker_target)
            .field("model_picker_provider", &self.model_picker_provider)
            .field("policy_panel_open", &self.policy_panel_open)
            .field("render_sync_modal", &self.render_sync_modal)
            .finish()
    }
}

impl Focusable for WorkbenchView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl WorkbenchView {
    /// 创建绑定至 [`DesktopStore`] 的工作台视图，自动订阅仓库更新与筛选/搜索输入变化。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let model_picker_trigger_focus = cx.focus_handle().tab_stop(true);
        let pool_meter_focus = cx.focus_handle().tab_stop(true);
        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选能力…"));
        let model_picker_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索模型、供应商或远程节点"));

        let store_sub = cx.observe(&store, |_, _, cx| cx.notify());
        let filter_obs = cx.observe(&filter_input, |_, _, cx| cx.notify());
        let filter_ev_sub = cx.subscribe(&filter_input, |this, _, ev: &InputEvent, cx| match ev {
            InputEvent::Focus => {
                if !this.filter_was_focused {
                    this.filter_was_focused = true;
                    cx.emit(WorkbenchEvent::RequestCollapseHero);
                }
            }
            InputEvent::Blur => {
                this.filter_was_focused = false;
            }
            InputEvent::Change => {
                this.reset_tools_scroll();
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {}
        });
        let picker_search_obs = cx.observe(&model_picker_search, |this, _, cx| {
            this.model_picker_highlighted_ix = 0;
            cx.notify();
        });
        let picker_search_ev = cx.subscribe_in(
            &model_picker_search,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) && this.model_picker_open {
                    this.confirm_model_picker_selection(window, cx);
                }
            },
        );

        Self {
            store,
            filter_input,
            filter_was_focused: false,
            tool_category: ToolCategoryFilter::All,
            sidebar_scroll_handle: ScrollHandle::new(),
            sidebar_row_bounds: Rc::new(RefCell::new(HashMap::new())),
            drag_drop_target: None,
            tools_scroll_handle: UniformListScrollHandle::new(),
            frozen_tool_keys: Vec::new(),
            frozen_sort_ctx: None,
            scroll_collapsed_emitted: false,
            popover_scroll_baseline: None,
            hovered_agent_id: None,
            model_picker_open: false,
            model_picker_target: ModelPickerTarget::Primary,
            model_picker_search,
            model_picker_provider: None,
            model_picker_highlighted_ix: 0,
            model_picker_scroll_handle: UniformListScrollHandle::new(),
            model_picker_trigger_bounds: Rc::new(Cell::new(Bounds::default())),
            model_picker_last_bounds: Rc::new(Cell::new(None)),
            model_picker_last_snapshot: None,
            model_picker_trigger_focus,
            pool_meter_focus,
            policy_panel_open: false,
            policy_trigger_bounds: Rc::new(Cell::new(Bounds::default())),
            policy_last_bounds: Rc::new(Cell::new(None)),
            policy_last_snapshot: None,
            focus_handle,
            render_sync_modal: true,
            rollback_arm_task: None,
            _subscriptions: vec![
                store_sub,
                filter_obs,
                filter_ev_sub,
                picker_search_obs,
                picker_search_ev,
            ],
        }
    }

    /// 绑定上方天体仪 `OrreryHeroView`：点击天体仪底部真实调用记录行时，直接打开全画布运行控制台并定位对应请求。
    pub fn bind_orrery(&mut self, orrery: &Entity<OrreryHeroView>, cx: &mut Context<Self>) {
        let sub = cx.subscribe(orrery, |this, _, ev: &OrreryHeroEvent, cx| {
            if let OrreryHeroEvent::CallRecordClicked(request_id) = ev {
                let req_id = request_id.clone();
                this.store.update(cx, |s, cx| {
                    s.open_runtime_console(RuntimeConsoleTab::Traces, Some(req_id), cx);
                });
            }
        });
        self._subscriptions.push(sub);
    }

    /// 配置是否在本视图内嵌渲染 [`SyncDiffModal`]（默认 `true`；若外层 `AppShell` 统一挂载模态则可设为 `false`）。
    pub fn with_embedded_sync_modal(mut self, enabled: bool) -> Self {
        self.render_sync_modal = enabled;
        self
    }

    /// 获取绑定的 [`DesktopStore`] 句柄。
    pub fn store(&self) -> &Entity<DesktopStore> {
        &self.store
    }

    /// 获取虚拟化工具网格的滚动句柄。
    pub fn tools_scroll_handle(&self) -> &UniformListScrollHandle {
        &self.tools_scroll_handle
    }

    /// 获取当前工具分类筛选。
    pub fn tool_category(&self) -> ToolCategoryFilter {
        self.tool_category
    }

    /// 切换工具分类筛选。
    pub fn set_tool_category(&mut self, category: ToolCategoryFilter, cx: &mut Context<Self>) {
        if self.tool_category != category {
            self.tool_category = category;
            self.reset_tools_scroll();
            cx.emit(WorkbenchEvent::RequestCollapseHero);
            cx.notify();
        }
    }

    /// 读取当前工具筛选关键词。
    pub fn filter_query(&self, cx: &App) -> String {
        self.filter_input.read(cx).value().to_string()
    }

    /// 清除工具筛选关键词并重置分类为“全部”。
    pub fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tool_category = ToolCategoryFilter::All;
        self.filter_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.reset_tools_scroll();
        cx.notify();
    }

    fn reset_tools_scroll(&mut self) {
        self.tools_scroll_handle
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.0), px(0.0)));
        self.scroll_collapsed_emitted = false;
    }

    fn current_scroll_offsets(&self) -> (Pixels, Pixels) {
        let tools_y = self.tools_scroll_handle.0.borrow().base_handle.offset().y;
        let sidebar_y = self.sidebar_scroll_handle.offset().y;
        (tools_y, sidebar_y)
    }

    fn check_scroll_collapse(&mut self, cx: &mut Context<Self>) {
        if (self.model_picker_open || self.policy_panel_open)
            && let Some((base_tools_y, base_sidebar_y)) = self.popover_scroll_baseline
        {
            let (cur_tools_y, cur_sidebar_y) = self.current_scroll_offsets();
            if (cur_tools_y - base_tools_y).abs() > px(2.0)
                || (cur_sidebar_y - base_sidebar_y).abs() > px(2.0)
            {
                self.popover_scroll_baseline = None;
                self.dismiss_inline_overlays(cx);
            }
        }

        let scrolled_y = -self.tools_scroll_handle.0.borrow().base_handle.offset().y;
        if scrolled_y > px(HERO_COLLAPSE_SCROLL_THRESHOLD_PX) {
            if !self.scroll_collapsed_emitted {
                self.scroll_collapsed_emitted = true;
                cx.emit(WorkbenchEvent::RequestCollapseHero);
            }
        } else if scrolled_y <= px(4.0) {
            self.scroll_collapsed_emitted = false;
        }
    }

    fn handle_sidebar_row_hover(&mut self, agent_id: &str, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            if self.hovered_agent_id.as_deref() != Some(agent_id) {
                self.hovered_agent_id = Some(agent_id.to_string());
                cx.emit(WorkbenchEvent::HoverAgent(Some(agent_id.to_string())));
                cx.notify();
            }
        } else if self.hovered_agent_id.as_deref() == Some(agent_id) {
            self.hovered_agent_id = None;
            cx.emit(WorkbenchEvent::HoverAgent(None));
            cx.notify();
        }
    }

    fn select_sidebar_agent(
        &mut self,
        agent_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.model_picker_open = false;
        self.policy_panel_open = false;
        self.reset_tools_scroll();
        let is_demo = self.store.update(cx, |s, cx| {
            let _ = s.select_agent(agent_id, cx);
            s.model().is_demo()
        });
        if is_demo {
            cx.emit(WorkbenchEvent::DemoActionTriggered {
                agent_id: agent_id.to_string(),
                tool_id: None,
            });
        }
        cx.notify();
    }

    fn emit_tool_toggled(
        &mut self,
        agent_id: &str,
        tool_id: &str,
        is_demo: bool,
        cx: &mut Context<Self>,
    ) {
        cx.emit(WorkbenchEvent::RequestCollapseHero);
        if is_demo {
            cx.emit(WorkbenchEvent::DemoActionTriggered {
                agent_id: agent_id.to_string(),
                tool_id: Some(tool_id.to_string()),
            });
        }
    }

    fn set_model_picker_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.model_picker_open == open {
            return;
        }
        self.model_picker_open = open;
        if open {
            self.policy_panel_open = false;
            self.model_picker_provider = None;
            self.model_picker_search
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.model_picker_scroll_handle
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.0), px(0.0)));
            self.model_picker_highlighted_ix = self.initial_model_picker_highlight_ix(cx);
            self.popover_scroll_baseline = Some(self.current_scroll_offsets());
            cx.emit(WorkbenchEvent::RequestCollapseHero);
        } else if !self.policy_panel_open {
            self.popover_scroll_baseline = None;
        }
        cx.notify();
    }

    fn set_model_picker_target(&mut self, target: ModelPickerTarget, cx: &mut Context<Self>) {
        if self.model_picker_target == target {
            return;
        }
        self.model_picker_target = target;
        self.model_picker_scroll_handle
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.0), px(0.0)));
        self.model_picker_highlighted_ix = self.initial_model_picker_highlight_ix(cx);
        cx.notify();
    }

    fn initial_model_picker_highlight_ix(&self, cx: &App) -> usize {
        let model = self.store.read(cx).model();
        let Some(agent) = model.selected_agent() else {
            return 0;
        };
        let default_route = model.router_config().default_route.as_deref();
        let options = available_model_options(model);
        match self.model_picker_target {
            ModelPickerTarget::Primary => {
                let Some(override_slug) = agent.policy.default_model.as_deref() else {
                    return 0;
                };
                let entries = build_picker_entries(default_route, options, None, "");
                entries
                    .iter()
                    .position(|entry| matches!(entry, PickerEntry::Model(opt) if opt.slug == override_slug))
                    .unwrap_or(0)
            }
            ModelPickerTarget::Backup => {
                let Some(backup_slug) = agent.policy.backup_model.as_deref() else {
                    return 0;
                };
                let active_primary = agent.policy.default_model.as_deref().or(default_route);
                let entries = build_backup_picker_entries(active_primary, options, None, "");
                entries
                    .iter()
                    .position(
                        |entry| matches!(entry, PickerEntry::Model(opt) if opt.slug == backup_slug),
                    )
                    .unwrap_or(0)
            }
        }
    }

    fn current_picker_entries(&self, cx: &App) -> Vec<PickerEntry> {
        let query = self.model_picker_search.read(cx).value().to_string();
        let model = self.store.read(cx).model();
        let default_route = model.router_config().default_route.as_deref();
        let all_options = available_model_options(model);
        let providers = model_picker_providers(model, &all_options);
        let effective_provider = self
            .model_picker_provider
            .as_deref()
            .filter(|pid| providers.iter().any(|p| p.id == *pid));
        let filtered = filter_model_options(&all_options, effective_provider, &query);
        match self.model_picker_target {
            ModelPickerTarget::Primary => {
                build_picker_entries(default_route, filtered, effective_provider, &query)
            }
            ModelPickerTarget::Backup => {
                let active_primary = model
                    .selected_agent()
                    .and_then(|a| a.policy.default_model.as_deref().or(default_route));
                build_backup_picker_entries(active_primary, filtered, effective_provider, &query)
            }
        }
    }

    fn move_model_picker_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.current_picker_entries(cx).len();
        if len == 0 {
            return;
        }
        let current = self.model_picker_highlighted_ix.min(len - 1) as isize;
        let next = (current + delta).rem_euclid(len as isize) as usize;
        self.model_picker_highlighted_ix = next;
        self.model_picker_scroll_handle
            .scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn confirm_model_picker_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = self.current_picker_entries(cx);
        if entries.is_empty() {
            return;
        }
        let ix = self.model_picker_highlighted_ix.min(entries.len() - 1);
        let chosen = match &entries[ix] {
            PickerEntry::InheritDefault { .. } | PickerEntry::AutoBackup { .. } => None,
            PickerEntry::Model(opt) => Some(opt.slug.clone()),
        };
        let plugin_id = self
            .store
            .read(cx)
            .model()
            .selected_agent()
            .map(|a| a.plugin_id.clone());
        if let Some(plugin_id) = plugin_id {
            match self.model_picker_target {
                ModelPickerTarget::Primary => {
                    self.apply_selected_model(&plugin_id, chosen, window, cx);
                }
                ModelPickerTarget::Backup => {
                    self.apply_selected_backup_model(&plugin_id, chosen, window, cx);
                }
            }
        }
    }

    fn apply_selected_model(
        &mut self,
        plugin_id: &str,
        next_model: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model_picker_open = false;
        self.store.update(cx, |s, cx| {
            if let Some(cur) = s.model().find_agent(plugin_id).cloned() {
                s.save_agent_primary_and_backup_models(
                    plugin_id,
                    next_model,
                    cur.policy.backup_model,
                    cx,
                );
            }
        });
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn apply_selected_backup_model(
        &mut self,
        plugin_id: &str,
        next_backup: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model_picker_open = false;
        self.store.update(cx, |s, cx| {
            if let Some(cur) = s.model().find_agent(plugin_id).cloned() {
                s.save_agent_primary_and_backup_models(
                    plugin_id,
                    cur.policy.default_model,
                    next_backup,
                    cx,
                );
            }
        });
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn close_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model_picker_open {
            self.model_picker_open = false;
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn set_policy_panel_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.policy_panel_open == open {
            return;
        }
        self.policy_panel_open = open;
        if open {
            self.model_picker_open = false;
            self.popover_scroll_baseline = Some(self.current_scroll_offsets());
            cx.emit(WorkbenchEvent::RequestCollapseHero);
        } else if !self.model_picker_open {
            self.popover_scroll_baseline = None;
        }
        cx.notify();
    }

    /// 键盘快捷键 `⌥↑` / `⌥↓` 微调当前选中 Agent 的侧栏顺序（同步天体仪与全应用 `AgentStrip`）。
    pub fn move_selected_agent_order(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(agent_id) = self.store.read(cx).model().selected_agent_id.clone() else {
            return false;
        };
        self.store
            .update(cx, |s, cx| s.move_agent_by_offset(&agent_id, delta, cx))
    }

    /// 方向键 `↑` / `↓` 按侧栏顺序移动选中的 Agent。
    pub fn move_agent_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> Option<String> {
        let (agent_ids, current_id, is_demo) = {
            let model = self.store.read(cx).model();
            let ids: Vec<String> = model.agents().iter().map(|a| a.agent_id.clone()).collect();
            (ids, model.selected_agent_id.clone(), model.is_demo())
        };
        if agent_ids.is_empty() {
            return None;
        }
        let current_ix = current_id
            .as_deref()
            .and_then(|id| agent_ids.iter().position(|x| x == id));
        let next_ix = match current_ix {
            Some(ix) => (ix as isize + delta).clamp(0, (agent_ids.len() - 1) as isize) as usize,
            None => {
                if delta >= 0 {
                    0
                } else {
                    agent_ids.len() - 1
                }
            }
        };
        let target_id = agent_ids[next_ix].clone();
        self.model_picker_open = false;
        self.policy_panel_open = false;
        self.reset_tools_scroll();
        self.store.update(cx, |s, cx| {
            s.select_agent(&target_id, cx);
        });
        if is_demo {
            cx.emit(WorkbenchEvent::DemoActionTriggered {
                agent_id: target_id.clone(),
                tool_id: None,
            });
        }
        cx.notify();
        Some(target_id)
    }

    /// 收起工作台内已展开的二维模型选择器或按 Agent 策略浮层。
    pub fn dismiss_inline_overlays(&mut self, cx: &mut Context<Self>) -> bool {
        if self.model_picker_open || self.policy_panel_open {
            self.model_picker_open = false;
            self.policy_panel_open = false;
            cx.notify();
            true
        } else {
            false
        }
    }
}

impl Render for WorkbenchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.check_scroll_collapse(cx);
        let filter_focused = self
            .filter_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        if filter_focused && !self.filter_was_focused {
            self.filter_was_focused = true;
            cx.emit(WorkbenchEvent::RequestCollapseHero);
        } else if !filter_focused {
            self.filter_was_focused = false;
        }

        let any_store_right_drawer_open = self.store.read(cx).model().has_any_right_drawer_open();

        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let filter_query = self.filter_input.read(cx).value().to_string();
        let picker_query = if self.model_picker_open {
            self.model_picker_search.read(cx).value().to_string()
        } else {
            String::new()
        };

        // 单次借用 DesktopStore 提取本帧轻量渲染切片，彻底消除 DesktopModel::clone()
        let snapshot = {
            let store_ref = self.store.read(cx);
            let model = store_ref.model();
            WorkbenchRenderSnapshot::from_model(SnapshotBuildParams {
                model,
                tool_category: self.tool_category,
                filter_query: &filter_query,
                model_picker_open: self.model_picker_open,
                model_picker_target: self.model_picker_target,
                model_picker_provider: self.model_picker_provider.as_deref(),
                model_picker_query: &picker_query,
                policy_panel_open: self.policy_panel_open,
                frozen_sort_keys: &mut self.frozen_tool_keys,
                frozen_sort_ctx: &mut self.frozen_sort_ctx,
            })
        };

        let sidebar_w = tokens.layout.sidebar_width.to_pixels(window.rem_size());
        let drawer_w = if any_store_right_drawer_open {
            responsive_drawer_width(window, cx)
        } else {
            px(0.0)
        };
        let detail_effective_w = (window.viewport_size().width - sidebar_w - drawer_w).max(px(0.0));
        let is_narrow_detail = detail_effective_w < px(NARROW_DETAIL_WIDTH_THRESHOLD_PX);

        if !cx.has_active_drag() && self.drag_drop_target.is_some() {
            self.drag_drop_target = None;
        }
        let focus_for_restore = self.focus_handle.clone();
        let sidebar_el = self
            .render_sidebar(
                &snapshot.sidebar_rows,
                snapshot.agents_probed,
                snapshot.has_custom_agent_order,
                window,
                cx,
            )
            .into_any_element();
        let detail_el = self
            .render_detail(
                &snapshot,
                is_narrow_detail,
                detail_effective_w,
                &filter_query,
                window,
                cx,
            )
            .into_any_element();

        div()
            .id("workbench-page")
            .test_support()
            .key_context(WORKBENCH_KEY_CONTEXT)
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(c.bench)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &SelectPrevAgent, _, cx| {
                if this.model_picker_open {
                    this.move_model_picker_selection(-1, cx);
                } else {
                    this.move_agent_selection(-1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectNextAgent, _, cx| {
                if this.model_picker_open {
                    this.move_model_picker_selection(1, cx);
                } else {
                    this.move_agent_selection(1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &MoveAgentUp, _, cx| {
                let _ = this.move_selected_agent_order(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveAgentDown, _, cx| {
                let _ = this.move_selected_agent_order(1, cx);
            }))
            .on_action(
                cx.listener(|this, _: &DismissWorkbenchOverlay, window, cx| {
                    // 严格遵循 The Topmost First Rule：
                    // 1. 若更高层级的壳层模态 / 系统抽屉打开，优先交由壳层或 store 关闭最顶层；
                    // 2. 否则按工作台二维模型选择器 / 策略浮层逐层关闭。
                    let (shell_modal_open, sync_modal_open) = {
                        let m = this.store.read(cx).model();
                        (
                            m.command_palette_open
                                || m.pending_danger_confirm.is_some()
                                || m.sync_diff_modal.is_some()
                                || m.pending_approval().is_some()
                                || m.system_drawer.is_some(),
                            m.sync_diff_modal.is_some(),
                        )
                    };
                    if shell_modal_open {
                        if this.render_sync_modal && sync_modal_open {
                            this.store.update(cx, |s, cx| {
                                let _ = s.handle_escape(cx);
                            });
                            window.focus(&this.focus_handle, cx);
                        } else {
                            cx.propagate();
                        }
                        return;
                    }
                    if this.model_picker_open {
                        this.close_model_picker(window, cx);
                    } else if this.policy_panel_open {
                        this.set_policy_panel_open(false, cx);
                        window.focus(&this.focus_handle, cx);
                    } else {
                        cx.propagate();
                    }
                }),
            )
            .child(
                h_flex()
                    .items_stretch()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .child(sidebar_el)
                    .child(detail_el),
            )
            .when(self.render_sync_modal, |this| {
                this.child(
                    SyncDiffModal::new(&self.store).on_dismiss(move |window, cx| {
                        window.focus(&focus_for_restore, cx);
                    }),
                )
            })
    }
}
