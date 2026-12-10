//! ZenPie 桌面端工作台页面（`WorkbenchView`）。
//!
//! 严格遵循 `DESIGN.md` Layout / Fixed Position / Iconography / Components / Interaction Conventions 规范：
//! - **左 256px Agent 侧栏**（`bench` 底 + 右侧 `1px line` 发丝线，统一 `24px` 左右边距对齐上方 Hero 遥测）：
//!   - 固定顺序渲染全部已安装 Agent，状态变化绝不重排（`The Fixed Position Rule`）；
//!   - 56px 双行对象行：无框 `15px` 单色品牌 SVG + Agent 名称 + `mono` 默认模型标识，右侧 `5px` 状态圆点
//!     （严格遵守 `The Status-Only Color Rule`：静息态保持中性，仅运行中 / 待写入 / 异常染色）与 AA 对比度 `"N 待写入"` 线索；
//!   - 底部 `40px` 侧栏底栏（`全局规则` 入口 + 重新扫描触发器），顶部 `line` 发丝线分隔；
//!   - 支持 `↑` / `↓` 键盘导航（经 [`bind_workbench_keys`] 注册）；
//! - **右详情区**（`flex_1` + `min_w_0` + `overflow_hidden` + 纵向滚动容器）：
//!   - 56px 详情标题栏：单色 Agent SVG + 单行 `Title` + 可点击复制的 `mono` 配置文件路径、
//!     接管方式 `SegmentedUnderline`（`完全接管` / `合并接管` / `不接管`）、单个固定宽度 `预览 Diff` 按钮；
//!   - 52px 单行不换行路由条（`flex_nowrap` + 截断）：交互式默认模型选择器 + 可点击 `4×12px` 密钥池 `MeterSegments` +
//!     备援池标识 + 紧凑 `策略` 折叠按钮（按需展开按 Agent `上下文上限` 与 `思考强度`）；
//!   - 工具勾选框网格：4 档无数字噪声分类页签（`全部` / `MCP` / `联网搜索` / `Skills`）+ 紧凑 `152px` `FilterInput` +
//!     2 列 `48px` `CheckboxGridCell`（单色工具 SVG、延迟/`Skill` 元信息、悬停显现 `常驻`/`按需`、奇数末行无空框填充）+
//!     底部无框安静 `priv-foot` 落盘保护行；
//! - 严禁 `unsafe`、`.unwrap()` 与裸 hex/rgb 字面量。

use std::fmt;

use gpui_kit::component::input::InputState;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, TestSupportExt as _, Window, actions,
    div, px, svg,
};
use zenpie_api::{LoadMode, ModelPolicyDto, PoolStatus};

use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::demo::{AssignmentSyncState, DemoAgent};
use crate::icons::{agent_icon_path, provider_icon_path, tool_icon_path};
use crate::matrix::{Capability, MatrixRow, SEARCH_TOOLS};
use crate::orrery::math::NodeStatus;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    CheckboxGridCell, FilterInput, MeterSegments, SegmentItem, SegmentedUnderline, ZpButton,
    ZpButtonVariant,
};
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopModel, DesktopStore};
use crate::ui::sync_modal::SyncDiffModal;

const WORKBENCH_KEY_CONTEXT: &str = "ZenPieWorkbench";

actions!(
    zenpie_workbench,
    [SelectPrevAgent, SelectNextAgent, DismissWorkbenchOverlay]
);

/// 注册工作台键盘导航快捷键（`↑` / `↓` 切换 Agent，`Esc` 收起展开的模型选择器或策略面板）。
pub fn bind_workbench_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevAgent, Some(WORKBENCH_KEY_CONTEXT)),
        KeyBinding::new("down", SelectNextAgent, Some(WORKBENCH_KEY_CONTEXT)),
        KeyBinding::new(
            "escape",
            DismissWorkbenchOverlay,
            Some(WORKBENCH_KEY_CONTEXT),
        ),
    ]);
}

/// 判断能力矩阵行是否归属「联网搜索」分类（内置搜索工具与主流搜索 MCP 源）。
pub fn is_search_row(row: &MatrixRow) -> bool {
    if row.capability != Capability::Mcp {
        return false;
    }
    if SEARCH_TOOLS.iter().any(|(id, _)| *id == row.assignment.id) {
        return true;
    }
    let norm = row.assignment.id.trim().to_ascii_lowercase();
    norm.contains("search")
        || norm.contains("tavily")
        || norm.contains("exa")
        || norm.contains("perplexity")
        || norm.contains("brave")
}

/// 工作台工具网格分类筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolCategoryFilter {
    /// 全部能力（MCP + 联网搜索 + Skills）。
    #[default]
    All,
    /// 仅通用 MCP 服务（不含联网搜索）。
    Mcp,
    /// 仅联网搜索工具与搜索 MCP。
    Search,
    /// 仅本机 Skills。
    Skills,
}

impl ToolCategoryFilter {
    /// 稳定分段标识。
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

    /// 校验矩阵行是否匹配当前分类（`All == Mcp + Search + Skills` 互斥完备）。
    pub fn matches_row(self, row: &MatrixRow) -> bool {
        match self {
            Self::All => true,
            Self::Mcp => row.capability == Capability::Mcp && !is_search_row(row),
            Self::Search => is_search_row(row),
            Self::Skills => row.capability == Capability::Skills,
        }
    }
}

/// 接管方式分段标识与 `AgentOwnershipMode` 的映射。
pub const fn takeover_segment_id(mode: AgentOwnershipMode) -> &'static str {
    match mode {
        AgentOwnershipMode::FullTakeover => "full_takeover",
        AgentOwnershipMode::Merge => "merge",
        AgentOwnershipMode::Private => "private",
    }
}

/// 返回工作台接管方式的规范中文短标签（`Merge` 为可写入的「合并接管」，绝不误标为只读）。
pub const fn takeover_mode_label(mode: AgentOwnershipMode) -> &'static str {
    match mode {
        AgentOwnershipMode::FullTakeover => "完全接管",
        AgentOwnershipMode::Merge => "合并接管",
        AgentOwnershipMode::Private => "不接管",
    }
}

/// 从工作台接管方式分段标识还原 `AgentOwnershipMode`。
pub fn takeover_mode_from_segment_id(id: &str) -> Option<AgentOwnershipMode> {
    match id {
        "full_takeover" => Some(AgentOwnershipMode::FullTakeover),
        "merge" => Some(AgentOwnershipMode::Merge),
        "private" => Some(AgentOwnershipMode::Private),
        _ => None,
    }
}

/// 返回工具加载方式的简明中文提示（悬停时显现于工具格右侧）。
pub const fn tool_load_mode_label(mode: LoadMode) -> &'static str {
    match mode {
        LoadMode::Static => "常驻",
        LoadMode::Dynamic => "按需",
        _ => "常驻",
    }
}

/// 上下文上限快捷档位：`(分段 id, 展示文案, token 上限)`。
const CONTEXT_CAP_PRESETS: [(&str, &str, Option<u64>); 5] = [
    ("inherit", "跟随全局", None),
    ("128000", "128K", Some(128_000)),
    ("200000", "200K", Some(200_000)),
    ("400000", "400K", Some(400_000)),
    ("1000000", "1M", Some(1_000_000)),
];

/// 思考强度档位：`(分段 id, 展示文案, 策略值)`。
const REASONING_EFFORT_PRESETS: [(&str, &str, Option<&str>); 5] = [
    ("default", "默认", None),
    ("low", "低", Some("low")),
    ("medium", "中", Some("medium")),
    ("high", "高", Some("high")),
    ("xhigh", "极高", Some("xhigh")),
];

/// 格式化 Token 上限为紧凑读数（如 `200K` / `1M` / `512K`）。
pub fn format_context_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 && tokens.is_multiple_of(1_000_000) {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000 && tokens.is_multiple_of(1_000) {
        format!("{}K", tokens / 1_000)
    } else if tokens >= 1_024 && tokens.is_multiple_of(1_024) {
        format!("{}K", tokens / 1_024)
    } else {
        format!("{tokens}")
    }
}

/// 将 `ModelPolicyDto` 中指定 Agent 的上下文上限更新为预设值（`None` 表示移除覆盖、跟随全局）。
pub fn apply_agent_context_cap(
    policy: &ModelPolicyDto,
    agent_id: &str,
    cap: Option<u64>,
) -> ModelPolicyDto {
    let mut next = policy.clone();
    match cap {
        Some(tokens) if tokens > 0 => {
            next.per_agent_max_context_tokens
                .insert(agent_id.to_string(), tokens);
        }
        _ => {
            next.per_agent_max_context_tokens.remove(agent_id);
        }
    }
    next
}

/// 将 `ModelPolicyDto` 中指定 Agent 的默认思考强度更新为目标档位（`None` 表示恢复默认）。
pub fn apply_agent_reasoning_effort(
    policy: &ModelPolicyDto,
    agent_id: &str,
    effort: Option<&str>,
) -> ModelPolicyDto {
    let mut next = policy.clone();
    match effort.map(str::trim).filter(|s| !s.is_empty()) {
        Some(level) => {
            next.per_agent_reasoning_effort
                .insert(agent_id.to_string(), level.to_string());
        }
        None => {
            next.per_agent_reasoning_effort.remove(agent_id);
        }
    }
    next
}

/// 按分类与关键词过滤工具矩阵行（保持稳定顺序，绝不重排）。
pub fn filter_tool_rows<'a>(
    rows: &'a [MatrixRow],
    category: ToolCategoryFilter,
    query: &str,
) -> Vec<&'a MatrixRow> {
    let needle = query.trim().to_lowercase();
    rows.iter()
        .filter(|row| {
            if !category.matches_row(row) {
                return false;
            }
            if needle.is_empty() {
                return true;
            }
            row.assignment.id.to_lowercase().contains(&needle)
                || row.assignment.label.to_lowercase().contains(&needle)
        })
        .collect()
}

/// 列出可供当前 Agent 选用的全部路由模型（保持路由器顺序，去重）。
pub fn available_models_for_agent(model: &DesktopModel) -> Vec<String> {
    let mut models = Vec::new();
    let push_unique = |list: &mut Vec<String>, id: &str| {
        let trimmed = id.trim();
        if !trimmed.is_empty() && !list.iter().any(|existing| existing == trimmed) {
            list.push(trimmed.to_string());
        }
    };

    if let Some(default_route) = model.router_config().default_route.as_deref() {
        push_unique(&mut models, default_route);
    }
    for route in &model.router_config().routes {
        push_unique(&mut models, &route.name);
    }
    for alias in model.router_config().aliases.keys() {
        push_unique(&mut models, alias);
    }
    for provider in &model.provider_models().providers {
        for item in &provider.models {
            if item.enabled {
                push_unique(&mut models, &item.id);
            }
        }
    }
    models
}

/// 计算工具格行尾的真实元信息（Skills 为 `"Skill"`，MCP 优先取测活或近期真实调用延迟）。
pub fn tool_trailing_meta(model: &DesktopModel, row: &MatrixRow) -> Option<String> {
    match row.capability {
        Capability::Skills => Some("Skill".to_string()),
        Capability::Mcp => {
            if let Some(res) = model.mcp_test_result(&row.assignment.id)
                && res.ok
            {
                return Some(format!("{}ms", res.latency_ms));
            }
            model
                .trace_rows()
                .iter()
                .rev()
                .find(|t| t.kind == "mcp" && t.target == row.assignment.id && t.total_ms > 0)
                .map(|t| format!("{}ms", t.total_ms))
        }
    }
}

fn active_pools_for_agent<'a>(model: &'a DesktopModel, agent: &DemoAgent) -> Vec<&'a PoolStatus> {
    let active_model = agent
        .policy
        .default_model
        .as_deref()
        .or(model.router_config().default_route.as_deref());
    let mut pools = Vec::new();
    if let Some(model_name) = active_model {
        for pool_name in model.pools_for_model(model_name) {
            if let Some(pool) = model.find_pool(&pool_name)
                && !pools.iter().any(|p: &&PoolStatus| p.pool == pool.pool)
            {
                pools.push(pool);
            }
        }
    }
    pools
}

fn agent_pool_health(model: &DesktopModel, agent: &DemoAgent) -> NodeStatus {
    let mut worst = NodeStatus::Neutral;
    for pool in active_pools_for_agent(model, agent) {
        match model.pool_status_tone(pool) {
            NodeStatus::Err => return NodeStatus::Err,
            NodeStatus::Warn => worst = NodeStatus::Warn,
            NodeStatus::Neutral | NodeStatus::Live => {}
        }
    }
    worst
}

fn build_updated_policy(
    model: &DesktopModel,
    agent: &DemoAgent,
    next_mode: AgentOwnershipMode,
) -> AgentSyncPolicy {
    let mut next = agent.policy.clone();
    let was_private = next.mode == AgentOwnershipMode::Private;
    next.mode = next_mode;
    if was_private && next_mode != AgentOwnershipMode::Private {
        next.sync_models = true;
        next.sync_mcp = true;
        next.sync_rules = true;
        next.sync_skills = model
            .eligibility()
            .check(&agent.agent_id, Capability::Skills, "default")
            .is_eligible();
    }
    next
}

fn short_rules_filename(path: &str) -> &str {
    path.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

/// ZenPie 桌面端工作台视图（`Entity<WorkbenchView>`）。
pub struct WorkbenchView {
    store: Entity<DesktopStore>,
    filter_input: Entity<InputState>,
    tool_category: ToolCategoryFilter,
    model_picker_open: bool,
    policy_panel_open: bool,
    rules_panel_open: bool,
    focus_handle: FocusHandle,
    render_sync_modal: bool,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for WorkbenchView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkbenchView")
            .field("tool_category", &self.tool_category)
            .field("model_picker_open", &self.model_picker_open)
            .field("policy_panel_open", &self.policy_panel_open)
            .field("rules_panel_open", &self.rules_panel_open)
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
    /// 创建绑定至 [`DesktopStore`] 的工作台视图，自动订阅仓库更新与工具筛选输入变化。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选能力"));

        let store_sub = cx.observe(&store, |_, _, cx| cx.notify());
        let input_sub = cx.observe(&filter_input, |_, _, cx| cx.notify());

        Self {
            store,
            filter_input,
            tool_category: ToolCategoryFilter::All,
            model_picker_open: false,
            policy_panel_open: false,
            rules_panel_open: false,
            focus_handle,
            render_sync_modal: true,
            _subscriptions: vec![store_sub, input_sub],
        }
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

    /// 获取当前工具分类筛选。
    pub fn tool_category(&self) -> ToolCategoryFilter {
        self.tool_category
    }

    /// 切换工具分类筛选。
    pub fn set_tool_category(&mut self, category: ToolCategoryFilter, cx: &mut Context<Self>) {
        if self.tool_category != category {
            self.tool_category = category;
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
        cx.notify();
    }

    /// 方向键 `↑` / `↓` 按侧栏固定顺序移动选中的 Agent（绝不重排）。
    pub fn move_agent_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> Option<String> {
        let (agent_ids, current_id) = {
            let model = self.store.read(cx).model();
            let ids: Vec<String> = model.agents().iter().map(|a| a.agent_id.clone()).collect();
            (ids, model.selected_agent_id.clone())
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
        self.store.update(cx, |s, cx| {
            s.select_agent(&target_id, cx);
        });
        cx.notify();
        Some(target_id)
    }

    /// 收起工作台内已展开的模型选择器、按 Agent 策略面板或全局规则预览。
    pub fn dismiss_inline_overlays(&mut self, cx: &mut Context<Self>) -> bool {
        if self.model_picker_open || self.policy_panel_open || self.rules_panel_open {
            self.model_picker_open = false;
            self.policy_panel_open = false;
            self.rules_panel_open = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    // ---------------------------------------------------------------- 左侧 256px Agent 侧栏

    fn render_sidebar(&self, model: &DesktopModel, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let agents = model.agents();
        let selected_id = model.selected_agent_id.as_deref();
        let default_route = model.router_config().default_route.as_deref();

        let list = v_flex()
            .id("workbench-agent-list")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scrollbar()
            .when(agents.is_empty(), |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .flex_shrink_0()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.xxl)
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.body, &fonts)
                                .child("未发现本机 Agent"),
                        ),
                )
            })
            .children(agents.iter().map(|agent| {
                let is_selected = selected_id == Some(agent.agent_id.as_str());
                let is_managed = agent.is_managed();
                let pending_count = model.agent_pending_count(&agent.agent_id);
                let has_pending = is_managed && (pending_count > 0 || agent.pending_sync);
                let pool_health = if is_managed {
                    agent_pool_health(model, agent)
                } else {
                    NodeStatus::Neutral
                };
                let is_live = is_managed && model.agent_tps(&agent.agent_id) > 0.0;
                let model_slug = if is_managed {
                    agent
                        .policy
                        .default_model
                        .as_deref()
                        .or(default_route)
                        .unwrap_or("—")
                } else {
                    "—"
                };

                let agent_id_for_click = agent.agent_id.clone();
                let store = self.store.clone();
                let focus_for_click = self.focus_handle.clone();
                let icon_path = agent_icon_path(&agent.plugin_id);
                let name_tip = SharedString::from(agent.name.clone());

                let row_bg = if is_selected { c.slab } else { c.bench };
                let name_color = if is_selected {
                    c.ink
                } else if !is_managed {
                    c.ink_3
                } else {
                    c.ink_2
                };
                let icon_fg = if is_selected {
                    c.ink
                } else if is_managed {
                    c.ink_2
                } else {
                    c.ink_4
                };
                let sub_color = if is_managed { c.ink_3 } else { c.ink_4 };

                // 状态圆点严格遵守 The Status-Only Color Rule：静息健康保持中性无彩色点
                let trailing_status = h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_end()
                    .gap(tokens.spacing.xs)
                    .map(|this| {
                        if !is_managed {
                            this.child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("未接管"),
                            )
                        } else if has_pending {
                            let label = if pending_count > 0 {
                                format!("{pending_count} 待写入")
                            } else {
                                "待写入".to_string()
                            };
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(c.warn_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .zp_tabular_nums()
                                    .child(label),
                            )
                            .child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .flex_shrink_0()
                                    .rounded(tokens.radius.full)
                                    .bg(c.warn),
                            )
                        } else if pool_health == NodeStatus::Err {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(c.err_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("异常"),
                            )
                            .child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .flex_shrink_0()
                                    .rounded(tokens.radius.full)
                                    .bg(c.err),
                            )
                        } else if pool_health == NodeStatus::Warn {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(c.warn_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .zp_tabular_nums()
                                    .child("429"),
                            )
                            .child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .flex_shrink_0()
                                    .rounded(tokens.radius.full)
                                    .bg(c.warn),
                            )
                        } else if is_live {
                            this.child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .flex_shrink_0()
                                    .rounded(tokens.radius.full)
                                    .bg(c.live),
                            )
                        } else {
                            this
                        }
                    });

                h_flex()
                    .id(SharedString::from(format!(
                        "wb-agent-row:{}",
                        agent.plugin_id
                    )))
                    .group("wb-agent-row")
                    .test_support()
                    .w_full()
                    .h(tokens.height.list_row)
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .bg(row_bg)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .border_b_1()
                    .border_color(c.line)
                    .when(!is_selected, |this| {
                        this.hover(move |s| s.bg(c.hover_on(c.bench)))
                            .active(move |s| s.bg(c.pressed_on(c.bench)))
                    })
                    .on_click(move |_, window, cx| {
                        window.focus(&focus_for_click, cx);
                        store.update(cx, |s, cx| {
                            s.select_agent(&agent_id_for_click, cx);
                        });
                    })
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.md)
                            .child(
                                svg()
                                    .path(icon_path)
                                    .size(px_to_rems(15.0))
                                    .text_color(icon_fg)
                                    .flex_shrink_0(),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(tokens.spacing.xxs)
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "wb-agent-name:{}",
                                                agent.plugin_id
                                            )))
                                            .truncate()
                                            .text_color(name_color)
                                            .when(!is_selected && is_managed, |this| {
                                                this.group_hover("wb-agent-row", move |s| {
                                                    s.text_color(c.ink)
                                                })
                                            })
                                            .zp_text(tokens.typography.name, &fonts)
                                            .tooltip(move |window, cx| {
                                                Tooltip::new(name_tip.clone()).build(window, cx)
                                            })
                                            .child(agent.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(sub_color)
                                            .zp_text(tokens.typography.mono, &fonts)
                                            .child(model_slug.to_string()),
                                    ),
                            ),
                    )
                    .child(trailing_status)
            }));

        let store_for_rescan = self.store.clone();
        let rules_active = self.rules_panel_open;
        let sidebar_footer = h_flex()
            .id("workbench-sidebar-footer")
            .test_support()
            .w_full()
            .h(tokens.height.dense_row)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_t_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .id("wb-global-rules-btn")
                    .test_support()
                    .h(tokens.height.small_control)
                    .px(tokens.spacing.xs)
                    .rounded(tokens.radius.sm)
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .text_color(if rules_active { c.ink } else { c.ink_2 })
                    .when(rules_active, |this| this.bg(c.hover))
                    .hover(move |s| s.bg(c.hover).text_color(c.ink))
                    .zp_text(tokens.typography.control, &fonts)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.rules_panel_open = !this.rules_panel_open;
                        if this.rules_panel_open {
                            this.model_picker_open = false;
                            this.policy_panel_open = false;
                        }
                        cx.notify();
                    }))
                    .child(
                        Icon::new(IconName::Menu)
                            .size(px_to_rems(13.0))
                            .text_color(if rules_active { c.ink } else { c.ink_3 }),
                    )
                    .child("全局规则"),
            )
            .child(
                div().id("wb-rescan-slot").test_support().child(
                    ZpButton::new("wb-rescan")
                        .icon_only()
                        .icon(IconName::RefreshCw)
                        .tooltip("重新扫描本机 Agent 与插件")
                        .on_click(move |_, _, cx| {
                            store_for_rescan.update(cx, |s, cx| {
                                s.sync_plugins(true, false, cx);
                            });
                        }),
                ),
            );

        v_flex()
            .id("workbench-sidebar")
            .test_support()
            .w(tokens.layout.sidebar_width)
            .h_full()
            .flex_shrink_0()
            .bg(c.bench)
            .border_r_1()
            .border_color(c.line)
            .child(list)
            .child(sidebar_footer)
    }

    // ---------------------------------------------------------------- 右侧详情 56px 标题栏

    fn render_detail_header(
        &self,
        model: &DesktopModel,
        agent: &DemoAgent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let pending_count = model.agent_pending_count(&agent.agent_id);
        let has_pending = agent.is_managed() && (pending_count > 0 || agent.pending_sync);
        let has_snapshot = agent.last_snapshot.is_some();
        let is_unsync_action = agent.policy.mode == AgentOwnershipMode::Private && has_snapshot;

        // 关键语义修复（F20）：Merge 为可写入的「合并接管」，绝不误标为只读
        let mode_items = vec![
            SegmentItem::new(
                takeover_segment_id(AgentOwnershipMode::Merge),
                takeover_mode_label(AgentOwnershipMode::Merge),
            ),
            SegmentItem::new(
                takeover_segment_id(AgentOwnershipMode::FullTakeover),
                takeover_mode_label(AgentOwnershipMode::FullTakeover),
            ),
            SegmentItem::new(
                takeover_segment_id(AgentOwnershipMode::Private),
                takeover_mode_label(AgentOwnershipMode::Private),
            ),
        ];
        let active_mode_id = takeover_segment_id(agent.policy.mode);

        let store_for_mode = self.store.clone();
        let plugin_id_for_mode = agent.plugin_id.clone();

        let store_for_diff = self.store.clone();
        let plugin_id_for_diff = agent.plugin_id.clone();

        let diff_variant = if has_pending || is_unsync_action {
            ZpButtonVariant::Primary
        } else {
            ZpButtonVariant::Ghost
        };
        let diff_label = if is_unsync_action {
            "预览解绑"
        } else {
            "预览 Diff"
        };

        let title_tip = SharedString::from(agent.name.clone());
        let icon_color = if agent.is_managed() { c.ink } else { c.ink_3 };

        let diff_slot = h_flex()
            .id("wb-preview-diff-slot")
            .test_support()
            .w(px_to_rems(96.0))
            .flex_shrink_0()
            .justify_end()
            .child(
                ZpButton::new(SharedString::from(format!(
                    "wb-preview-diff:{}",
                    agent.plugin_id
                )))
                .with_variant(diff_variant)
                .fixed_width(px(88.0))
                .label(diff_label)
                .on_click(move |_, _, cx| {
                    store_for_diff.update(cx, |s, cx| {
                        if is_unsync_action {
                            s.plan_agent_unsync(&plugin_id_for_diff, cx);
                        } else {
                            s.plan_agent_sync(&plugin_id_for_diff, cx);
                        }
                    });
                }),
            );

        h_flex()
            .id("workbench-detail-header")
            .w_full()
            .h(tokens.height.list_row)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.lg)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        svg()
                            .path(agent_icon_path(&agent.plugin_id))
                            .size(px_to_rems(15.0))
                            .text_color(icon_color)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .id("wb-agent-title")
                            .test_support()
                            .min_w_0()
                            .max_w(px_to_rems(220.0))
                            .truncate()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.title, &fonts)
                            .tooltip(move |window, cx| {
                                Tooltip::new(title_tip.clone()).build(window, cx)
                            })
                            .child(agent.name.clone()),
                    )
                    .when_some(agent.config_path.clone(), |this, config_path| {
                        let copy_path = config_path.clone();
                        let tip = SharedString::from(format!("{config_path}（点击复制路径）"));
                        this.child(
                            div()
                                .id("wb-agent-config-path")
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .px(tokens.spacing.xs)
                                .py(tokens.spacing.xxs)
                                .rounded(tokens.radius.sm)
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .hover(move |s| s.bg(c.hover).text_color(c.ink_2))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_path.clone(),
                                    ));
                                })
                                .child(config_path),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.lg)
                    .child(
                        div()
                            .id("wb-takeover-mode-slot")
                            .test_support()
                            .flex_shrink_0()
                            .child(
                                SegmentedUnderline::new(
                                    SharedString::from(format!(
                                        "wb-takeover-mode:{}",
                                        agent.plugin_id
                                    )),
                                    mode_items,
                                    active_mode_id,
                                )
                                .on_select(
                                    move |seg_id: &SharedString, _, cx| {
                                        let Some(next_mode) =
                                            takeover_mode_from_segment_id(seg_id.as_ref())
                                        else {
                                            return;
                                        };
                                        store_for_mode.update(cx, |s, cx| {
                                            let Some(current_agent) =
                                                s.model().find_agent(&plugin_id_for_mode).cloned()
                                            else {
                                                return;
                                            };
                                            if current_agent.policy.mode == next_mode {
                                                return;
                                            }
                                            let next_policy = build_updated_policy(
                                                s.model(),
                                                &current_agent,
                                                next_mode,
                                            );
                                            s.save_agent_sync_policy(
                                                &plugin_id_for_mode,
                                                next_policy,
                                                cx,
                                            );
                                        });
                                    },
                                ),
                            ),
                    )
                    .child(diff_slot),
            )
    }

    // ---------------------------------------------------------------- 单行 52px 不换行路由条 + 可折叠策略/模型/规则面板

    fn render_routing_strip(
        &self,
        model: &DesktopModel,
        agent: &DemoAgent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let active_model = agent
            .policy
            .default_model
            .as_deref()
            .or(model.router_config().default_route.as_deref());
        let pools = active_pools_for_agent(model, agent);
        let primary_pool = pools.first().copied();
        let fallback_pools = if pools.len() > 1 { &pools[1..] } else { &[] };

        let model_icon_source = primary_pool
            .map(|p| p.pool.as_str())
            .or(active_model)
            .unwrap_or("provider");
        let model_label = active_model.unwrap_or("未指定路由");
        let model_tip = SharedString::from(format!("默认模型：{model_label}"));

        let model_picker_trigger = h_flex()
            .id("wb-model-picker-trigger")
            .test_support()
            .h(tokens.height.control)
            .min_w(px_to_rems(120.0))
            .max_w(px_to_rems(240.0))
            .flex_shrink_1()
            .overflow_hidden()
            .px(tokens.spacing.sm)
            .gap(tokens.spacing.sm)
            .bg(c.slab)
            .rounded(tokens.radius.md)
            .border_1()
            .border_color(if self.model_picker_open {
                c.ink
            } else {
                c.line_strong
            })
            .items_center()
            .justify_between()
            .hover(move |s| s.bg(c.hover_on(c.slab)))
            .tooltip(move |window, cx| Tooltip::new(model_tip.clone()).build(window, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.model_picker_open = !this.model_picker_open;
                if this.model_picker_open {
                    this.policy_panel_open = false;
                    this.rules_panel_open = false;
                }
                cx.notify();
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        svg()
                            .path(provider_icon_path(model_icon_source))
                            .size(px_to_rems(14.0))
                            .text_color(if active_model.is_some() {
                                c.ink
                            } else {
                                c.ink_3
                            })
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(if active_model.is_some() {
                                c.ink
                            } else {
                                c.ink_3
                            })
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(model_label.to_string()),
                    ),
            )
            .child(
                Icon::new(if self.model_picker_open {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                })
                .size(px_to_rems(12.0))
                .text_color(c.ink_3),
            );

        let primary_meter_el = if let Some(pool) = primary_pool {
            let pool_id = pool.pool.clone();
            let pool_label = model.pool_label(&pool.pool);
            let segments = model.pool_meter_segments(pool);
            let (avail, total) = model.pool_available_key_counts(pool);
            let tone = model.pool_status_tone(pool);
            let tip = SharedString::from(format!("在模型页查看 {pool_label} 密钥池"));
            let store_for_pool = self.store.clone();
            let click_pool_id = pool_id.clone();

            let (count_color, extra_status) = match tone {
                NodeStatus::Err => (c.err_fg, Some(("异常", c.err_fg))),
                NodeStatus::Warn => (c.warn_fg, Some(("限流", c.warn_fg))),
                NodeStatus::Neutral | NodeStatus::Live => (c.ink_3, None),
            };

            h_flex()
                .id(SharedString::from(format!("wb-pool-meter:{pool_id}")))
                .test_support()
                .flex_shrink_0()
                .h(tokens.height.control)
                .px(tokens.spacing.xs)
                .rounded(tokens.radius.md)
                .items_center()
                .gap(tokens.spacing.sm)
                .hover(move |s| s.bg(c.hover))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(move |_, _, cx| {
                    store_for_pool.update(cx, |s, cx| {
                        s.open_pool_in_models(&click_pool_id, cx);
                    });
                })
                .child(
                    MeterSegments::new(
                        SharedString::from(format!("wb-meter-seg:{pool_id}")),
                        segments,
                    )
                    .small(),
                )
                .child(
                    div()
                        .text_color(count_color)
                        .zp_text(tokens.typography.mono, &fonts)
                        .zp_tabular_nums()
                        .child(format!("{avail}/{total}")),
                )
                .when_some(extra_status, |this, (text, fg)| {
                    this.child(
                        div()
                            .text_color(fg)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(text),
                    )
                })
                .into_any_element()
        } else {
            div()
                .flex_shrink_0()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("无活跃密钥池")
                .into_any_element()
        };

        let fallback_el = if let Some(fb) = fallback_pools.first().copied() {
            let fb_id = fb.pool.clone();
            let fb_label = model.pool_label(&fb.pool);
            let extra_count = fallback_pools.len().saturating_sub(1);
            let display = if extra_count > 0 {
                format!("{fb_label} +{extra_count}")
            } else {
                fb_label.clone()
            };
            let tip = SharedString::from(format!("在模型页查看备援池 {fb_label}"));
            let store_for_fb = self.store.clone();
            let click_fb_id = fb_id.clone();

            Some(
                h_flex()
                    .id(SharedString::from(format!("wb-pool-meter:{fb_id}")))
                    .test_support()
                    .min_w_0()
                    .overflow_hidden()
                    .h(tokens.height.control)
                    .px(tokens.spacing.xs)
                    .rounded(tokens.radius.md)
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .hover(move |s| s.bg(c.hover))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(move |_, _, cx| {
                        store_for_fb.update(cx, |s, cx| {
                            s.open_pool_in_models(&click_fb_id, cx);
                        });
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("备援"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.control, &fonts)
                            .child(display),
                    ),
            )
        } else {
            None
        };

        let model_policy = model.model_policy();
        let has_policy_override = model_policy
            .per_agent_max_context_tokens
            .contains_key(&agent.agent_id)
            || model_policy
                .per_agent_reasoning_effort
                .contains_key(&agent.agent_id);
        let policy_btn_variant = if self.policy_panel_open || has_policy_override {
            ZpButtonVariant::Default
        } else {
            ZpButtonVariant::Ghost
        };

        let route_bar = h_flex()
            .id("workbench-routing-row")
            .test_support()
            .w_full()
            .h(px_to_rems(52.0))
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.md)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(model_picker_trigger)
                    .child(primary_meter_el)
                    .when_some(fallback_el, |this, el| this.child(el)),
            )
            .child(
                div()
                    .id("wb-policy-toggle-slot")
                    .test_support()
                    .flex_shrink_0()
                    .child(
                        ZpButton::new("wb-policy-toggle")
                            .with_variant(policy_btn_variant)
                            .small()
                            .icon(IconName::Settings2)
                            .label("策略")
                            .tooltip("展开或收起上下文上限与思考强度")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.policy_panel_open = !this.policy_panel_open;
                                if this.policy_panel_open {
                                    this.model_picker_open = false;
                                    this.rules_panel_open = false;
                                }
                                cx.notify();
                            })),
                    ),
            );

        v_flex()
            .id("workbench-routing-policy-strip")
            .w_full()
            .flex_shrink_0()
            .child(route_bar)
            .when(self.model_picker_open, |this| {
                this.child(self.render_model_picker_panel(model, agent, cx))
            })
            .when(self.policy_panel_open, |this| {
                this.child(self.render_policy_panel(model, agent, cx))
            })
            .when(self.rules_panel_open, |this| {
                this.child(self.render_global_rules_panel(model, cx))
            })
    }

    fn render_model_picker_panel(
        &self,
        model: &DesktopModel,
        agent: &DemoAgent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let available = available_models_for_agent(model);
        let current_override = agent.policy.default_model.as_deref();
        let default_route = model.router_config().default_route.as_deref();

        let inherit_active = current_override.is_none();
        let inherit_label = match default_route {
            Some(r) => format!("跟随全局默认 ({r})"),
            None => "跟随全局默认".to_string(),
        };
        let plugin_id_inherit = agent.plugin_id.clone();

        v_flex()
            .id("wb-model-picker-panel")
            .test_support()
            .w_full()
            .flex_shrink_0()
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .child(
                h_flex()
                    .id("wb-model-option:inherit")
                    .test_support()
                    .w_full()
                    .h(tokens.height.dense_row)
                    .px(tokens.spacing.xl)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .hover(move |s| s.bg(c.hover_on(c.slab)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model_picker_open = false;
                        this.store.update(cx, |s, cx| {
                            if let Some(cur) = s.model().find_agent(&plugin_id_inherit).cloned() {
                                let mut next = cur.policy.clone();
                                next.default_model = None;
                                s.save_agent_sync_policy(&plugin_id_inherit, next, cx);
                            }
                        });
                        cx.notify();
                    }))
                    .child(
                        div()
                            .truncate()
                            .text_color(if inherit_active { c.ink } else { c.ink_2 })
                            .zp_text(tokens.typography.control, &fonts)
                            .child(inherit_label),
                    )
                    .when(inherit_active, |this| {
                        this.child(
                            Icon::new(IconName::Check)
                                .size(px_to_rems(13.0))
                                .text_color(c.ink),
                        )
                    }),
            )
            .children(available.into_iter().map(|slug| {
                let is_selected = current_override == Some(slug.as_str());
                let plugin_id = agent.plugin_id.clone();
                let target_slug = slug.clone();
                let pools = model.pools_for_model(&slug);
                let pool_hint = pools
                    .first()
                    .map(|p| model.pool_label(p))
                    .unwrap_or_default();
                let icon_src = pools.first().map(String::as_str).unwrap_or(slug.as_str());

                h_flex()
                    .id(SharedString::from(format!("wb-model-option:{slug}")))
                    .test_support()
                    .w_full()
                    .h(tokens.height.dense_row)
                    .px(tokens.spacing.xl)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .hover(move |s| s.bg(c.hover_on(c.slab)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model_picker_open = false;
                        this.store.update(cx, |s, cx| {
                            if let Some(cur) = s.model().find_agent(&plugin_id).cloned() {
                                let mut next = cur.policy.clone();
                                next.default_model = Some(target_slug.clone());
                                s.save_agent_sync_policy(&plugin_id, next, cx);
                            }
                        });
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                svg()
                                    .path(provider_icon_path(icon_src))
                                    .size(px_to_rems(14.0))
                                    .text_color(if is_selected { c.ink } else { c.ink_3 })
                                    .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(if is_selected { c.ink } else { c.ink_2 })
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(slug),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .when(!pool_hint.is_empty(), |this| {
                                this.child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(pool_hint),
                                )
                            })
                            .when(is_selected, |this| {
                                this.child(
                                    Icon::new(IconName::Check)
                                        .size(px_to_rems(13.0))
                                        .text_color(c.ink),
                                )
                            }),
                    )
            }))
    }

    fn render_policy_panel(
        &self,
        model: &DesktopModel,
        agent: &DemoAgent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let model_policy = model.model_policy();
        let current_cap = model_policy
            .per_agent_max_context_tokens
            .get(&agent.agent_id)
            .copied();
        let active_cap_id: SharedString = match current_cap {
            None => SharedString::from("inherit"),
            Some(v) => SharedString::from(v.to_string()),
        };

        let mut cap_items: Vec<SegmentItem> = CONTEXT_CAP_PRESETS
            .iter()
            .map(|(id, label, _)| {
                let text = if *id == "inherit" {
                    if let Some(global) = model_policy.global_max_context_tokens {
                        format!("全局 {}", format_context_tokens(global))
                    } else {
                        (*label).to_string()
                    }
                } else {
                    (*label).to_string()
                };
                SegmentItem::new(*id, text)
            })
            .collect();
        if let Some(custom_val) = current_cap
            && !CONTEXT_CAP_PRESETS
                .iter()
                .any(|(_, _, v)| *v == Some(custom_val))
        {
            cap_items.push(SegmentItem::new(
                custom_val.to_string(),
                format_context_tokens(custom_val),
            ));
        }

        let current_effort = model_policy
            .reasoning_effort_for_agent(Some(&agent.agent_id))
            .map(str::to_string);
        let active_effort_id: SharedString = current_effort.as_deref().map_or_else(
            || SharedString::from("default"),
            |s| SharedString::from(s.to_string()),
        );
        let mut effort_items: Vec<SegmentItem> = REASONING_EFFORT_PRESETS
            .iter()
            .map(|(id, label, _)| SegmentItem::new(*id, *label))
            .collect();
        if let Some(custom_effort) = current_effort.as_deref()
            && !REASONING_EFFORT_PRESETS
                .iter()
                .any(|(id, _, _)| *id == custom_effort)
        {
            effort_items.push(SegmentItem::new(
                custom_effort.to_string(),
                custom_effort.to_string(),
            ));
        }

        let store_for_cap = self.store.clone();
        let agent_id_for_cap = agent.agent_id.clone();
        let store_for_effort = self.store.clone();
        let agent_id_for_effort = agent.agent_id.clone();

        v_flex()
            .id("workbench-policy-panel")
            .test_support()
            .w_full()
            .flex_shrink_0()
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .child(
                h_flex()
                    .w_full()
                    .min_h(tokens.height.dense_row)
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xs)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("上下文上限"),
                    )
                    .child(
                        div().id("wb-context-cap-slot").test_support().child(
                            SegmentedUnderline::new(
                                SharedString::from(format!("wb-context-cap:{}", agent.agent_id)),
                                cap_items,
                                active_cap_id,
                            )
                            .on_select(
                                move |seg_id: &SharedString, _, cx| {
                                    let cap = if seg_id.as_ref() == "inherit" {
                                        None
                                    } else {
                                        seg_id.as_ref().parse::<u64>().ok()
                                    };
                                    store_for_cap.update(cx, |s, cx| {
                                        let next = apply_agent_context_cap(
                                            s.model().model_policy(),
                                            &agent_id_for_cap,
                                            cap,
                                        );
                                        s.save_model_policy(next, cx);
                                    });
                                },
                            ),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .min_h(tokens.height.dense_row)
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xs)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("思考强度"),
                    )
                    .child(
                        div().id("wb-reasoning-effort-slot").test_support().child(
                            SegmentedUnderline::new(
                                SharedString::from(format!(
                                    "wb-reasoning-effort:{}",
                                    agent.agent_id
                                )),
                                effort_items,
                                active_effort_id,
                            )
                            .on_select(
                                move |seg_id: &SharedString, _, cx| {
                                    let effort = if seg_id.as_ref() == "default" {
                                        None
                                    } else {
                                        Some(seg_id.as_ref())
                                    };
                                    store_for_effort.update(cx, |s, cx| {
                                        let next = apply_agent_reasoning_effort(
                                            s.model().model_policy(),
                                            &agent_id_for_effort,
                                            effort,
                                        );
                                        s.save_model_policy(next, cx);
                                    });
                                },
                            ),
                        ),
                    ),
            )
    }

    fn render_global_rules_panel(
        &self,
        model: &DesktopModel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rules = model.global_rules();
        let path_str = rules.path.display().to_string();
        let status_text = if rules.exists {
            format!("{} 字节", rules.bytes)
        } else {
            "尚未创建".to_string()
        };
        let preview = rules.content.lines().take(4).collect::<Vec<_>>().join("\n");

        v_flex()
            .id("workbench-global-rules-panel")
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .gap(tokens.spacing.sm)
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.name, &fonts)
                                    .child("全局规则"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(path_str),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .zp_tabular_nums()
                                    .child(status_text),
                            )
                            .child(
                                ZpButton::new("wb-global-rules-close")
                                    .icon_only()
                                    .icon(IconName::Close)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.rules_panel_open = false;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .when(!preview.trim().is_empty(), |this| {
                this.child(
                    div()
                        .w_full()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(preview),
                )
            })
    }

    // ---------------------------------------------------------------- 工具勾选框网格区

    fn render_unmanaged_state(
        &self,
        agent: &DemoAgent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let store = self.store.clone();
        let plugin_id = agent.plugin_id.clone();

        let (headline, detail) = if !agent.active {
            (
                format!("{} 插件未启用", agent.name),
                "ZenPie 当前不会读取或写入其本地配置。".to_string(),
            )
        } else {
            (
                format!("{} 当前处于不接管模式", agent.name),
                "ZenPie 不会向不接管的 Agent 写入路由、MCP 或 Skills 配置。".to_string(),
            )
        };

        v_flex()
            .id("workbench-unmanaged-state")
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.xxl)
            .gap(tokens.spacing.md)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child(headline),
            )
            .child(
                div()
                    .max_w(px_to_rems(520.0))
                    .text_color(c.ink_2)
                    .zp_text(tokens.typography.body, &fonts)
                    .child(detail),
            )
            .child(
                h_flex().items_center().gap(tokens.spacing.sm).child(
                    div().id("wb-enable-takeover-slot").test_support().child(
                        ZpButton::new(SharedString::from(format!(
                            "wb-enable-takeover:{}",
                            agent.plugin_id
                        )))
                        .primary()
                        .label("切换为合并接管")
                        .on_click(move |_, _, cx| {
                            store.update(cx, |s, cx| {
                                let Some(current) = s.model().find_agent(&plugin_id).cloned()
                                else {
                                    return;
                                };
                                let next = build_updated_policy(
                                    s.model(),
                                    &current,
                                    AgentOwnershipMode::Merge,
                                );
                                s.save_agent_sync_policy(&plugin_id, next, cx);
                            });
                        }),
                    ),
                ),
            )
    }

    fn render_tools_section(
        &self,
        model: &DesktopModel,
        agent: &DemoAgent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if !agent.is_managed() {
            return self.render_unmanaged_state(agent, cx).into_any_element();
        }

        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let all_rows = model.matrix_rows();
        let query = self.filter_query(cx);
        let filtered_rows = filter_tool_rows(all_rows, self.tool_category, &query);

        let mut assigned_count = 0usize;
        let mut eligible_count = 0usize;
        for row in all_rows {
            let (sync_state, _) = model.assignment_state(&agent.agent_id, row);
            if sync_state != AssignmentSyncState::Unsupported {
                eligible_count += 1;
                if matches!(
                    sync_state,
                    AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite
                ) {
                    assigned_count += 1;
                }
            }
        }

        // 4 档安静分类页签（去除冗余数字计数）
        let category_items = vec![
            SegmentItem::new(
                ToolCategoryFilter::All.id(),
                ToolCategoryFilter::All.label(),
            ),
            SegmentItem::new(
                ToolCategoryFilter::Mcp.id(),
                ToolCategoryFilter::Mcp.label(),
            ),
            SegmentItem::new(
                ToolCategoryFilter::Search.id(),
                ToolCategoryFilter::Search.label(),
            ),
            SegmentItem::new(
                ToolCategoryFilter::Skills.id(),
                ToolCategoryFilter::Skills.label(),
            ),
        ];

        let toolbar = h_flex()
            .id("workbench-tools-toolbar")
            .w_full()
            .h(tokens.height.topbar)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.md)
            .child(
                div()
                    .id("wb-tool-category-slot")
                    .test_support()
                    .flex_shrink_0()
                    .child(
                        SegmentedUnderline::new(
                            "wb-tool-category",
                            category_items,
                            self.tool_category.id(),
                        )
                        .on_select(cx.listener(
                            |this, seg_id: &SharedString, _, cx| {
                                this.set_tool_category(
                                    ToolCategoryFilter::from_id(seg_id.as_ref()),
                                    cx,
                                );
                            },
                        )),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(format!("{assigned_count} / {eligible_count}")),
                    )
                    .child(
                        div()
                            .id("wb-tool-filter-slot")
                            .test_support()
                            .w(px_to_rems(152.0))
                            .child(
                                FilterInput::filter("workbench-tool-filter", &self.filter_input)
                                    .prefix_icon(None),
                            ),
                    ),
            );

        let has_active_filter =
            !query.trim().is_empty() || self.tool_category != ToolCategoryFilter::All;
        let store_for_caps = self.store.clone();

        let grid_body = if filtered_rows.is_empty() {
            v_flex()
                .id("workbench-tools-empty")
                .test_support()
                .w_full()
                .flex_shrink_0()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xxl)
                .gap(tokens.spacing.md)
                .child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.body, &fonts)
                        .child(if has_active_filter {
                            "当前筛选条件下没有匹配的能力。"
                        } else {
                            "尚未接入任何能力，新增能力默认对已有 Agent 不可见。"
                        }),
                )
                .child(if has_active_filter {
                    div()
                        .id("wb-clear-filter-slot")
                        .test_support()
                        .child(ZpButton::new("wb-clear-filter").label("清除筛选").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.clear_filter(window, cx);
                            }),
                        ))
                        .into_any_element()
                } else {
                    div()
                        .id("wb-goto-capabilities-slot")
                        .test_support()
                        .child(
                            ZpButton::new("wb-goto-capabilities")
                                .label("前往能力页")
                                .on_click(move |_, _, cx| {
                                    store_for_caps.update(cx, |s, cx| {
                                        s.set_active_tab(NavTab::Capabilities, cx);
                                    });
                                }),
                        )
                        .into_any_element()
                })
                .into_any_element()
        } else {
            let mut rows_el = v_flex().id("workbench-tools-grid").w_full().flex_shrink_0();
            for pair in filtered_rows.chunks(2) {
                let left = pair[0];
                let right = pair.get(1).copied();

                let left_cell = self.render_tool_cell(model, agent, left);
                let left_slot = div()
                    .id(SharedString::from(format!(
                        "wb-tool-cell:{}:{}:{}",
                        agent.agent_id,
                        left.capability.slot(),
                        left.assignment.id
                    )))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .border_r_1()
                    .border_color(c.line)
                    .child(left_cell);

                // 奇数末行留白：不画空边框占位格
                let right_slot = if let Some(right_row) = right {
                    let right_cell = self.render_tool_cell(model, agent, right_row);
                    div()
                        .id(SharedString::from(format!(
                            "wb-tool-cell:{}:{}:{}",
                            agent.agent_id,
                            right_row.capability.slot(),
                            right_row.assignment.id
                        )))
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .child(right_cell)
                        .into_any_element()
                } else {
                    div().flex_1().min_w_0().into_any_element()
                };

                rows_el = rows_el.child(
                    h_flex()
                        .w_full()
                        .flex_shrink_0()
                        .items_stretch()
                        .child(left_slot)
                        .child(right_slot),
                );
            }
            rows_el.into_any_element()
        };

        let mut preserved_items: Vec<String> = agent.private_state.private_mcp_names.clone();
        if let Some(rules_path) = agent.rules_support.global_path.as_deref() {
            preserved_items.push(short_rules_filename(rules_path).to_string());
        }

        let priv_foot = h_flex()
            .id("workbench-priv-foot")
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .items_center()
            .gap(tokens.spacing.sm)
            .child(
                Icon::new(IconName::FileText)
                    .size(px_to_rems(12.0))
                    .text_color(c.ink_4),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("保留原有配置注释与手改区块，写入前展示 Diff"),
            )
            .children(preserved_items.into_iter().take(3).map(|item| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .child(item)
            }));

        v_flex()
            .id("workbench-tools-section")
            .w_full()
            .flex_shrink_0()
            .child(toolbar)
            .child(grid_body)
            .child(priv_foot)
            .into_any_element()
    }

    fn render_tool_cell(
        &self,
        model: &DesktopModel,
        agent: &DemoAgent,
        row: &MatrixRow,
    ) -> CheckboxGridCell {
        let (sync_state, unsupported_reason) = model.assignment_state(&agent.agent_id, row);
        let checked = matches!(
            sync_state,
            AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite
        );
        let pending_sync = matches!(
            sync_state,
            AssignmentSyncState::PendingWrite | AssignmentSyncState::PendingRemove
        );
        let label = if row.assignment.label.trim().is_empty() {
            row.assignment.id.clone()
        } else {
            row.assignment.label.clone()
        };
        let cell_id = SharedString::from(format!(
            "wb-tool:{}:{}:{}",
            agent.agent_id,
            row.capability.slot(),
            row.assignment.id
        ));

        let is_skill = row.capability == Capability::Skills;
        let is_search = is_search_row(row);
        let icon_path = tool_icon_path(&row.assignment.id, is_skill, is_search);

        let mut cell = CheckboxGridCell::new(cell_id, label, checked)
            .icon_path(icon_path)
            .load_mode(tool_load_mode_label(row.assignment.load_mode))
            .pending_sync(pending_sync);

        if let Some(meta) = tool_trailing_meta(model, row) {
            cell = cell.trailing_meta(meta);
        }

        if let Some(reason) = unsupported_reason {
            cell = cell.unsupported_reason(reason);
        } else {
            let store = self.store.clone();
            let agent_id = agent.agent_id.clone();
            let capability = row.capability;
            let tool_id = row.assignment.id.clone();
            cell = cell.on_toggle(move |_, _, cx| {
                store.update(cx, |s, cx| {
                    s.toggle_tool_assignment(&agent_id, capability, &tool_id, cx);
                });
            });
        }

        cell
    }

    // ---------------------------------------------------------------- 右侧详情主面板

    fn render_detail(&self, model: &DesktopModel, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let Some(agent) = model.selected_agent() else {
            return v_flex()
                .id("workbench-detail")
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .bg(c.bench)
                .items_center()
                .justify_center()
                .px(tokens.spacing.xl)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.headline, &fonts)
                        .child("未选择 Agent"),
                )
                .into_any_element();
        };

        v_flex()
            .id("workbench-detail")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(c.bench)
            // 1. 固定 56px 详情标题栏
            .child(self.render_detail_header(model, agent, cx))
            // 2. 纵向滚动主体（子容器严格带 flex_shrink_0，防止 Taffy 折叠）
            .child(
                v_flex()
                    .id("workbench-detail-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .child(self.render_routing_strip(model, agent, cx))
                    .child(self.render_tools_section(model, agent, cx)),
            )
            .into_any_element()
    }
}

impl Render for WorkbenchView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = zp_tokens(cx).colors;
        let model = self.store.read(cx).model().clone();
        let show_modal = self.render_sync_modal && model.sync_diff_modal.is_some();
        let focus_for_restore = self.focus_handle.clone();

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
                this.move_agent_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNextAgent, _, cx| {
                this.move_agent_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &DismissWorkbenchOverlay, _, cx| {
                this.dismiss_inline_overlays(cx);
            }))
            .child(
                h_flex()
                    .items_stretch()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .child(self.render_sidebar(&model, cx))
                    .child(self.render_detail(&model, cx)),
            )
            .when(show_modal, |this| {
                this.child(
                    SyncDiffModal::new(&self.store).on_dismiss(move |window, cx| {
                        window.focus(&focus_for_restore, cx);
                    }),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, ElementId, TestAppContext, WindowBounds, WindowOptions, px, size};

    use super::*;
    use crate::demo::{DemoDataset, DemoMode};
    use crate::theme::{apply_theme, register_fonts};
    use crate::tokens::ThemeMode;
    use crate::ui::components::AgentChipState;

    #[test]
    fn pure_helpers_handle_policy_mutations_filtering_and_mode_mapping() {
        assert_eq!(
            takeover_mode_from_segment_id(takeover_segment_id(AgentOwnershipMode::FullTakeover)),
            Some(AgentOwnershipMode::FullTakeover)
        );
        assert_eq!(
            takeover_mode_from_segment_id(takeover_segment_id(AgentOwnershipMode::Merge)),
            Some(AgentOwnershipMode::Merge)
        );
        assert_eq!(
            takeover_mode_from_segment_id(takeover_segment_id(AgentOwnershipMode::Private)),
            Some(AgentOwnershipMode::Private)
        );
        assert_eq!(takeover_mode_from_segment_id("unknown"), None);

        // F20 语义校验：Merge 必须为「合并接管」，严禁回退为「只读监控」
        assert_eq!(
            takeover_mode_label(AgentOwnershipMode::FullTakeover),
            "完全接管"
        );
        assert_eq!(takeover_mode_label(AgentOwnershipMode::Merge), "合并接管");
        assert_eq!(takeover_mode_label(AgentOwnershipMode::Private), "不接管");

        assert_eq!(tool_load_mode_label(LoadMode::Static), "常驻");
        assert_eq!(tool_load_mode_label(LoadMode::Dynamic), "按需");

        assert_eq!(format_context_tokens(128_000), "128K");
        assert_eq!(format_context_tokens(200_000), "200K");
        assert_eq!(format_context_tokens(524_288), "512K");
        assert_eq!(format_context_tokens(1_000_000), "1M");

        let base = ModelPolicyDto::default();
        let capped = apply_agent_context_cap(&base, "claude", Some(200_000));
        assert_eq!(
            capped.per_agent_max_context_tokens.get("claude"),
            Some(&200_000)
        );
        let cleared_cap = apply_agent_context_cap(&capped, "claude", None);
        assert!(
            !cleared_cap
                .per_agent_max_context_tokens
                .contains_key("claude")
        );

        let reasoned = apply_agent_reasoning_effort(&base, "claude", Some("high"));
        assert_eq!(
            reasoned.reasoning_effort_for_agent(Some("claude")),
            Some("high")
        );
        let cleared_effort = apply_agent_reasoning_effort(&reasoned, "claude", None);
        assert_eq!(
            cleared_effort.reasoning_effort_for_agent(Some("claude")),
            None
        );

        // 4 分类筛选互斥完备：All == Mcp + Search + Skills
        let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        let all = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::All, "");
        let mcp = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::Mcp, "");
        let search = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::Search, "");
        let skills = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::Skills, "");
        assert_eq!(all.len(), mcp.len() + search.len() + skills.len());
        assert!(!mcp.is_empty());
        assert!(!search.is_empty());
        assert!(!skills.is_empty());
        assert!(search.iter().any(|r| r.assignment.id == "web_search"));
        assert!(!mcp.iter().any(|r| r.assignment.id == "web_search"));

        let matched = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::All, "github");
        assert!(matched.iter().any(|r| r.assignment.id == "github"));
        let empty = filter_tool_rows(
            model.matrix_rows(),
            ToolCategoryFilter::All,
            "no-such-tool-xyz",
        );
        assert!(empty.is_empty());

        let models = available_models_for_agent(&model);
        assert!(models.iter().any(|m| m == "claude-opus-4-6"));
        assert!(models.iter().any(|m| m == "gpt-5.4"));
    }

    #[gpui_kit::test]
    async fn workbench_renders_normal_toggles_tool_jumps_to_models_and_applies_diff(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_workbench_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
        let (handle, view) = cx
            .update(|cx| {
                let store_for_win = store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| WorkbenchView::new(store_for_win, window, cx)),
                )
            })
            .await
            .expect("open workbench window at 960x640");

        let initial_order: Vec<String> = cx.read_entity(&store, |s, _| {
            s.model()
                .agents()
                .iter()
                .map(|a| a.plugin_id.clone())
                .collect()
        });
        assert_eq!(initial_order.len(), 6);

        let initial_pending = cx.read_entity(&store, |s, _| s.model().pending_write_count());

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            // 验证侧栏宽度 256px、底栏存在、单行 52px 路由条不换行且无水平溢出
            let sidebar_bounds = window.find("workbench-sidebar").bounds();
            let detail_bounds = window.find("workbench-detail").bounds();
            let routing_bounds = window.find("workbench-routing-row").bounds();
            assert!((f32::from(sidebar_bounds.size.width) - 256.0).abs() < 1.0);
            assert!(detail_bounds.size.width > px(600.0));
            assert!(detail_bounds.right() <= px(960.5));
            assert!((f32::from(routing_bounds.size.height) - 52.0).abs() < 1.5);
            assert!(window.try_find("workbench-sidebar-footer").is_some());
            assert!(window.try_find("workbench-priv-foot").is_some());
            // 默认收起按 Agent 策略面板（消除 4-Bar 臃肿）
            assert!(window.try_find("workbench-policy-panel").is_none());

            // 展开策略面板后再收起
            window.click("wb-policy-toggle-slot", cx);
            window.render_frame(cx);
            assert!(window.try_find("workbench-policy-panel").is_some());
            window.click("wb-policy-toggle-slot", cx);
            window.render_frame(cx);
            assert!(window.try_find("workbench-policy-panel").is_none());

            // 交互式模型选择器：打开并切换默认模型
            window.click("wb-model-picker-trigger", cx);
            window.render_frame(cx);
            assert!(window.try_find("wb-model-picker-panel").is_some());
            window.click("wb-model-option:gpt-5.4", cx);
            window.render_frame(cx);
            assert!(window.try_find("wb-model-picker-panel").is_none());

            // 键盘 ↑ / ↓ 切换侧栏 Agent（不重排列表）
            let moved_down = view.update(cx, |v, cx| v.move_agent_selection(1, cx));
            assert!(moved_down.is_some());
            let moved_up = view.update(cx, |v, cx| v.move_agent_selection(-1, cx));
            assert!(moved_up.is_some());

            // 切换到 Pi 并在工作台勾选未分配的 github（MCP），验证待写入计数 +1 且侧栏顺序不变
            window.click("wb-agent-row:agent-pi", cx);
            window.render_frame(cx);
            assert_eq!(
                store.read(cx).model().selected_agent_id.as_deref(),
                Some("pi")
            );

            window.click("wb-tool-cell:pi:mcp:github", cx);
            window.render_frame(cx);

            let after_toggle_pending = store.read(cx).model().pending_write_count();
            assert_eq!(after_toggle_pending, initial_pending + 1);

            // 双向同步到能力页 AgentStrip
            let github_row = store
                .read(cx)
                .model()
                .find_matrix_row_by_id("github")
                .expect("github row exists")
                .clone();
            let pi_chip = store
                .read(cx)
                .model()
                .capability_agent_chips(&github_row)
                .into_iter()
                .find(|c| c.id.as_ref() == "pi")
                .expect("pi chip exists");
            assert_eq!(pi_chip.state, AgentChipState::PendingWrite);

            // 侧栏 Agent 顺序保持稳定（Fixed Position Rule）
            let order_after_toggle: Vec<String> = store
                .read(cx)
                .model()
                .agents()
                .iter()
                .map(|a| a.plugin_id.clone())
                .collect();
            assert_eq!(order_after_toggle, initial_order);

            // 点击工作台「预览 Diff」按钮打开 Sync Proof Sheet，并确认写入落盘
            window.click("wb-preview-diff-slot", cx);
            window.render_frame(cx);
            assert!(store.read(cx).model().sync_diff_modal.is_some());
            assert!(window.try_find("sync-diff-modal").is_some());

            window.click((ElementId::from("sync-diff-modal"), "apply-slot"), cx);
            window.render_frame(cx);
            assert!(store.read(cx).model().sync_diff_modal.is_none());
            assert_eq!(store.read(cx).model().agent_pending_count("pi"), 0);

            // 重新打开 Sync Proof Sheet 并从其底栏点击「还原接入前快照」恢复 Pi 待写入状态
            window.click("wb-preview-diff-slot", cx);
            window.render_frame(cx);
            window.click((ElementId::from("sync-diff-modal"), "rollback-slot"), cx);
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().agent_pending_count("pi"), 1);

            // 切换到 Zed，确认不支持的 Skills 格子点击不产生误变更
            window.click("wb-agent-row:agent-zed", cx);
            window.render_frame(cx);
            let zed_pending_before = store.read(cx).model().agent_pending_count("zed");
            window.click("wb-tool-cell:zed:skills:rust-review", cx);
            window.render_frame(cx);
            assert_eq!(
                store.read(cx).model().agent_pending_count("zed"),
                zed_pending_before
            );

            // 切换到 Claude 并点击路由条上的密钥池计量竖条 -> 跳转模型页并打开对应抽屉
            window.click("wb-agent-row:agent-claude", cx);
            window.render_frame(cx);
            window.click("wb-pool-meter:anthropic", cx);
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some("anthropic")
            );

            // 验证筛选空态与“清除筛选”出路
            store.update(cx, |s, cx| s.set_active_tab(NavTab::Workbench, cx));
            view.update(cx, |v, cx| {
                v.filter_input.update(cx, |input, cx| {
                    input.set_value("nonexistent-xyz", window, cx)
                });
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("workbench-tools-empty").is_some());
            window.click("wb-clear-filter-slot", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).filter_query(cx), "");
            assert!(window.try_find("workbench-tools-empty").is_none());

            // 切换到未接管的 Dsh 应渲染清晰的未接管状态与接管按钮，
            // 且 Diff 操作按钮位置在有无 last_snapshot 之间严格保持不变（Fixed Position Rule）
            let diff_pos_with_snapshot = window.find("wb-preview-diff-slot").bounds().origin;
            window.click("wb-agent-row:agent-dsh", cx);
            window.render_frame(cx);
            assert!(window.try_find("workbench-unmanaged-state").is_some());
            let diff_pos_without_snapshot = window.find("wb-preview-diff-slot").bounds().origin;
            assert_eq!(
                diff_pos_with_snapshot, diff_pos_without_snapshot,
                "预览 Diff 按钮位置在切换有无快照的 Agent 时不得漂移"
            );

            // 验证 ModelPolicyDto 按 Agent 保存后立即更新仓库并重绘无误
            store.update(cx, |s, cx| {
                let next =
                    apply_agent_context_cap(s.model().model_policy(), "claude", Some(400_000));
                let next = apply_agent_reasoning_effort(&next, "claude", Some("xhigh"));
                s.save_model_policy(next, cx);
            });
            window.click("wb-agent-row:agent-claude", cx);
            window.render_frame(cx);
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .model_policy()
                    .effective_context_cap(Some("claude")),
                Some(400_000)
            );
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .model_policy()
                    .reasoning_effort_for_agent(Some("claude")),
                Some("xhigh")
            );
        })
        .expect("run workbench interaction flow");
    }

    #[gpui_kit::test]
    async fn workbench_renders_worst_case_and_empty_datasets_at_960x640_without_overflow(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Dark, cx);
        });

        // 1. WorstCase 数据集（120+ 字符名称、200+ 工具、极值数字）在 960x640 暗色模式下路由条单行不换行且无溢出
        let worst_store =
            cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Workbench, cx));
        let (worst_handle, _worst_view) = cx
            .update(|cx| {
                let s = worst_store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| WorkbenchView::new(s, window, cx)),
                )
            })
            .await
            .expect("open worst-case workbench window");

        cx.update_window(worst_handle, |_, window, cx| {
            window.render_frame(cx);
            let page_bounds = window.find("workbench-page").bounds();
            let detail_bounds = window.find("workbench-detail").bounds();
            let routing_bounds = window.find("workbench-routing-row").bounds();
            assert!(page_bounds.size.width <= px(960.5));
            assert!(detail_bounds.right() <= px(960.5));
            assert!(
                (f32::from(routing_bounds.size.height) - 52.0).abs() < 1.5,
                "WorstCase 960x640 下路由条不得折行增高，实测高: {:?}",
                routing_bounds.size.height
            );

            // WorstCase 下打开 Sync Proof Sheet 也应稳定适配 960x640（468px 右侧滑出）
            window.click("wb-preview-diff-slot", cx);
            window.render_frame(cx);
            let sheet_bounds = window.find("sync-diff-modal").bounds();
            assert!((f32::from(sheet_bounds.size.width) - 468.0).abs() < 1.5);
            assert!(sheet_bounds.size.height <= px(640.5));
        })
        .expect("verify worst-case layout");

        // 2. Empty 空数据集应清晰展示空态且无崩溃
        let empty_store = cx
            .new(|cx| DesktopStore::from_demo_dataset(DemoDataset::empty(), NavTab::Workbench, cx));
        let (empty_handle, _empty_view) = cx
            .update(|cx| {
                let s = empty_store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| WorkbenchView::new(s, window, cx)),
                )
            })
            .await
            .expect("open empty workbench window");

        cx.update_window(empty_handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("workbench-sidebar").is_some());
        })
        .expect("verify empty workbench layout");
    }
}
