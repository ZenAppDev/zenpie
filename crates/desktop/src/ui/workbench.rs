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
//!     固定 `110px` 备援池槽位（无备援显示 `"无备援"`）+ 紧凑 `策略` 悬浮 `base::Popover`；
//!   - 工具勾选框网格：4 档无数字噪声分类页签（`全部` / `MCP` / `联网搜索` / `Skills`）+ 紧凑 `152px` `FilterInput` +
//!     基于 `uniform_list` 虚拟化的 2 列 `48px` `CheckboxGridCell`（附 `Scrollbar::vertical` 与 `> 12px` 滚动收起 Hero 信号）+
//!     底部无框安静 `保留本机` 行（横向可滚 + `ScrollEdgeFade`）；
//! - 零 `DesktopModel::clone()`，严禁 `unsafe`、`.unwrap()` 与裸 hex/rgb 字面量。

use std::cell::Cell;
use std::fmt;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::{
    ElementExt as _, POPUP_PRIORITY, Popover as BasePopover, Presence, Transition,
};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, Bounds, BoxShadow, ClipboardItem, Context, Entity,
    EventEmitter, FocusHandle, Focusable, Hsla, InteractiveElement as _, IntoElement, KeyBinding,
    KeyDownEvent, ParentElement as _, Pixels, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, TestSupportExt as _,
    UniformListScrollHandle, Window, actions, deferred, div, point, px, size, svg, uniform_list,
};
use zenpie_api::{LoadMode, ModelPolicyDto, PoolStatus};

use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::demo::{AssignmentSyncState, DemoAgent};
use crate::icons::{ZENPIE_MARK_ICON, agent_icon_path, provider_icon_path, tool_icon_path};
use crate::matrix::{Capability, MatrixRow, SEARCH_TOOLS};
use crate::orrery::math::NodeStatus;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    CheckboxGridCell, DetailDrawer, FilterInput, KeySegmentState, MeterSegments,
    OverflowTooltipText, POPOVER_SLIDE_OFFSET_PX, ScrollEdgeFade, SegmentItem, SegmentedUnderline,
    ZpButton, ZpButtonVariant, compact_latency_ms, crisp_exit_easing, opacity_leads_motion,
    smart_truncate_path, smooth_hover_progress, smooth_lerp_hsla, strip_model_display_noise,
    use_smooth_hover,
};
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopModel, DesktopStore};
use crate::ui::sync_modal::SyncDiffModal;

const WORKBENCH_KEY_CONTEXT: &str = "ZenPieWorkbench";

/// 路由条小号计量竖条最大展示段数，防止极限 16 把密钥在 112px 固定槽内挤断右侧计数。
const MAX_ROUTING_METER_SEGMENTS: usize = 8;

/// 工具网格向下滚动超过该阈值时自动请求收起展开态天体仪 Hero。
const HERO_COLLAPSE_SCROLL_THRESHOLD_PX: f32 = 12.0;

/// 悬浮模型选择器估算总高度（38px 搜索栏 + 224px 列表体 + 12px 间距余量），用于上下自动翻转。
const MODEL_PICKER_FLIP_HEIGHT_PX: f32 = 274.0;

/// 悬浮策略面板估算总高度，用于上下自动翻转。
const POLICY_POPOVER_FLIP_HEIGHT_PX: f32 = 120.0;

/// 模型选择器单行高度 + 间距（34px + 2px），用于键盘导航跟随滚动。
const MODEL_PICKER_ROW_PITCH_PX: f32 = 36.0;

/// 模型选择器右侧滚动可视区高度（224px - 8px 上下内边距，匹配 `4px` 同心内边距）。
const MODEL_PICKER_VIEWPORT_PX: f32 = 216.0;

actions!(
    zenpie_workbench,
    [SelectPrevAgent, SelectNextAgent, DismissWorkbenchOverlay]
);

/// 注册工作台键盘导航快捷键（`↑` / `↓` 切换 Agent 或移动模型选择器高亮，`Esc` 收起悬浮浮层或全局规则抽屉）。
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

/// 按透明度缩放浮层投影，避免淡入/淡出过渡期投影穿透半透明底面形成暗块。
#[inline]
fn scale_shadows(shadows: &[BoxShadow], strength: f32) -> Vec<BoxShadow> {
    let factor = strength.clamp(0.0, 1.0);
    shadows
        .iter()
        .cloned()
        .map(|mut s| {
            s.color.a *= factor;
            s
        })
        .collect()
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

/// 统一「跟随全局」默认项展示文案：存在全局默认值时显示 `全局默认（{value}）`，否则显示 `跟随全局`。
pub fn format_global_default_label(default_value: Option<&str>) -> String {
    match default_value.map(str::trim).filter(|s| !s.is_empty()) {
        Some(value) => format!("全局默认（{value}）"),
        None => "跟随全局".to_string(),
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

fn filter_tool_row_indices(
    rows: &[MatrixRow],
    category: ToolCategoryFilter,
    query: &str,
) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    rows.iter()
        .enumerate()
        .filter_map(|(ix, row)| {
            if !category.matches_row(row) {
                return None;
            }
            if needle.is_empty()
                || row.assignment.id.to_lowercase().contains(&needle)
                || row.assignment.label.to_lowercase().contains(&needle)
            {
                Some(ix)
            } else {
                None
            }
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

/// 悬浮模型选择器单条候选模型视图数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPickerOption {
    /// 原始模型 ID（写回路由策略时的精确值）。
    pub slug: String,
    /// 归属主供应商 / 密钥池标识（用于左侧快筛轨过滤与单色图标）。
    pub provider_id: String,
    /// 供应商可读名称（用于关键词检索与提示）。
    pub provider_label: String,
    /// 真实测活 / 追踪首字延迟（毫秒，绝不臆造假延迟）。
    pub latency_ms: Option<u32>,
}

/// 模型选择器左侧供应商图标快筛轨条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPickerProviderItem {
    /// 供应商 / 密钥池标识。
    pub id: String,
    /// 悬停展示名。
    pub label: String,
}

fn infer_provider_id_for_model(model: &DesktopModel, slug: &str) -> String {
    let pools = model.pools_for_model(slug);
    if let Some(pool) = pools.first() {
        return pool.clone();
    }
    for entry in &model.provider_models().providers {
        if entry.models.iter().any(|m| m.id == slug) {
            if !entry.pool.trim().is_empty() {
                return entry.pool.clone();
            }
            if !entry.provider_id.trim().is_empty() {
                return entry.provider_id.clone();
            }
        }
    }
    if let Some((prefix, rest)) = slug.split_once('/')
        && !prefix.trim().is_empty()
        && !rest.trim().is_empty()
    {
        return prefix.trim().to_ascii_lowercase();
    }
    let lower = slug.to_ascii_lowercase();
    if lower.contains("claude") || lower.contains("anthropic") {
        "anthropic".to_string()
    } else if lower.contains("gpt") || lower.starts_with("o1") || lower.starts_with("o3") {
        "openai".to_string()
    } else if lower.contains("deepseek") {
        "deepseek".to_string()
    } else if lower.contains("gemini") || lower.contains("google") {
        "google".to_string()
    } else if lower.contains("minimax") {
        "minimax".to_string()
    } else if lower.contains("qwen") {
        "qwen".to_string()
    } else if lower.contains("kimi") || lower.contains("moonshot") {
        "kimi".to_string()
    } else if lower.contains("glm") || lower.contains("zhipu") {
        "zhipu".to_string()
    } else if lower.contains("zenmux") {
        "zenmux".to_string()
    } else {
        "other".to_string()
    }
}

/// 提取某模型或主密钥池的真实首字延迟（毫秒，严格遵循 Real Event Rule：无真实数据时返回 `None`）。
pub fn model_picker_latency_ms(model: &DesktopModel, slug: &str, provider_id: &str) -> Option<u32> {
    // 1. 优先命中同模型的最新真实推理 TTFT
    let model_trace_ttft = model
        .trace_rows()
        .iter()
        .filter(|row| {
            row.kind == "inference"
                && row.ttft_ms.is_some_and(|v| v > 0)
                && (row.actual_model.as_deref() == Some(slug) || row.target == slug)
        })
        .max_by_key(|row| row.started_at_ms)
        .and_then(|row| row.ttft_ms);
    if let Some(ms) = model_trace_ttft {
        return Some(u32::try_from(ms).unwrap_or(u32::MAX));
    }

    // 2. 其次命中所属密钥池的真实追踪平均 TTFT
    let pool_lower = provider_id.to_ascii_lowercase();
    let mut trace_sum = 0u64;
    let mut trace_cnt = 0u64;
    for row in model.trace_rows() {
        if row.kind != "inference" {
            continue;
        }
        let prov_lower = row.provider.to_ascii_lowercase();
        let matches = !prov_lower.is_empty()
            && (prov_lower == pool_lower
                || pool_lower.starts_with(&prov_lower)
                || prov_lower.starts_with(&pool_lower));
        if matches && let Some(ttft) = row.ttft_ms.filter(|&v| v > 0) {
            trace_sum = trace_sum.saturating_add(ttft);
            trace_cnt += 1;
        }
    }
    if let Some(avg) = trace_sum
        .saturating_add(trace_cnt / 2)
        .checked_div(trace_cnt)
    {
        return Some(u32::try_from(avg).unwrap_or(u32::MAX));
    }

    // 3. 所属密钥池中健康启用密钥的平均测活延迟
    if let Some(pool) = model.find_pool(provider_id) {
        let mut key_sum = 0u64;
        let mut key_cnt = 0u64;
        for key in &pool.keys {
            if let Some(meta) = model.key_meta(&pool.plugin, &pool.pool, key.id)
                && !meta.disabled
                && let Some(ms) = meta.latency_ms.filter(|&v| v > 0)
            {
                key_sum = key_sum.saturating_add(ms);
                key_cnt += 1;
            }
        }
        if let Some(avg) = key_sum.saturating_add(key_cnt / 2).checked_div(key_cnt) {
            return Some(u32::try_from(avg).unwrap_or(u32::MAX));
        }
    }

    // 4. 供应商模型目录拉取延迟
    if let Some(entry) = model
        .provider_models()
        .providers
        .iter()
        .find(|e| e.pool == provider_id || e.provider_id == provider_id)
        && entry.latency_ms > 0
    {
        return Some(u32::try_from(entry.latency_ms).unwrap_or(u32::MAX));
    }

    // 5. 供应商配额探测延迟
    if let Some(entry) = model
        .provider_quotas()
        .entries
        .iter()
        .find(|e| e.provider_id == provider_id)
        && entry.latency_ms > 0
    {
        return Some(u32::try_from(entry.latency_ms).unwrap_or(u32::MAX));
    }

    None
}

/// 构建悬浮模型选择器全部候选模型（含供应商归属与真实延迟）。
pub fn available_model_options(model: &DesktopModel) -> Vec<ModelPickerOption> {
    available_models_for_agent(model)
        .into_iter()
        .map(|slug| {
            let provider_id = infer_provider_id_for_model(model, &slug);
            let provider_label = model.pool_label(&provider_id);
            let latency_ms = model_picker_latency_ms(model, &slug, &provider_id);
            ModelPickerOption {
                slug,
                provider_id,
                provider_label,
                latency_ms,
            }
        })
        .collect()
}

/// 派生悬浮模型选择器左侧 `42px` 供应商快筛轨列表（按密钥池顺序去重）。
pub fn model_picker_providers(
    model: &DesktopModel,
    options: &[ModelPickerOption],
) -> Vec<ModelPickerProviderItem> {
    let mut providers: Vec<ModelPickerProviderItem> = Vec::new();
    let mut push_provider = |id: &str| {
        if id.is_empty() || providers.iter().any(|p| p.id == id) {
            return;
        }
        if !options.iter().any(|opt| opt.provider_id == id) {
            return;
        }
        providers.push(ModelPickerProviderItem {
            id: id.to_string(),
            label: model.pool_label(id),
        });
    };

    for pool in model.keypools() {
        push_provider(&pool.pool);
    }
    for opt in options {
        push_provider(&opt.provider_id);
    }
    providers
}

/// 按供应商快筛轨与搜索词过滤候选模型（保持原有顺序，绝不重排）。
pub fn filter_model_options(
    options: &[ModelPickerOption],
    provider_filter: Option<&str>,
    query: &str,
) -> Vec<ModelPickerOption> {
    let needle = query.trim().to_ascii_lowercase();
    options
        .iter()
        .filter(|opt| {
            if let Some(pid) = provider_filter
                && opt.provider_id != pid
            {
                return false;
            }
            if needle.is_empty() {
                return true;
            }
            opt.slug.to_ascii_lowercase().contains(&needle)
                || opt.provider_id.to_ascii_lowercase().contains(&needle)
                || opt.provider_label.to_ascii_lowercase().contains(&needle)
        })
        .cloned()
        .collect()
}

/// 计算工具格行尾的真实元信息（Skills 为 `"Skill"`，MCP 优先取测活或近期真实调用延迟并压缩展示）。
pub fn tool_trailing_meta(model: &DesktopModel, row: &MatrixRow) -> Option<String> {
    match row.capability {
        Capability::Skills => Some("Skill".to_string()),
        Capability::Mcp => {
            if let Some(res) = model.mcp_test_result(&row.assignment.id)
                && res.ok
            {
                return Some(compact_latency_ms(
                    u32::try_from(res.latency_ms).unwrap_or(u32::MAX),
                ));
            }
            model
                .trace_rows()
                .iter()
                .rev()
                .find(|t| t.kind == "mcp" && t.target == row.assignment.id && t.total_ms > 0)
                .map(|t| compact_latency_ms(u32::try_from(t.total_ms).unwrap_or(u32::MAX)))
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

// ============================================================================
// 零 DesktopModel::clone() 的轻量渲染切片
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidebarDotKind {
    None,
    Live,
    Warn,
    Err,
}

#[derive(Debug, Clone)]
struct SidebarAgentRowData {
    agent_id: String,
    plugin_id: String,
    name: String,
    is_selected: bool,
    is_managed: bool,
    model_display: String,
    model_full: String,
    dot_kind: SidebarDotKind,
    status_tooltip: Option<SharedString>,
}

#[derive(Debug, Clone)]
struct DetailHeaderData {
    agent_id: String,
    plugin_id: String,
    name: String,
    is_managed: bool,
    active: bool,
    mode: AgentOwnershipMode,
    config_path: Option<String>,
    has_pending: bool,
    is_unsync_action: bool,
}

#[derive(Debug, Clone)]
struct PrimaryPoolData {
    pool_id: String,
    segments: Vec<KeySegmentState>,
    avail: usize,
    total: usize,
    tone: NodeStatus,
    tooltip: SharedString,
}

#[derive(Debug, Clone)]
struct FallbackPoolData {
    pool_id: String,
    display: String,
    tooltip: SharedString,
}

#[derive(Debug, Clone)]
struct RoutingStripData {
    has_active_model: bool,
    active_model_display: String,
    active_model_full: String,
    model_icon_source: String,
    primary_pool: Option<PrimaryPoolData>,
    fallback_pool: Option<FallbackPoolData>,
    has_policy_override: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PickerEntry {
    InheritDefault { label: String },
    Model(ModelPickerOption),
}

#[derive(Debug, Clone)]
struct ModelPickerData {
    plugin_id: String,
    current_override: Option<String>,
    providers: Vec<ModelPickerProviderItem>,
    entries: Vec<PickerEntry>,
    provider_filter_active: bool,
}

#[derive(Debug, Clone)]
struct PolicyPanelData {
    agent_id: String,
    cap_items: Vec<SegmentItem>,
    active_cap_id: SharedString,
    effort_items: Vec<SegmentItem>,
    active_effort_id: SharedString,
}

#[derive(Debug, Clone)]
struct GlobalRulesDrawerData {
    path_str: String,
    exists: bool,
    bytes: usize,
}

struct SelectedAgentSnapshot {
    header: DetailHeaderData,
    routing: RoutingStripData,
    model_picker: Option<ModelPickerData>,
    policy_panel: Option<PolicyPanelData>,
    assigned_count: usize,
    eligible_count: usize,
    filtered_tool_indices: Rc<Vec<usize>>,
    preserved_items: Vec<String>,
}

struct WorkbenchRenderSnapshot {
    is_demo: bool,
    sidebar_rows: Vec<SidebarAgentRowData>,
    selected: Option<SelectedAgentSnapshot>,
    global_rules: Option<GlobalRulesDrawerData>,
}

fn build_picker_entries(
    default_route: Option<&str>,
    filtered_models: Vec<ModelPickerOption>,
    provider_filter: Option<&str>,
    query: &str,
) -> Vec<PickerEntry> {
    let mut entries = Vec::with_capacity(filtered_models.len() + 1);
    let needle = query.trim().to_ascii_lowercase();
    let show_inherit = provider_filter.is_none()
        && (needle.is_empty()
            || "全局默认".contains(&needle)
            || "跟随全局".contains(&needle)
            || "default".contains(&needle)
            || default_route.is_some_and(|r| r.to_ascii_lowercase().contains(&needle)));
    if show_inherit {
        entries.push(PickerEntry::InheritDefault {
            label: format_global_default_label(default_route),
        });
    }
    for opt in filtered_models {
        entries.push(PickerEntry::Model(opt));
    }
    entries
}

impl WorkbenchRenderSnapshot {
    #[allow(
        clippy::too_many_arguments,
        reason = "单次借用 DesktopModel 提取工作台全部视图切片，彻底消除 DesktopModel::clone()"
    )]
    fn from_model(
        model: &DesktopModel,
        tool_category: ToolCategoryFilter,
        filter_query: &str,
        model_picker_open: bool,
        model_picker_provider: Option<&str>,
        model_picker_query: &str,
        policy_panel_open: bool,
        rules_panel_visible: bool,
    ) -> Self {
        let is_demo = model.is_demo();
        let selected_id = model.selected_agent_id.as_deref();
        let default_route = model.router_config().default_route.as_deref();

        let sidebar_rows: Vec<SidebarAgentRowData> = model
            .agents()
            .iter()
            .map(|agent| {
                let is_selected = selected_id == Some(agent.agent_id.as_str());
                let is_managed = agent.is_managed();
                let pending_count = model.agent_pending_count(&agent.agent_id);
                let has_pending = is_managed && (pending_count > 0 || agent.pending_sync);
                let pool_health = if is_managed {
                    agent_pool_health(model, agent)
                } else {
                    NodeStatus::Neutral
                };
                let tps = if is_managed {
                    model.agent_tps(&agent.agent_id)
                } else {
                    0.0
                };
                let is_live = is_managed && tps > 0.0;
                let primary_pool_id = if is_managed {
                    active_pools_for_agent(model, agent)
                        .first()
                        .map(|p| p.pool.as_str())
                } else {
                    None
                };

                let (model_display, model_full) = if is_managed {
                    match agent.policy.default_model.as_deref().or(default_route) {
                        Some(raw) => (
                            strip_model_display_noise(raw, primary_pool_id),
                            raw.to_string(),
                        ),
                        None => ("—".to_string(), "—".to_string()),
                    }
                } else {
                    ("—".to_string(), "—".to_string())
                };

                let (dot_kind, status_tooltip) = if !is_managed {
                    let tip = if !agent.active {
                        SharedString::from("插件未启用")
                    } else {
                        SharedString::from("不接管模式")
                    };
                    (SidebarDotKind::None, Some(tip))
                } else if pool_health == NodeStatus::Err {
                    (
                        SidebarDotKind::Err,
                        Some(SharedString::from("关联密钥池异常")),
                    )
                } else if has_pending {
                    let tip = if pending_count > 0 {
                        SharedString::from(format!("有 {pending_count} 项待写入变更"))
                    } else {
                        SharedString::from("存在待写入配置变更")
                    };
                    (SidebarDotKind::Warn, Some(tip))
                } else if pool_health == NodeStatus::Warn {
                    (
                        SidebarDotKind::Warn,
                        Some(SharedString::from("关联密钥池限流（429）或配额偏低")),
                    )
                } else if is_live {
                    let ttft_suffix = model
                        .agent_ttft_ms(&agent.agent_id)
                        .map(|ms| format!(" · TTFT {}", compact_latency_ms(ms)))
                        .unwrap_or_default();
                    (
                        SidebarDotKind::Live,
                        Some(SharedString::from(format!(
                            "运行中 {:.0}tok/s{ttft_suffix}",
                            tps
                        ))),
                    )
                } else {
                    (SidebarDotKind::None, None)
                };

                SidebarAgentRowData {
                    agent_id: agent.agent_id.clone(),
                    plugin_id: agent.plugin_id.clone(),
                    name: agent.name.clone(),
                    is_selected,
                    is_managed,
                    model_display,
                    model_full,
                    dot_kind,
                    status_tooltip,
                }
            })
            .collect();

        let selected = model.selected_agent().map(|agent| {
            let pending_count = model.agent_pending_count(&agent.agent_id);
            let has_pending = agent.is_managed() && (pending_count > 0 || agent.pending_sync);
            let is_unsync_action =
                agent.policy.mode == AgentOwnershipMode::Private && agent.last_snapshot.is_some();

            let header = DetailHeaderData {
                agent_id: agent.agent_id.clone(),
                plugin_id: agent.plugin_id.clone(),
                name: agent.name.clone(),
                is_managed: agent.is_managed(),
                active: agent.active,
                mode: agent.policy.mode,
                config_path: agent.config_path.clone(),
                has_pending,
                is_unsync_action,
            };

            let active_model = agent.policy.default_model.as_deref().or(default_route);
            let pools = active_pools_for_agent(model, agent);
            let primary_pool_ref = pools.first().copied();
            let fallback_pools = if pools.len() > 1 { &pools[1..] } else { &[] };

            let model_icon_source = primary_pool_ref
                .map(|p| p.pool.as_str())
                .or(active_model)
                .unwrap_or("provider")
                .to_string();
            let (active_model_display, active_model_full) = match active_model {
                Some(raw) => (
                    strip_model_display_noise(raw, primary_pool_ref.map(|p| p.pool.as_str())),
                    raw.to_string(),
                ),
                None => ("未指定路由".to_string(), "未指定路由".to_string()),
            };

            let primary_pool = primary_pool_ref.map(|pool| {
                let pool_label = model.pool_label(&pool.pool);
                let segments: Vec<KeySegmentState> = model
                    .pool_meter_segments(pool)
                    .into_iter()
                    .take(MAX_ROUTING_METER_SEGMENTS)
                    .collect();
                let (avail, total) = model.pool_available_key_counts(pool);
                let tone = model.pool_status_tone(pool);
                let status_note = match tone {
                    NodeStatus::Err => "（异常）",
                    NodeStatus::Warn => "（限流或配额偏低）",
                    NodeStatus::Neutral | NodeStatus::Live => "",
                };
                PrimaryPoolData {
                    pool_id: pool.pool.clone(),
                    segments,
                    avail,
                    total,
                    tone,
                    tooltip: SharedString::from(format!(
                        "{pool_label} 密钥池 {avail}/{total}{status_note}，点击前往模型页"
                    )),
                }
            });

            let fallback_pool = fallback_pools.first().copied().map(|fb| {
                let fb_label = model.pool_label(&fb.pool);
                let extra_count = fallback_pools.len().saturating_sub(1);
                let display = if extra_count > 0 {
                    format!("{fb_label} +{extra_count}")
                } else {
                    fb_label.clone()
                };
                FallbackPoolData {
                    pool_id: fb.pool.clone(),
                    display,
                    tooltip: SharedString::from(format!("在模型页查看备援池 {fb_label}")),
                }
            });

            let model_policy = model.model_policy();
            let has_policy_override = model_policy
                .per_agent_max_context_tokens
                .contains_key(&agent.agent_id)
                || model_policy
                    .per_agent_reasoning_effort
                    .contains_key(&agent.agent_id);

            let routing = RoutingStripData {
                has_active_model: active_model.is_some(),
                active_model_display,
                active_model_full,
                model_icon_source,
                primary_pool,
                fallback_pool,
                has_policy_override,
            };

            let model_picker = if model_picker_open {
                let all_options = available_model_options(model);
                let providers = model_picker_providers(model, &all_options);
                let effective_provider =
                    model_picker_provider.filter(|pid| providers.iter().any(|p| p.id == *pid));
                let filtered_models =
                    filter_model_options(&all_options, effective_provider, model_picker_query);
                let entries = build_picker_entries(
                    default_route,
                    filtered_models,
                    effective_provider,
                    model_picker_query,
                );
                Some(ModelPickerData {
                    plugin_id: agent.plugin_id.clone(),
                    current_override: agent.policy.default_model.clone(),
                    providers,
                    entries,
                    provider_filter_active: effective_provider.is_some(),
                })
            } else {
                None
            };

            let policy_panel = if policy_panel_open {
                let current_cap = model_policy
                    .per_agent_max_context_tokens
                    .get(&agent.agent_id)
                    .copied();
                let active_cap_id: SharedString = match current_cap {
                    None => SharedString::from("inherit"),
                    Some(v) => SharedString::from(v.to_string()),
                };
                let global_cap_str = model_policy
                    .global_max_context_tokens
                    .map(format_context_tokens);
                let mut cap_items: Vec<SegmentItem> = CONTEXT_CAP_PRESETS
                    .iter()
                    .map(|(id, label, _)| {
                        let text = if *id == "inherit" {
                            format_global_default_label(global_cap_str.as_deref())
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

                Some(PolicyPanelData {
                    agent_id: agent.agent_id.clone(),
                    cap_items,
                    active_cap_id,
                    effort_items,
                    active_effort_id,
                })
            } else {
                None
            };

            let all_rows = model.matrix_rows();
            let filtered_indices = filter_tool_row_indices(all_rows, tool_category, filter_query);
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

            let mut preserved_items = agent.private_state.private_mcp_names.clone();
            if let Some(rules_path) = agent.rules_support.global_path.as_deref() {
                preserved_items.push(short_rules_filename(rules_path).to_string());
            }

            SelectedAgentSnapshot {
                header,
                routing,
                model_picker,
                policy_panel,
                assigned_count,
                eligible_count,
                filtered_tool_indices: Rc::new(filtered_indices),
                preserved_items,
            }
        });

        let global_rules = if rules_panel_visible {
            let rules = model.global_rules();
            Some(GlobalRulesDrawerData {
                path_str: rules.path.display().to_string(),
                exists: rules.exists,
                bytes: rules.bytes,
            })
        } else {
            None
        };

        Self {
            is_demo,
            sidebar_rows,
            selected,
            global_rules,
        }
    }
}

struct ToolCellViewData {
    slot_id: SharedString,
    cell_id: SharedString,
    agent_id: String,
    capability: Capability,
    tool_id: String,
    label: String,
    checked: bool,
    pending_sync: bool,
    icon_path: &'static str,
    load_mode: &'static str,
    trailing_meta: Option<String>,
    unsupported_reason: Option<String>,
}

fn build_tool_cell_data(model: &DesktopModel, agent_id: &str, row: &MatrixRow) -> ToolCellViewData {
    let (sync_state, unsupported_reason) = model.assignment_state(agent_id, row);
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
    let slot_id = SharedString::from(format!(
        "wb-tool-cell:{}:{}:{}",
        agent_id,
        row.capability.slot(),
        row.assignment.id
    ));
    let cell_id = SharedString::from(format!(
        "wb-tool:{}:{}:{}",
        agent_id,
        row.capability.slot(),
        row.assignment.id
    ));
    let is_skill = row.capability == Capability::Skills;
    let is_search = is_search_row(row);
    let icon_path = tool_icon_path(&row.assignment.id, is_skill, is_search);

    ToolCellViewData {
        slot_id,
        cell_id,
        agent_id: agent_id.to_string(),
        capability: row.capability,
        tool_id: row.assignment.id.clone(),
        label,
        checked,
        pending_sync,
        icon_path,
        load_mode: tool_load_mode_label(row.assignment.load_mode),
        trailing_meta: tool_trailing_meta(model, row),
        unsupported_reason,
    }
}

fn build_tool_slot(
    data: ToolCellViewData,
    store: &Entity<DesktopStore>,
    weak_view: &gpui_kit::WeakEntity<WorkbenchView>,
    is_demo: bool,
    right_border: Option<Hsla>,
) -> impl IntoElement {
    let mut cell = CheckboxGridCell::new(data.cell_id, data.label, data.checked)
        .icon_path(data.icon_path)
        .load_mode(data.load_mode)
        .pending_sync(data.pending_sync);

    if let Some(meta) = data.trailing_meta {
        cell = cell.trailing_meta(meta);
    }

    if let Some(reason) = data.unsupported_reason {
        cell = cell.unsupported_reason(reason);
    } else {
        let store = store.clone();
        let weak_view = weak_view.clone();
        let agent_id = data.agent_id;
        let capability = data.capability;
        let tool_id = data.tool_id;
        cell = cell.on_toggle(move |_, _, cx| {
            store.update(cx, |s, cx| {
                s.toggle_tool_assignment(&agent_id, capability, &tool_id, cx);
            });
            let _ = weak_view.update(cx, |view, cx| {
                view.emit_tool_toggled(&agent_id, &tool_id, is_demo, cx);
            });
        });
    }

    div()
        .id(data.slot_id)
        .test_support()
        .flex_1()
        .min_w_0()
        .when_some(right_border, |this, color| {
            this.border_r_1().border_color(color)
        })
        .child(cell)
}

// ============================================================================
// WorkbenchView
// ============================================================================

/// ZenPie 桌面端工作台视图（`Entity<WorkbenchView>`）。
pub struct WorkbenchView {
    store: Entity<DesktopStore>,
    filter_input: Entity<InputState>,
    filter_was_focused: bool,
    tool_category: ToolCategoryFilter,
    sidebar_scroll_handle: ScrollHandle,
    tools_scroll_handle: UniformListScrollHandle,
    priv_foot_scroll_handle: ScrollHandle,
    scroll_collapsed_emitted: bool,
    popover_scroll_baseline: Option<(Pixels, Pixels, Pixels)>,
    hovered_agent_id: Option<String>,
    model_picker_open: bool,
    model_picker_search: Entity<InputState>,
    model_picker_provider: Option<String>,
    model_picker_highlighted_ix: usize,
    model_picker_scroll_handle: ScrollHandle,
    model_picker_trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    model_picker_last_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    policy_panel_open: bool,
    policy_trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    policy_last_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    rules_panel_open: bool,
    global_rules_editor: Entity<TextareaState>,
    focus_handle: FocusHandle,
    render_sync_modal: bool,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for WorkbenchView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkbenchView")
            .field("tool_category", &self.tool_category)
            .field("hovered_agent_id", &self.hovered_agent_id)
            .field("model_picker_open", &self.model_picker_open)
            .field("model_picker_provider", &self.model_picker_provider)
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
    /// 创建绑定至 [`DesktopStore`] 的工作台视图，自动订阅仓库更新与筛选/搜索输入变化。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选能力"));
        let model_picker_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索模型或供应商"));
        let initial_rules_content = store.read(cx).model().global_rules().content.clone();
        let global_rules_editor = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .placeholder("在此编辑全局规则（AGENTS.md）…")
                .rows(14);
            if !initial_rules_content.is_empty() {
                state.set_value(initial_rules_content, window, cx);
            }
            state
        });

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
            tools_scroll_handle: UniformListScrollHandle::new(),
            priv_foot_scroll_handle: ScrollHandle::new(),
            scroll_collapsed_emitted: false,
            popover_scroll_baseline: None,
            hovered_agent_id: None,
            model_picker_open: false,
            model_picker_search,
            model_picker_provider: None,
            model_picker_highlighted_ix: 0,
            model_picker_scroll_handle: ScrollHandle::new(),
            model_picker_trigger_bounds: Rc::new(Cell::new(Bounds::default())),
            model_picker_last_bounds: Rc::new(Cell::new(None)),
            policy_panel_open: false,
            policy_trigger_bounds: Rc::new(Cell::new(Bounds::default())),
            policy_last_bounds: Rc::new(Cell::new(None)),
            rules_panel_open: false,
            global_rules_editor,
            focus_handle,
            render_sync_modal: true,
            _subscriptions: vec![
                store_sub,
                filter_obs,
                filter_ev_sub,
                picker_search_obs,
                picker_search_ev,
            ],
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

    fn current_scroll_offsets(&self) -> (Pixels, Pixels, Pixels) {
        let tools_y = self.tools_scroll_handle.0.borrow().base_handle.offset().y;
        let sidebar_y = self.sidebar_scroll_handle.offset().y;
        let priv_x = self.priv_foot_scroll_handle.offset().x;
        (tools_y, sidebar_y, priv_x)
    }

    fn check_scroll_collapse(&mut self, cx: &mut Context<Self>) {
        if (self.model_picker_open || self.policy_panel_open)
            && let Some((base_tools_y, base_sidebar_y, base_priv_x)) = self.popover_scroll_baseline
        {
            let (cur_tools_y, cur_sidebar_y, cur_priv_x) = self.current_scroll_offsets();
            if (cur_tools_y - base_tools_y).abs() > px(2.0)
                || (cur_sidebar_y - base_sidebar_y).abs() > px(2.0)
                || (cur_priv_x - base_priv_x).abs() > px(2.0)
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
            self.rules_panel_open = false;
            self.model_picker_provider = None;
            self.model_picker_search
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.model_picker_scroll_handle
                .set_offset(point(px(0.0), px(0.0)));
            self.model_picker_highlighted_ix = self.initial_model_picker_highlight_ix(cx);
            self.popover_scroll_baseline = Some(self.current_scroll_offsets());
            cx.emit(WorkbenchEvent::RequestCollapseHero);
        } else if !self.policy_panel_open {
            self.popover_scroll_baseline = None;
        }
        cx.notify();
    }

    fn initial_model_picker_highlight_ix(&self, cx: &App) -> usize {
        let model = self.store.read(cx).model();
        let Some(agent) = model.selected_agent() else {
            return 0;
        };
        let Some(override_slug) = agent.policy.default_model.as_deref() else {
            return 0;
        };
        let default_route = model.router_config().default_route.as_deref();
        let options = available_model_options(model);
        let entries = build_picker_entries(default_route, options, None, "");
        entries
            .iter()
            .position(|entry| matches!(entry, PickerEntry::Model(opt) if opt.slug == override_slug))
            .unwrap_or(0)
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
        build_picker_entries(default_route, filtered, effective_provider, &query)
    }

    fn move_model_picker_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.current_picker_entries(cx).len();
        if len == 0 {
            return;
        }
        let current = self.model_picker_highlighted_ix.min(len - 1) as isize;
        let next = (current + delta).rem_euclid(len as isize) as usize;
        self.model_picker_highlighted_ix = next;

        let row_top = (next as f32) * MODEL_PICKER_ROW_PITCH_PX;
        let row_bottom = row_top + MODEL_PICKER_ROW_PITCH_PX;
        let current_scroll = -f32::from(self.model_picker_scroll_handle.offset().y);
        if row_top < current_scroll {
            self.model_picker_scroll_handle
                .set_offset(point(px(0.0), px(-row_top)));
        } else if row_bottom > current_scroll + MODEL_PICKER_VIEWPORT_PX {
            self.model_picker_scroll_handle.set_offset(point(
                px(0.0),
                px(-(row_bottom - MODEL_PICKER_VIEWPORT_PX).max(0.0)),
            ));
        }
        cx.notify();
    }

    fn confirm_model_picker_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = self.current_picker_entries(cx);
        if entries.is_empty() {
            return;
        }
        let ix = self.model_picker_highlighted_ix.min(entries.len() - 1);
        let chosen = match &entries[ix] {
            PickerEntry::InheritDefault { .. } => None,
            PickerEntry::Model(opt) => Some(opt.slug.clone()),
        };
        let plugin_id = self
            .store
            .read(cx)
            .model()
            .selected_agent()
            .map(|a| a.plugin_id.clone());
        if let Some(plugin_id) = plugin_id {
            self.apply_selected_model(&plugin_id, chosen, window, cx);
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
                let mut next = cur.policy.clone();
                next.default_model = next_model;
                s.save_agent_sync_policy(plugin_id, next, cx);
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
            self.rules_panel_open = false;
            self.popover_scroll_baseline = Some(self.current_scroll_offsets());
            cx.emit(WorkbenchEvent::RequestCollapseHero);
        } else if !self.model_picker_open {
            self.popover_scroll_baseline = None;
        }
        cx.notify();
    }

    fn toggle_global_rules_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.rules_panel_open {
            self.close_global_rules_drawer(window, cx);
        } else {
            self.model_picker_open = false;
            self.policy_panel_open = false;
            let content = self.store.read(cx).model().global_rules().content.clone();
            self.global_rules_editor
                .update(cx, |editor, cx| editor.set_value(content, window, cx));
            self.rules_panel_open = true;
            cx.notify();
        }
    }

    fn close_global_rules_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.rules_panel_open {
            return;
        }
        self.rules_panel_open = false;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn save_global_rules_from_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.global_rules_editor.read(cx).value().to_string();
        self.store.update(cx, |s, cx| {
            s.save_global_rules(content, cx);
        });
        self.close_global_rules_drawer(window, cx);
    }

    /// 方向键 `↑` / `↓` 按侧栏固定顺序移动选中的 Agent（绝不重排）。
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

    /// 收起工作台内已展开的模型选择器、按 Agent 策略浮层或全局规则抽屉。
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

    fn render_sidebar(
        &self,
        rows: &[SidebarAgentRowData],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let row_count = rows.len();

        let list_scroll = v_flex()
            .id("workbench-agent-list")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll_handle)
            .on_scroll(cx.listener(|this, _, _, cx| {
                this.check_scroll_collapse(cx);
            }))
            .when(rows.is_empty(), |this| {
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
            .children(rows.iter().enumerate().map(|(ix, row)| {
                let is_selected = row.is_selected;
                let is_managed = row.is_managed;
                let _ = row_count;

                let agent_id_for_click = row.agent_id.clone();
                let agent_id_for_hover = row.agent_id.clone();
                let icon_path = agent_icon_path(&row.plugin_id);
                let row_id = SharedString::from(format!("wb-agent-row:{}", row.plugin_id));
                let is_hovered =
                    !is_selected && self.hovered_agent_id.as_deref() == Some(row.agent_id.as_str());
                let hover_t = smooth_hover_progress(row_id.clone(), is_hovered, window, cx);

                let row_bg = if is_selected {
                    c.slab
                } else {
                    smooth_lerp_hsla(c.bench, c.hover_on(c.bench), hover_t)
                };
                let name_color = if is_selected {
                    c.ink
                } else if !is_managed {
                    c.ink_3
                } else {
                    smooth_lerp_hsla(c.ink_2, c.ink, hover_t)
                };
                let icon_fg = if is_selected {
                    c.ink
                } else if is_managed {
                    smooth_lerp_hsla(c.ink_2, c.ink, hover_t)
                } else {
                    c.ink_4
                };
                let sub_color = if is_managed { c.ink_3 } else { c.ink_4 };

                let dot_color = match row.dot_kind {
                    SidebarDotKind::None => c.bench.opacity(0.0),
                    SidebarDotKind::Live => c.live,
                    SidebarDotKind::Warn => c.warn,
                    SidebarDotKind::Err => c.err,
                };
                let status_tip = row.status_tooltip.clone();

                // 固定右侧 6×6px 状态圆点槽位（零行内变宽文字挤占；平静态透明无噪声）
                let status_dot_slot = h_flex()
                    .id(SharedString::from(format!(
                        "wb-agent-dot:{}",
                        row.plugin_id
                    )))
                    .test_support()
                    .w(px_to_rems(16.0))
                    .h(px_to_rems(16.0))
                    .flex_shrink_0()
                    .items_center()
                    .justify_end()
                    .when_some(status_tip, |this, tip| {
                        this.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    })
                    .child(
                        div()
                            .size(px(6.0))
                            .flex_shrink_0()
                            .rounded(tokens.radius.full)
                            .bg(dot_color),
                    );

                let name_el = OverflowTooltipText::new(
                    SharedString::from(format!("wb-agent-name:{}", row.plugin_id)),
                    row.name.clone(),
                )
                .role(tokens.typography.name)
                .color(name_color)
                .flex_1();

                let model_el = OverflowTooltipText::new(
                    SharedString::from(format!("wb-agent-model:{}", row.plugin_id)),
                    row.model_display.clone(),
                )
                .full_text(row.model_full.clone())
                .role(tokens.typography.mono)
                .color(sub_color)
                .w_full();

                h_flex()
                    .id(row_id)
                    .group("wb-agent-row")
                    .test_support()
                    .w_full()
                    .h(tokens.height.list_row)
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .bg(row_bg)
                    .items_center()
                    .gap(tokens.spacing.md)
                    // 统一保留底部 1px 发丝线（选中首行同步补齐顶线），消除末行悬空于 bench 留白之上的失衡感
                    .border_b_1()
                    .border_color(c.line)
                    .when(ix == 0 && is_selected, |this| {
                        this.border_t_1().border_color(c.line)
                    })
                    .when(!is_managed && !is_selected, |this| this.opacity(0.66))
                    .when(!is_selected, |this| {
                        this.active(move |s| s.bg(c.pressed_on(c.bench)))
                    })
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.handle_sidebar_row_hover(&agent_id_for_hover, *hovered, cx);
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_sidebar_agent(&agent_id_for_click, window, cx);
                    }))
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
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .items_center()
                                    .justify_between()
                                    .gap(tokens.spacing.sm)
                                    .child(name_el)
                                    .child(status_dot_slot),
                            )
                            .child(model_el),
                    )
            }));

        let list_container = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(list_scroll)
            .child(Scrollbar::vertical(&self.sidebar_scroll_handle).viewport_from_layout());

        let store_for_rescan = self.store.clone();
        let rules_active = self.rules_panel_open;
        // 左侧 16px (lg) + 按钮内边距 8px (sm) = 24px，使「全局规则」图标与上方 Agent 行左缘精确齐平
        let sidebar_footer = h_flex()
            .id("workbench-sidebar-footer")
            .test_support()
            .w_full()
            .h(tokens.height.dense_row)
            .flex_shrink_0()
            .px(tokens.spacing.lg)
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
                    .h(tokens.height.control)
                    .px(tokens.spacing.sm)
                    .rounded(tokens.radius.md)
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .whitespace_nowrap()
                    .text_color(if rules_active { c.ink } else { c.ink_2 })
                    .when(rules_active, |this| this.bg(c.hover))
                    .hover(move |s| s.bg(c.hover).text_color(c.ink))
                    .zp_text(tokens.typography.control, &fonts)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_global_rules_drawer(window, cx);
                    }))
                    .child(
                        Icon::new(IconName::FileText)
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
            .child(list_container)
            .child(sidebar_footer)
    }

    // ---------------------------------------------------------------- 右侧详情 56px 标题栏

    fn render_detail_header(
        &self,
        header: &DetailHeaderData,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;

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
        let active_mode_id = takeover_segment_id(header.mode);

        let store_for_mode = self.store.clone();
        let plugin_id_for_mode = header.plugin_id.clone();

        let store_for_diff = self.store.clone();
        let plugin_id_for_diff = header.plugin_id.clone();
        let is_unsync_action = header.is_unsync_action;

        let diff_variant = if header.has_pending || is_unsync_action {
            ZpButtonVariant::Primary
        } else {
            ZpButtonVariant::Ghost
        };
        let diff_label = if is_unsync_action {
            "预览解绑"
        } else {
            "预览 Diff"
        };

        let icon_color = if header.is_managed { c.ink } else { c.ink_3 };

        let diff_slot = h_flex()
            .id("wb-preview-diff-slot")
            .test_support()
            .w(px_to_rems(96.0))
            .flex_shrink_0()
            .justify_end()
            .child(
                ZpButton::new(SharedString::from(format!(
                    "wb-preview-diff:{}",
                    header.plugin_id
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
                            .path(agent_icon_path(&header.plugin_id))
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
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!(
                                        "wb-agent-title-text:{}",
                                        header.plugin_id
                                    )),
                                    header.name.clone(),
                                )
                                .role(tokens.typography.title)
                                .color(c.ink),
                            ),
                    )
                    .when_some(header.config_path.clone(), |this, config_path| {
                        let copy_path = config_path.clone();
                        let display_path = smart_truncate_path(&config_path, 44);
                        let path_el_id = SharedString::from(format!(
                            "wb-agent-config-path-text:{}",
                            header.plugin_id
                        ));
                        this.child(
                            div()
                                .id("wb-agent-config-path")
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .px(tokens.spacing.xs)
                                .py(tokens.spacing.xxs)
                                .rounded(tokens.radius.sm)
                                .hover(move |s| s.bg(c.hover))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_path.clone(),
                                    ));
                                })
                                .child(
                                    OverflowTooltipText::new(path_el_id, display_path)
                                        .full_text(config_path)
                                        .role(tokens.typography.mono)
                                        .color(c.ink_3),
                                ),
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
                                        header.plugin_id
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

    // ---------------------------------------------------------------- 单行 48px 路由条 + 悬浮模型选择器 / 策略 Popover

    fn render_routing_strip(
        &self,
        selected: &SelectedAgentSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let m = tokens.motion;
        let routing = &selected.routing;
        let viewport = window.viewport_size();

        // 1. 悬浮模型选择器 Popover（锚定在固定 224×32px 触发按钮，自动上下翻转 + 视口钳制，160ms ease-out 进 / 110ms ease-in 出）
        let picker_presence = Presence::new("wb-model-picker-presence", self.model_picker_open)
            .transition(
                Transition::new(if self.model_picker_open {
                    m.popover_enter
                } else {
                    m.popover_exit
                })
                .easing(if self.model_picker_open {
                    m.gpui_ease_out()
                } else {
                    crisp_exit_easing()
                }),
            )
            .sample(window, cx);
        let picker_progress = picker_presence.progress.clamp(0.0, 1.0);

        let topbar_h = tokens.height.topbar.to_pixels(window.rem_size());
        let safe_bounds = Bounds::new(
            point(px(16.0), topbar_h + px(8.0)),
            size(
                (viewport.width - px(32.0)).max(px(200.0)),
                (viewport.height - topbar_h - px(24.0)).max(px(160.0)),
            ),
        );

        let picker_trigger_bounds = self.model_picker_trigger_bounds.get();
        let picker_flip_above = picker_trigger_bounds.size.height > px(0.0)
            && (viewport.height - picker_trigger_bounds.bottom()) < px(MODEL_PICKER_FLIP_HEIGHT_PX)
            && (picker_trigger_bounds.top() - topbar_h)
                > (viewport.height - picker_trigger_bounds.bottom());
        let picker_anchor = if picker_flip_above {
            Anchor::BottomLeft
        } else {
            Anchor::TopLeft
        };

        let trigger_bounds_cell = self.model_picker_trigger_bounds.clone();
        let picker_last_bounds = self.model_picker_last_bounds.clone();
        let icon_source = routing.model_icon_source.clone();
        let has_active_model = routing.has_active_model;
        let active_model_display = routing.active_model_display.clone();
        let active_model_full = routing.active_model_full.clone();
        let picker_search_focus = self.model_picker_search.read(cx).focus_handle(cx);
        let picker_search_entity = self.model_picker_search.clone();
        let picker_scroll = self.model_picker_scroll_handle.clone();
        let picker_data = selected.model_picker.clone();
        let picker_highlighted_ix = self.model_picker_highlighted_ix;
        let picker_provider_filter = self.model_picker_provider.clone();
        let weak_for_picker = cx.weak_entity();
        let picker_is_open = self.model_picker_open;

        let model_picker_popover = BasePopover::new("wb-model-picker-popover")
            .anchor(picker_anchor)
            .offset(px(6.0))
            .boundary(safe_bounds)
            .open(picker_is_open)
            .track_focus(&picker_search_focus)
            .on_position(move |resolved, _| {
                picker_last_bounds.set(Some(resolved.bounds));
            })
            .on_open_change(cx.listener(|this, open: &bool, window, cx| {
                this.set_model_picker_open(*open, window, cx);
            }))
            .trigger_with(move |is_open, _window, cx| {
                let tokens = zp_tokens(cx);
                let c = tokens.colors;
                let border_color = if is_open { c.ink } else { c.line_strong };
                let text_color = if has_active_model { c.ink } else { c.ink_3 };

                h_flex()
                    .id("wb-model-picker-trigger")
                    .test_support()
                    .w(px_to_rems(224.0))
                    .h(px_to_rems(32.0))
                    .flex_shrink_0()
                    .px(px_to_rems(10.0))
                    .gap(tokens.spacing.sm)
                    .bg(c.slab)
                    .rounded(tokens.radius.md)
                    .border_1()
                    .border_color(border_color)
                    .items_center()
                    .justify_between()
                    .hover(move |s| s.bg(c.hover_on(c.slab)))
                    .on_prepaint(move |bounds, _, _| {
                        trigger_bounds_cell.set(bounds);
                    })
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                svg()
                                    .path(provider_icon_path(&icon_source))
                                    .size(px_to_rems(14.0))
                                    .text_color(text_color)
                                    .flex_shrink_0(),
                            )
                            .child(
                                OverflowTooltipText::new(
                                    "wb-model-trigger-label",
                                    active_model_display,
                                )
                                .full_text(active_model_full)
                                .role(tokens.typography.mono)
                                .color(text_color)
                                .tooltip_enabled(!is_open)
                                .flex_1(),
                            ),
                    )
                    .child(
                        Icon::new(if is_open {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px_to_rems(12.0))
                        .text_color(c.ink_3),
                    )
                    .into_any_element()
            })
            .content(move |_pop_state, window, pop_cx| {
                render_model_picker_popover_content(
                    picker_data.as_ref(),
                    &picker_search_entity,
                    &picker_scroll,
                    picker_provider_filter.as_deref(),
                    picker_highlighted_ix,
                    picker_progress,
                    picker_flip_above,
                    &weak_for_picker,
                    window,
                    pop_cx,
                )
            });

        // 2. 固定 112px 主密钥池计量竖条 + 可用数槽位（零条件文本挤动右侧备援列）
        let primary_meter_slot = if let Some(pool) = &routing.primary_pool {
            let pool_id = pool.pool_id.clone();
            let segments = pool.segments.clone();
            let count_text = format!("{}/{}", pool.avail, pool.total);
            let count_color = match pool.tone {
                NodeStatus::Err => c.err_fg,
                NodeStatus::Warn => c.warn_fg,
                NodeStatus::Neutral | NodeStatus::Live => c.ink_3,
            };
            let tip = pool.tooltip.clone();
            let store_for_pool = self.store.clone();
            let click_pool_id = pool_id.clone();

            h_flex()
                .id(SharedString::from(format!("wb-pool-meter:{pool_id}")))
                .test_support()
                .w(px_to_rems(112.0))
                .h(tokens.height.control)
                .flex_shrink_0()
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
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(count_color)
                        .zp_text(tokens.typography.mono, &fonts)
                        .zp_tabular_nums()
                        .child(count_text),
                )
                .into_any_element()
        } else {
            h_flex()
                .id("wb-pool-meter-empty")
                .test_support()
                .w(px_to_rems(112.0))
                .h(tokens.height.control)
                .flex_shrink_0()
                .px(tokens.spacing.xs)
                .items_center()
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("无活跃密钥池"),
                )
                .into_any_element()
        };

        // 3. 固定 164px 备援池槽位（无备援时以静音「无备援」占位，绝不消失或跳动）
        let fallback_slot = if let Some(fb) = &routing.fallback_pool {
            let fb_id = fb.pool_id.clone();
            let tip = fb.tooltip.clone();
            let store_for_fb = self.store.clone();
            let click_fb_id = fb_id.clone();

            h_flex()
                .id(SharedString::from(format!("wb-pool-meter:{fb_id}")))
                .test_support()
                .w(px_to_rems(164.0))
                .h(tokens.height.control)
                .flex_shrink_0()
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
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("备援"),
                )
                .child(
                    OverflowTooltipText::new("wb-fallback-pool-label", fb.display.clone())
                        .role(tokens.typography.control)
                        .color(c.ink_2)
                        .tabular_nums(true)
                        .flex_1(),
                )
                .into_any_element()
        } else {
            h_flex()
                .id("wb-fallback-empty")
                .test_support()
                .w(px_to_rems(164.0))
                .h(tokens.height.control)
                .flex_shrink_0()
                .px(tokens.spacing.xs)
                .items_center()
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("无备援"),
                )
                .into_any_element()
        };

        // 4. 悬浮「策略」Popover（锚定在右侧策略按钮，160ms ease-out 进 / 110ms ease-in 出，零工具网格纵向推挤）
        let policy_presence = Presence::new("wb-policy-popover-presence", self.policy_panel_open)
            .transition(
                Transition::new(if self.policy_panel_open {
                    m.popover_enter
                } else {
                    m.popover_exit
                })
                .easing(if self.policy_panel_open {
                    m.gpui_ease_out()
                } else {
                    crisp_exit_easing()
                }),
            )
            .sample(window, cx);
        let policy_progress = policy_presence.progress.clamp(0.0, 1.0);

        let policy_bounds = self.policy_trigger_bounds.get();
        let policy_flip_above = policy_bounds.size.height > px(0.0)
            && (viewport.height - policy_bounds.bottom()) < px(POLICY_POPOVER_FLIP_HEIGHT_PX)
            && (policy_bounds.top() - topbar_h) > (viewport.height - policy_bounds.bottom());
        let policy_anchor = if policy_flip_above {
            Anchor::BottomRight
        } else {
            Anchor::TopRight
        };

        let policy_btn_variant = if self.policy_panel_open || routing.has_policy_override {
            ZpButtonVariant::Default
        } else {
            ZpButtonVariant::Ghost
        };
        let policy_trigger_bounds_cell = self.policy_trigger_bounds.clone();
        let policy_last_bounds = self.policy_last_bounds.clone();
        let policy_data = selected.policy_panel.clone();
        let store_for_policy = self.store.clone();
        let policy_is_open = self.policy_panel_open;

        let policy_popover = BasePopover::new("wb-policy-popover")
            .anchor(policy_anchor)
            .offset(px(6.0))
            .boundary(safe_bounds)
            .open(policy_is_open)
            .on_position(move |resolved, _| {
                policy_last_bounds.set(Some(resolved.bounds));
            })
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                this.set_policy_panel_open(*open, cx);
            }))
            .trigger_with(move |is_open, _window, _cx| {
                div()
                    .id("wb-policy-toggle-slot")
                    .test_support()
                    .flex_shrink_0()
                    .on_prepaint(move |bounds, _, _| {
                        policy_trigger_bounds_cell.set(bounds);
                    })
                    .child(
                        ZpButton::new("wb-policy-toggle")
                            .with_variant(policy_btn_variant)
                            .selected(is_open)
                            .small()
                            .icon(IconName::Settings2)
                            .label("策略")
                            .when(!is_open, |btn| btn.tooltip("上下文与思考强度")),
                    )
                    .into_any_element()
            })
            .content(move |_pop_state, _window, pop_cx| {
                render_policy_popover_content(
                    policy_data.as_ref(),
                    &store_for_policy,
                    policy_progress,
                    policy_flip_above,
                    pop_cx,
                )
            });

        // 退出阶段 110ms 非交互淡出残影（聚焦与点击状态已即时归还，零干扰）
        let picker_exit_ghost = (!self.model_picker_open && picker_presence.should_render())
            .then(|| self.model_picker_last_bounds.get())
            .flatten()
            .map(|bounds| {
                render_popover_exit_ghost(bounds, picker_progress, picker_flip_above, cx)
            });
        let policy_exit_ghost = (!self.policy_panel_open && policy_presence.should_render())
            .then(|| self.policy_last_bounds.get())
            .flatten()
            .map(|bounds| {
                render_popover_exit_ghost(bounds, policy_progress, policy_flip_above, cx)
            });

        h_flex()
            .id("workbench-routing-row")
            .test_support()
            .w_full()
            .h(tokens.height.grid_cell)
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
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(model_picker_popover)
                    .child(primary_meter_slot)
                    .child(fallback_slot),
            )
            .child(policy_popover)
            .when_some(picker_exit_ghost, |this, ghost| this.child(ghost))
            .when_some(policy_exit_ghost, |this, ghost| this.child(ghost))
    }

    // ---------------------------------------------------------------- 工具勾选框网格区（uniform_list 虚拟化）

    fn render_unmanaged_state(
        &self,
        header: &DetailHeaderData,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let store = self.store.clone();
        let plugin_id = header.plugin_id.clone();

        let (headline, detail) = if !header.active {
            (
                format!("{} 插件未启用", header.name),
                "ZenPie 不会修改此 Agent 的本地配置。".to_string(),
            )
        } else {
            (
                format!("{} 未接管", header.name),
                "ZenPie 不会修改此 Agent 的本地配置。".to_string(),
            )
        };

        v_flex()
            .id("workbench-unmanaged-state")
            .test_support()
            .flex_1()
            .min_h_0()
            .w_full()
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
                            header.plugin_id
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
        selected: &SelectedAgentSnapshot,
        is_demo: bool,
        filter_query: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if !selected.header.is_managed {
            return self
                .render_unmanaged_state(&selected.header, cx)
                .into_any_element();
        }

        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        // 4 档安静分类页签（左缘精确对齐 x=24px，无数字噪声）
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
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(format!(
                                "{} / {}",
                                selected.assigned_count, selected.eligible_count
                            )),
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
            !filter_query.trim().is_empty() || self.tool_category != ToolCategoryFilter::All;
        let store_for_caps = self.store.clone();
        let filtered_indices = selected.filtered_tool_indices.clone();

        let grid_area = if filtered_indices.is_empty() {
            v_flex()
                .id("workbench-tools-empty")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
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
            let pair_count = filtered_indices.len().div_ceil(2);
            let store = self.store.clone();
            let weak_view = cx.weak_entity();
            let agent_id = selected.header.agent_id.clone();

            let virtual_grid = uniform_list(
                "workbench-tools-grid",
                pair_count,
                move |range: Range<usize>, _window, cx| {
                    let tokens = zp_tokens(cx);
                    let line_color = tokens.colors.line;
                    let row_height = tokens.height.grid_cell;

                    let visible_pairs: Vec<(ToolCellViewData, Option<ToolCellViewData>)> = {
                        let store_ref = store.read(cx);
                        let model = store_ref.model();
                        let all_rows = model.matrix_rows();
                        range
                            .filter_map(|pair_ix| {
                                let left_ix = *filtered_indices.get(pair_ix * 2)?;
                                let left_row = all_rows.get(left_ix)?;
                                let left_data = build_tool_cell_data(model, &agent_id, left_row);
                                let right_data = filtered_indices
                                    .get(pair_ix * 2 + 1)
                                    .and_then(|&rix| all_rows.get(rix))
                                    .map(|right_row| {
                                        build_tool_cell_data(model, &agent_id, right_row)
                                    });
                                Some((left_data, right_data))
                            })
                            .collect()
                    };

                    visible_pairs
                        .into_iter()
                        .map(|(left, right)| {
                            let left_slot = build_tool_slot(
                                left,
                                &store,
                                &weak_view,
                                is_demo,
                                Some(line_color),
                            );
                            // 奇数末行留白：不画空边框占位格
                            let right_slot = if let Some(right_data) = right {
                                build_tool_slot(right_data, &store, &weak_view, is_demo, None)
                                    .into_any_element()
                            } else {
                                div().flex_1().min_w_0().into_any_element()
                            };

                            h_flex()
                                .w_full()
                                .h(row_height)
                                .flex_shrink_0()
                                .items_stretch()
                                .child(left_slot)
                                .child(right_slot)
                        })
                        .collect()
                },
            )
            .size_full()
            .track_scroll(&self.tools_scroll_handle);

            div()
                .id("workbench-tools-viewport")
                .test_support()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_scroll(cx.listener(|this, _, _, cx| {
                    this.check_scroll_collapse(cx);
                }))
                .child(virtual_grid)
                .child(Scrollbar::vertical(&self.tools_scroll_handle).viewport_from_layout())
                .into_any_element()
        };

        let preserved_empty = selected.preserved_items.is_empty();
        let priv_foot = h_flex()
            .id("workbench-priv-foot")
            .test_support()
            .w_full()
            .h(tokens.height.dense_row)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_t_1()
            .border_color(c.line)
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
                    .whitespace_nowrap()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("保留本机"),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .id("wb-priv-foot-scroll")
                            .w_full()
                            .overflow_x_scroll()
                            .track_scroll(&self.priv_foot_scroll_handle)
                            .on_scroll(cx.listener(|this, _, _, cx| {
                                this.check_scroll_collapse(cx);
                            }))
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .when(preserved_empty, |this| {
                                this.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(c.ink_4)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child("—"),
                                )
                            })
                            .children(selected.preserved_items.iter().map(|item| {
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(item.clone())
                            })),
                    )
                    .child(
                        ScrollEdgeFade::horizontal(c.bench)
                            .id("wb-priv-foot-fade")
                            .from_scroll_handle(&self.priv_foot_scroll_handle),
                    ),
            );

        v_flex()
            .id("workbench-tools-section")
            .test_support()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(toolbar)
            .child(grid_area)
            .child(priv_foot)
            .into_any_element()
    }

    // ---------------------------------------------------------------- 右侧详情主面板

    fn render_detail(
        &self,
        snapshot: &WorkbenchRenderSnapshot,
        filter_query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let Some(selected) = &snapshot.selected else {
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
            .child(self.render_detail_header(&selected.header, cx))
            // 2. 固定 48px 单行路由条（仅在受管态展示，含悬浮模型选择器与策略 Popover）
            .when(selected.header.is_managed, |this| {
                this.child(self.render_routing_strip(selected, window, cx))
            })
            // 3. 虚拟化工具网格区 + 底部保留本机栏（或未接管状态）
            .child(self.render_tools_section(selected, snapshot.is_demo, filter_query, cx))
            .into_any_element()
    }

    // ---------------------------------------------------------------- 非推挤右侧滑出「全局规则」抽屉

    fn render_global_rules_drawer(
        &self,
        data: &GlobalRulesDrawerData,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let subtitle = smart_truncate_path(&data.path_str, 48);
        let status_text = if data.exists {
            format!("{} 字节", data.bytes)
        } else {
            "尚未创建".to_string()
        };

        let editor_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.md)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("规则内容（AGENTS.md）"),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(status_text.clone()),
                    ),
            )
            .child(
                div()
                    .id("wb-global-rules-editor-slot")
                    .w_full()
                    .zp_text(tokens.typography.mono, &fonts)
                    .child(
                        Textarea::new(&self.global_rules_editor)
                            .h(px_to_rems(320.0))
                            .bordered(true)
                            .appearance(true),
                    ),
            );

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .whitespace_nowrap()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .zp_tabular_nums()
                    .child(status_text),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        ZpButton::new("wb-global-rules-cancel")
                            .ghost()
                            .label("取消")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_global_rules_drawer(window, cx);
                            })),
                    )
                    .child(
                        div().id("wb-global-rules-save-slot").test_support().child(
                            ZpButton::new("wb-global-rules-save")
                                .primary()
                                .label("保存全局规则")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save_global_rules_from_drawer(window, cx);
                                })),
                        ),
                    ),
            );

        let drawer = DetailDrawer::new("wb-global-rules-drawer", "全局规则")
            .icon_path("icons/book-open.svg")
            .subtitle(subtitle)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_global_rules_drawer(window, cx);
            }))
            .child(editor_section)
            .footer(footer);

        div()
            .id("workbench-global-rules-panel")
            .test_support()
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .h_full()
            .child(drawer)
    }

    fn render_global_rules_exit_ghost(&self, progress: f32, cx: &App) -> AnyElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let p = progress.clamp(0.0, 1.0);
        let shadows = scale_shadows(&tokens.shadow.drawer_shadows(), p.powi(3));
        let slide_offset = px(64.0) * (1.0 - p);

        div()
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .h_full()
            .w(tokens.layout.drawer_width)
            .child(
                div()
                    .relative()
                    .left(slide_offset)
                    .size_full()
                    .opacity(p)
                    .bg(c.slab)
                    .border_l_1()
                    .border_color(c.line_strong)
                    .shadow(shadows),
            )
            .into_any_element()
    }
}

// ============================================================================
// 悬浮 Popover 内容渲染辅助函数
// ============================================================================

#[allow(
    clippy::too_many_arguments,
    reason = "集中组装悬浮 392px 模型选择器内容（搜索栏 + 42px 供应商轨 + 224px 滚动列表）"
)]
fn render_model_picker_popover_content(
    data: Option<&ModelPickerData>,
    search_input: &Entity<InputState>,
    scroll_handle: &ScrollHandle,
    active_provider: Option<&str>,
    highlighted_ix: usize,
    progress: f32,
    flipped_above: bool,
    weak_view: &gpui_kit::WeakEntity<WorkbenchView>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    let opacity = opacity_leads_motion(progress);
    let shadows = scale_shadows(&tokens.shadow.overlay_shadows(), opacity.powi(3));
    let slide_px = if flipped_above {
        POPOVER_SLIDE_OFFSET_PX * (1.0 - progress)
    } else {
        -POPOVER_SLIDE_OFFSET_PX * (1.0 - progress)
    };

    let Some(data) = data else {
        return div().into_any_element();
    };

    let weak_for_keys = weak_view.clone();
    let all_active = active_provider.is_none();
    let weak_for_all = weak_view.clone();

    // 左侧 42px 供应商图标快筛轨（固定短列表，启用 120ms ease-out 平滑悬停）
    let all_hover = use_smooth_hover("wb-picker-provider:all", !all_active, window, cx);
    let all_fg = if all_active {
        c.ink
    } else {
        all_hover.lerp_color(c.ink_3, c.ink_2)
    };
    let provider_rail = v_flex()
        .id("wb-model-picker-rail")
        .test_support()
        .w(px_to_rems(42.0))
        .h_full()
        .flex_shrink_0()
        .bg(c.bench)
        .border_r_1()
        .border_color(c.line)
        .py(tokens.spacing.xs)
        .items_center()
        .gap(tokens.spacing.xs)
        .overflow_y_scroll()
        .child(
            div()
                .id("wb-picker-provider:all")
                .test_support()
                .size(tokens.height.control)
                .flex_shrink_0()
                .rounded(tokens.radius.sm)
                .flex()
                .items_center()
                .justify_center()
                .text_color(all_fg)
                .when(all_active, |this| {
                    this.bg(c.slab).border_1().border_color(c.line_strong)
                })
                .when(!all_active, |this| this.bg(all_hover.overlay_bg(c.hover)))
                .on_hover(all_hover.on_hover())
                .tooltip(|window, cx| Tooltip::new("全部供应商").build(window, cx))
                .on_click(move |_, _, cx| {
                    let _ = weak_for_all.update(cx, |view, cx| {
                        view.model_picker_provider = None;
                        view.model_picker_highlighted_ix = 0;
                        view.model_picker_scroll_handle
                            .set_offset(point(px(0.0), px(0.0)));
                        cx.notify();
                    });
                })
                .child(
                    svg()
                        .path(ZENPIE_MARK_ICON)
                        .size(px_to_rems(14.0))
                        .text_color(all_fg)
                        .flex_shrink_0(),
                ),
        )
        .children(data.providers.iter().map(|provider| {
            let is_on = active_provider == Some(provider.id.as_str());
            let pid = provider.id.clone();
            let tip = SharedString::from(provider.label.clone());
            let weak_for_prov = weak_view.clone();
            let item_id = SharedString::from(format!("wb-picker-provider:{}", provider.id));
            let item_hover = use_smooth_hover(item_id.clone(), !is_on, window, cx);
            let item_fg = if is_on {
                c.ink
            } else {
                item_hover.lerp_color(c.ink_3, c.ink_2)
            };

            div()
                .id(item_id)
                .test_support()
                .size(tokens.height.control)
                .flex_shrink_0()
                .rounded(tokens.radius.sm)
                .flex()
                .items_center()
                .justify_center()
                .text_color(item_fg)
                .when(is_on, |this| {
                    this.bg(c.slab).border_1().border_color(c.line_strong)
                })
                .when(!is_on, |this| this.bg(item_hover.overlay_bg(c.hover)))
                .on_hover(item_hover.on_hover())
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(move |_, _, cx| {
                    let target = pid.clone();
                    let _ = weak_for_prov.update(cx, |view, cx| {
                        view.model_picker_provider = Some(target);
                        view.model_picker_highlighted_ix = 0;
                        view.model_picker_scroll_handle
                            .set_offset(point(px(0.0), px(0.0)));
                        cx.notify();
                    });
                })
                .child(
                    svg()
                        .path(provider_icon_path(&provider.id))
                        .size(px_to_rems(14.0))
                        .text_color(item_fg)
                        .flex_shrink_0(),
                )
        }));

    // 右侧 224px 滚动模型列表（34px 行高，Geist Mono 模型 ID + 右对齐真实延迟 + 勾选标记）
    let entry_count = data.entries.len();
    let clamped_hi = if entry_count == 0 {
        0
    } else {
        highlighted_ix.min(entry_count - 1)
    };
    let current_override = data.current_override.as_deref();
    let provider_filtered = data.provider_filter_active;

    let options_list = v_flex()
        .id("wb-model-picker-options")
        .size_full()
        .p(tokens.spacing.xs)
        .gap(tokens.spacing.xxs)
        .overflow_y_scroll()
        .track_scroll(scroll_handle)
        .when(entry_count == 0, |this| {
            this.items_center().justify_center().child(
                div()
                    .py(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.control, &fonts)
                    .child("没有匹配的模型"),
            )
        })
        .children(data.entries.iter().enumerate().map(|(ix, entry)| {
            let is_highlighted = ix == clamped_hi;
            let weak_for_opt = weak_view.clone();
            let plugin_id = data.plugin_id.clone();

            match entry {
                PickerEntry::InheritDefault { label } => {
                    let is_selected = current_override.is_none();
                    let row_bg = if is_selected {
                        c.pressed
                    } else if is_highlighted {
                        c.hover
                    } else {
                        c.slab.opacity(0.0)
                    };
                    let fg = if is_selected || is_highlighted {
                        c.ink
                    } else {
                        c.ink_2
                    };

                    h_flex()
                        .id("wb-model-option:inherit")
                        .test_support()
                        .w_full()
                        .h(px_to_rems(34.0))
                        .flex_shrink_0()
                        .px(px_to_rems(10.0))
                        .rounded(tokens.radius.sm)
                        .bg(row_bg)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .hover(move |s| s.bg(c.hover).text_color(c.ink))
                        .on_click(move |_, window, cx| {
                            let _ = weak_for_opt.update(cx, |view, cx| {
                                view.apply_selected_model(&plugin_id, None, window, cx);
                            });
                        })
                        .child(
                            OverflowTooltipText::new("wb-model-opt-label:inherit", label.clone())
                                .role(tokens.typography.control)
                                .color(fg)
                                .flex_1(),
                        )
                        .child(
                            h_flex()
                                .w(px_to_rems(14.0))
                                .flex_shrink_0()
                                .justify_end()
                                .when(is_selected, |this| {
                                    this.child(
                                        Icon::new(IconName::Check)
                                            .size(px_to_rems(13.0))
                                            .text_color(c.ink),
                                    )
                                }),
                        )
                        .into_any_element()
                }
                PickerEntry::Model(opt) => {
                    let is_selected = current_override == Some(opt.slug.as_str());
                    let target_slug = opt.slug.clone();
                    let display_slug = strip_model_display_noise(
                        &opt.slug,
                        provider_filtered.then_some(opt.provider_id.as_str()),
                    );
                    let row_bg = if is_selected {
                        c.pressed
                    } else if is_highlighted {
                        c.hover
                    } else {
                        c.slab.opacity(0.0)
                    };
                    let fg = if is_selected || is_highlighted {
                        c.ink
                    } else {
                        c.ink_2
                    };
                    let icon_fg = if is_selected || is_highlighted {
                        c.ink
                    } else {
                        c.ink_3
                    };
                    let latency_text = opt.latency_ms.map(compact_latency_ms);

                    h_flex()
                        .id(SharedString::from(format!("wb-model-option:{}", opt.slug)))
                        .test_support()
                        .w_full()
                        .h(px_to_rems(34.0))
                        .flex_shrink_0()
                        .px(px_to_rems(10.0))
                        .rounded(tokens.radius.sm)
                        .bg(row_bg)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .hover(move |s| s.bg(c.hover).text_color(c.ink))
                        .on_click(move |_, window, cx| {
                            let slug = target_slug.clone();
                            let _ = weak_for_opt.update(cx, |view, cx| {
                                view.apply_selected_model(&plugin_id, Some(slug), window, cx);
                            });
                        })
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(
                                    svg()
                                        .path(provider_icon_path(&opt.provider_id))
                                        .size(px_to_rems(14.0))
                                        .text_color(icon_fg)
                                        .flex_shrink_0(),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "wb-model-opt-label:{}",
                                            opt.slug
                                        )),
                                        display_slug,
                                    )
                                    .full_text(opt.slug.clone())
                                    .role(tokens.typography.mono)
                                    .color(fg)
                                    .flex_1(),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .when_some(latency_text, |this, lat| {
                                    this.child(
                                        div()
                                            .flex_shrink_0()
                                            .whitespace_nowrap()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.mono, &fonts)
                                            .zp_tabular_nums()
                                            .child(lat),
                                    )
                                })
                                .child(
                                    h_flex()
                                        .w(px_to_rems(14.0))
                                        .flex_shrink_0()
                                        .justify_end()
                                        .when(is_selected, |this| {
                                            this.child(
                                                Icon::new(IconName::Check)
                                                    .size(px_to_rems(13.0))
                                                    .text_color(c.ink),
                                            )
                                        }),
                                ),
                        )
                        .into_any_element()
                }
            }
        }));

    v_flex()
        .id("wb-model-picker-panel")
        .test_support()
        .relative()
        .top(px(slide_px))
        .opacity(opacity)
        .w(px_to_rems(392.0))
        .bg(c.slab)
        .rounded(tokens.radius.lg)
        .overflow_hidden()
        .shadow(shadows)
        .capture_key_down(move |ev: &KeyDownEvent, window, cx| {
            let mods = ev.keystroke.modifiers;
            if mods.platform || mods.control || mods.alt {
                return;
            }
            match ev.keystroke.key.as_str() {
                "up" => {
                    cx.stop_propagation();
                    let _ = weak_for_keys.update(cx, |view, cx| {
                        view.move_model_picker_selection(-1, cx);
                    });
                }
                "down" => {
                    cx.stop_propagation();
                    let _ = weak_for_keys.update(cx, |view, cx| {
                        view.move_model_picker_selection(1, cx);
                    });
                }
                "enter" => {
                    cx.stop_propagation();
                    let _ = weak_for_keys.update(cx, |view, cx| {
                        view.confirm_model_picker_selection(window, cx);
                    });
                }
                "escape" => {
                    cx.stop_propagation();
                    let _ = weak_for_keys.update(cx, |view, cx| {
                        view.close_model_picker(window, cx);
                    });
                }
                _ => {}
            }
        })
        // 顶部 38px 自动聚焦搜索输入框
        .child(
            h_flex()
                .id("wb-model-picker-search-bar")
                .test_support()
                .w_full()
                .h(px_to_rems(38.0))
                .flex_shrink_0()
                .px(tokens.spacing.md)
                .gap(tokens.spacing.sm)
                .border_b_1()
                .border_color(c.line)
                .items_center()
                .child(
                    Icon::new(IconName::Search)
                        .size(px_to_rems(13.0))
                        .text_color(c.ink_3),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(
                            Input::new(search_input)
                                .xsmall()
                                .appearance(false)
                                .cleanable(true),
                        ),
                ),
        )
        // 主体左右分栏：左 42px 供应商快筛轨 + 右 224px 滚动模型列表
        .child(
            h_flex()
                .w_full()
                .h(px_to_rems(224.0))
                .items_stretch()
                .child(provider_rail)
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_hidden()
                        .child(options_list)
                        .child(Scrollbar::vertical(scroll_handle).viewport_from_layout()),
                ),
        )
        .into_any_element()
}

fn render_policy_popover_content(
    data: Option<&PolicyPanelData>,
    store: &Entity<DesktopStore>,
    progress: f32,
    flipped_above: bool,
    cx: &mut App,
) -> AnyElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    let opacity = opacity_leads_motion(progress);
    let shadows = scale_shadows(&tokens.shadow.overlay_shadows(), opacity.powi(3));
    let slide_px = if flipped_above {
        POPOVER_SLIDE_OFFSET_PX * (1.0 - progress)
    } else {
        -POPOVER_SLIDE_OFFSET_PX * (1.0 - progress)
    };

    let Some(data) = data else {
        return div().into_any_element();
    };

    let store_for_cap = store.clone();
    let agent_id_for_cap = data.agent_id.clone();
    let store_for_effort = store.clone();
    let agent_id_for_effort = data.agent_id.clone();

    v_flex()
        .id("workbench-policy-panel")
        .test_support()
        .relative()
        .top(px(slide_px))
        .opacity(opacity)
        .w(px_to_rems(380.0))
        .bg(c.slab)
        .rounded(tokens.radius.lg)
        .overflow_hidden()
        .shadow(shadows)
        .child(
            h_flex()
                .w_full()
                .min_h(tokens.height.dense_row)
                .px(tokens.spacing.lg)
                .py(tokens.spacing.xs)
                .border_b_1()
                .border_color(c.line)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.md)
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("上下文上限"),
                )
                .child(
                    div().id("wb-context-cap-slot").test_support().child(
                        SegmentedUnderline::new(
                            SharedString::from(format!("wb-context-cap:{}", data.agent_id)),
                            data.cap_items.clone(),
                            data.active_cap_id.clone(),
                        )
                        .on_select(move |seg_id: &SharedString, _, cx| {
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
                        }),
                    ),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .min_h(tokens.height.dense_row)
                .px(tokens.spacing.lg)
                .py(tokens.spacing.xs)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.md)
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("思考强度"),
                )
                .child(
                    div().id("wb-reasoning-effort-slot").test_support().child(
                        SegmentedUnderline::new(
                            SharedString::from(format!("wb-reasoning-effort:{}", data.agent_id)),
                            data.effort_items.clone(),
                            data.active_effort_id.clone(),
                        )
                        .on_select(move |seg_id: &SharedString, _, cx| {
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
                        }),
                    ),
                ),
        )
        .into_any_element()
}

/// 浮层关闭时的 110ms 非交互退场残影（零 hitbox、零焦点占位、零测试干扰）。
fn render_popover_exit_ghost(
    bounds: Bounds<Pixels>,
    progress: f32,
    flipped_above: bool,
    cx: &App,
) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let shadows = scale_shadows(&tokens.shadow.overlay_shadows(), progress.powi(3));
    let slide_px = if flipped_above {
        POPOVER_SLIDE_OFFSET_PX * (1.0 - progress)
    } else {
        -POPOVER_SLIDE_OFFSET_PX * (1.0 - progress)
    };

    deferred(
        div()
            .absolute()
            .left(bounds.origin.x)
            .top(bounds.origin.y + px(slide_px))
            .w(bounds.size.width)
            .h(bounds.size.height)
            .bg(c.slab)
            .rounded(tokens.radius.lg)
            .opacity(progress)
            .shadow(shadows),
    )
    .with_priority(POPUP_PRIORITY)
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

        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let filter_query = self.filter_input.read(cx).value().to_string();
        let picker_query = if self.model_picker_open {
            self.model_picker_search.read(cx).value().to_string()
        } else {
            String::new()
        };
        let rules_presence = Presence::new("wb-global-rules-presence", self.rules_panel_open)
            .transition(
                Transition::new(if self.rules_panel_open {
                    tokens.motion.drawer_enter
                } else {
                    tokens.motion.drawer_exit
                })
                .easing(tokens.motion.gpui_ease_drawer()),
            )
            .sample(window, cx);

        // 单次借用 DesktopStore 提取本帧轻量渲染切片，彻底消除 DesktopModel::clone()
        let snapshot = {
            let store_ref = self.store.read(cx);
            let model = store_ref.model();
            WorkbenchRenderSnapshot::from_model(
                model,
                self.tool_category,
                &filter_query,
                self.model_picker_open,
                self.model_picker_provider.as_deref(),
                &picker_query,
                self.policy_panel_open,
                self.rules_panel_open,
            )
        };

        let focus_for_restore = self.focus_handle.clone();
        let rules_exit_ghost = (!self.rules_panel_open && rules_presence.should_render())
            .then(|| self.render_global_rules_exit_ghost(rules_presence.progress, cx));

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
            .on_action(
                cx.listener(|this, _: &DismissWorkbenchOverlay, window, cx| {
                    if this.rules_panel_open {
                        this.close_global_rules_drawer(window, cx);
                    } else {
                        this.dismiss_inline_overlays(cx);
                    }
                }),
            )
            .child(
                h_flex()
                    .items_stretch()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .child(self.render_sidebar(&snapshot.sidebar_rows, window, cx))
                    .child(self.render_detail(&snapshot, &filter_query, window, cx)),
            )
            .when_some(snapshot.global_rules.as_ref(), |this, rules_data| {
                this.child(self.render_global_rules_drawer(rules_data, cx))
            })
            .when_some(rules_exit_ghost, |this, ghost| this.child(ghost))
            .when(self.render_sync_modal, |this| {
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
    use std::cell::RefCell;
    use std::time::Duration;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        Bounds, ElementId, Keystroke, TestAppContext, WindowBounds, WindowOptions, px, size,
    };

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

        // 全局默认统一文案校验（全角括号 / 跟随全局）
        assert_eq!(
            format_global_default_label(Some("claude-opus-4-6")),
            "全局默认（claude-opus-4-6）"
        );
        assert_eq!(
            format_global_default_label(Some("200K")),
            "全局默认（200K）"
        );
        assert_eq!(format_global_default_label(None), "跟随全局");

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

        // 模型选择器数据：供应商快筛、搜索与真实延迟
        let models = available_models_for_agent(&model);
        assert!(models.iter().any(|m| m == "claude-opus-4-6"));
        assert!(models.iter().any(|m| m == "gpt-5.4"));

        let options = available_model_options(&model);
        let providers = model_picker_providers(&model, &options);
        assert!(
            providers.len() >= 2,
            "Normal 数据集应至少包含 2 个模型供应商"
        );
        let anthropic_only = filter_model_options(&options, Some("anthropic"), "");
        assert!(!anthropic_only.is_empty());
        assert!(
            anthropic_only
                .iter()
                .all(|opt| opt.provider_id == "anthropic")
        );
        assert!(
            options.iter().any(|opt| opt.latency_ms.is_some()),
            "真实追踪或密钥池测活延迟应透传到模型选择器"
        );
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

            // 验证侧栏宽度 256px、底栏存在、单行 48px 路由条不换行且无水平溢出
            let sidebar_bounds = window.find("workbench-sidebar").bounds();
            let detail_bounds = window.find("workbench-detail").bounds();
            let routing_bounds = window.find("workbench-routing-row").bounds();
            let tools_origin_before = window.find("workbench-tools-section").bounds().origin;
            assert!((f32::from(sidebar_bounds.size.width) - 256.0).abs() < 1.0);
            assert!(detail_bounds.size.width > px(600.0));
            assert!(detail_bounds.right() <= px(960.5));
            assert!((f32::from(routing_bounds.size.height) - 48.0).abs() < 1.5);
            assert!(window.try_find("workbench-sidebar-footer").is_some());
            assert!(window.try_find("workbench-priv-foot").is_some());
            assert!(window.try_find("workbench-policy-panel").is_none());

            // 侧栏底栏「全局规则」图标左缘与上方 Agent 行精确对齐（x=24px，按钮左缘=16px + 8px 内边距）
            let rules_btn_bounds = window.find("wb-global-rules-btn").bounds();
            assert!(
                (f32::from(rules_btn_bounds.origin.x) - 16.0).abs() < 1.5,
                "全局规则按钮应位于 x=16px（含 8px 内边距使图标与上方 Agent 行 x=24px 齐平），实测 {:?}",
                rules_btn_bounds.origin.x
            );

            // 打开悬浮「策略」Popover：绝不推挤下方工具网格（Zero Page Push）
            window.click("wb-policy-toggle-slot", cx);
            window.render_frame(cx);
            assert!(window.try_find("workbench-policy-panel").is_some());
            assert_eq!(
                window.find("workbench-tools-section").bounds().origin,
                tools_origin_before,
                "策略悬浮 Popover 不得下推工具网格"
            );
            window.click("wb-policy-toggle-slot", cx);
            window.render_frame(cx);
            assert!(window.try_find("workbench-policy-panel").is_none());

            // 打开悬浮 392px 模型选择器 Popover：绝不推挤下方工具网格，并验证搜索 + 供应商轨 + 选择模型
            window.click("wb-model-picker-trigger", cx);
            window.render_frame(cx);
            let picker_bounds = window.find("wb-model-picker-panel").bounds();
            assert!(
                (f32::from(picker_bounds.size.width) - 392.0).abs() < 1.5,
                "模型选择器浮层应为 392px，实测 {:?}",
                picker_bounds.size.width
            );
            assert_eq!(
                window.find("workbench-tools-section").bounds().origin,
                tools_origin_before,
                "模型选择器悬浮 Popover 不得下推工具网格"
            );
            assert!(window.try_find("wb-model-picker-rail").is_some());
            assert!(window.try_find("wb-model-picker-search-bar").is_some());

            // 点击供应商轨筛选 OpenAI，仅剩 OpenAI 模型，再点选 gpt-5.4
            window.click("wb-picker-provider:openai", cx);
            window.render_frame(cx);
            assert!(window.try_find("wb-model-option:gpt-5.4").is_some());
            assert!(window.try_find("wb-model-option:claude-opus-4-6").is_none());
            window.click("wb-model-option:gpt-5.4", cx);
            window.render_frame(cx);
            assert!(window.try_find("wb-model-picker-panel").is_none());

            // 打开「全局规则」右侧滑出抽屉：绝不推挤工具网格
            window.click("wb-global-rules-btn", cx);
            window.render_frame(cx);
            assert!(window.try_find("workbench-global-rules-panel").is_some());
            assert_eq!(
                window.find("workbench-tools-section").bounds().origin,
                tools_origin_before,
                "全局规则滑出抽屉不得下推工具网格"
            );
        })
        .expect("open global rules drawer");

        // 推进 260ms 让 240ms DetailDrawer 滑入动画 settle 到位，再编辑并保存关闭
        cx.background_executor
            .advance_clock(Duration::from_millis(260));

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                v.global_rules_editor.update(cx, |ed, cx| {
                    ed.set_value("# Always prefer pure Rust\n", window, cx);
                });
            });
            window.render_frame(cx);
            window.click("wb-global-rules-save-slot", cx);
            window.render_frame(cx);
            assert!(window.try_find("workbench-global-rules-panel").is_none());
            assert_eq!(
                store.read(cx).model().global_rules().content,
                "# Always prefer pure Rust\n"
            );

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
    async fn workbench_emits_cross_view_events_and_supports_picker_keyboard_and_fixed_slots(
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
                let s = store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1100.0), px(720.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| WorkbenchView::new(s, window, cx)),
                )
            })
            .await
            .expect("open workbench event test window");

        let events: Rc<RefCell<Vec<WorkbenchEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let events_sub = events.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&view, move |_, ev: &WorkbenchEvent, _| {
                events_sub.borrow_mut().push(ev.clone());
            })
        });

        // 1. 侧栏悬停事件去重验证：连续 hover 同一行仅发一次，旧行离开不得误清当前悬停行
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                v.handle_sidebar_row_hover("claude", true, cx);
                v.handle_sidebar_row_hover("claude", true, cx);
                v.handle_sidebar_row_hover("codex", true, cx);
                v.handle_sidebar_row_hover("claude", false, cx);
                v.handle_sidebar_row_hover("codex", false, cx);
            });
        })
        .expect("emit sidebar hover events");
        assert_eq!(
            events.borrow().as_slice(),
            &[
                WorkbenchEvent::HoverAgent(Some("claude".to_string())),
                WorkbenchEvent::HoverAgent(Some("codex".to_string())),
                WorkbenchEvent::HoverAgent(None),
            ]
        );
        events.borrow_mut().clear();

        // 2. 路由条固定槽位宽度校验：在短模型名与长模型名之间切换时，密钥池计量条与备援槽位零漂移
        cx.update_window(handle, |_, window, cx| {
            let meter_x_initial = window.find("wb-pool-meter:anthropic").bounds().origin.x;
            let trigger_w_initial = window.find("wb-model-picker-trigger").bounds().size.width;
            assert!((f32::from(trigger_w_initial) - 224.0).abs() < 1.0);

            store.update(cx, |s, cx| {
                if let Some(cur) = s.model().find_agent("agent-opencode").cloned() {
                    let mut next = cur.policy.clone();
                    next.default_model = Some("m".to_string());
                    s.save_agent_sync_policy("agent-opencode", next, cx);
                }
            });
            window.render_frame(cx);
            let trigger_w_short = window.find("wb-model-picker-trigger").bounds().size.width;
            let empty_pool_x = window.find("wb-pool-meter-empty").bounds().origin.x;
            assert!((f32::from(trigger_w_short) - 224.0).abs() < 1.0);
            assert!(
                (f32::from(empty_pool_x) - f32::from(meter_x_initial)).abs() < 1.0,
                "切换短模型名后主密钥池槽位左缘不得漂移"
            );
            assert!(
                window.try_find("wb-fallback-empty").is_some(),
                "无备援池时应保留固定占位槽位显示「无备援」"
            );

            // 3. 打开模型选择器 -> 发出 RequestCollapseHero
            window.click("wb-model-picker-trigger", cx);
            window.render_frame(cx);
            assert!(window.try_find("wb-model-picker-panel").is_some());
        })
        .expect("verify fixed routing slots and open picker");
        assert!(
            events
                .borrow()
                .contains(&WorkbenchEvent::RequestCollapseHero),
            "打开模型选择器应发出 RequestCollapseHero"
        );
        events.borrow_mut().clear();

        // 4. 模型选择器搜索 + 键盘 ↑/↓/Enter 选中 + Esc 关闭验证
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.model_picker_search
                    .update(cx, |input, cx| input.set_value("gpt-5.4", window, cx));
            });
            window.render_frame(cx);
            assert!(window.try_find("wb-model-option:gpt-5.4").is_some());
            assert!(window.try_find("wb-model-option:claude-opus-4-6").is_none());

            window.dispatch_keystroke(Keystroke::parse("enter").expect("enter"), cx);
            window.render_frame(cx);
            assert!(window.try_find("wb-model-picker-panel").is_none());
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .selected_agent()
                    .and_then(|a| a.policy.default_model.as_deref()),
                Some("gpt-5.4")
            );

            // 再次打开并验证 ↓ / ↑ 键盘导航 + Enter 选中「跟随全局」清除覆盖 + Esc 关闭
            window.click("wb-model-picker-trigger", cx);
            window.render_frame(cx);
            assert!(window.try_find("wb-model-picker-panel").is_some());
            assert!(
                view.read(cx)
                    .model_picker_search
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window),
                "打开悬浮模型选择器时搜索输入框应自动获得焦点"
            );

            // 点击供应商轨筛选后点「全部」恢复完整列表
            window.click("wb-picker-provider:openai", cx);
            window.render_frame(cx);
            assert!(window.try_find("wb-model-option:claude-opus-4-6").is_none());
            window.click("wb-picker-provider:all", cx);
            window.render_frame(cx);
            assert!(window.try_find("wb-model-option:inherit").is_some());
            assert!(window.try_find("wb-model-option:claude-opus-4-6").is_some());

            // 键盘 ↓ / ↑ 移动高亮，再按 Escape 关闭
            let hi_before = view.read(cx).model_picker_highlighted_ix;
            window.dispatch_keystroke(Keystroke::parse("down").expect("down"), cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).model_picker_highlighted_ix, hi_before + 1);
            window.dispatch_keystroke(Keystroke::parse("up").expect("up"), cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).model_picker_highlighted_ix, hi_before);

            // 点击「全局默认（…）」一键清除单 Agent 模型覆盖
            window.click("wb-model-option:inherit", cx);
            window.render_frame(cx);
            assert!(window.try_find("wb-model-picker-panel").is_none());
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .selected_agent()
                    .and_then(|a| a.policy.default_model.as_deref()),
                None
            );

            // 再次打开并按 Escape 关闭
            window.click("wb-model-picker-trigger", cx);
            window.render_frame(cx);
            assert!(window.try_find("wb-model-picker-panel").is_some());
            window.dispatch_keystroke(Keystroke::parse("escape").expect("escape"), cx);
            window.render_frame(cx);
            assert!(window.try_find("wb-model-picker-panel").is_none());

            // 侧栏所有 Agent 行均保留固定 6×6px 状态圆点槽位（零行内变宽待写入文字挤占）
            let claude_dot = window.find("wb-agent-dot:agent-claude").bounds();
            let dsh_dot = window.find("wb-agent-dot:agent-dsh").bounds();
            assert!((f32::from(claude_dot.size.width) - 16.0).abs() < 1.0);
            assert!((f32::from(dsh_dot.size.width) - 16.0).abs() < 1.0);
            assert!(
                (f32::from(claude_dot.origin.x) - f32::from(dsh_dot.origin.x)).abs() < 1.0,
                "受管与未接管 Agent 行的右侧状态点槽位 X 坐标应完全对齐"
            );
        })
        .expect("verify picker search, arrows, inherit, escape, and calm sidebar");
        events.borrow_mut().clear();

        // 4b. 激活窗口后聚焦工具筛选框 -> 发出 RequestCollapseHero
        cx.update_window(handle, |_, window, cx| {
            window.activate_window();
            let filter_fh = view.read(cx).filter_input.read(cx).focus_handle(cx);
            window.focus(&filter_fh, cx);
            window.render_frame(cx);
        })
        .expect("focus tool filter input");
        assert!(
            events
                .borrow()
                .contains(&WorkbenchEvent::RequestCollapseHero),
            "聚焦工具筛选框应发出 RequestCollapseHero"
        );
        events.borrow_mut().clear();

        // 5. Demo 模式下点击 Agent 行 -> 发出 DemoActionTriggered { tool_id: None }
        cx.update_window(handle, |_, window, cx| {
            window.click("wb-agent-row:agent-pi", cx);
            window.render_frame(cx);
        })
        .expect("select pi agent in demo");
        assert!(events.borrow().iter().any(|ev| {
            matches!(
                ev,
                WorkbenchEvent::DemoActionTriggered {
                    agent_id,
                    tool_id: None
                } if agent_id == "pi"
            )
        }));
        events.borrow_mut().clear();

        // 6. Demo 模式下切换工具 -> 发出 RequestCollapseHero + DemoActionTriggered { tool_id: Some("github") }
        cx.update_window(handle, |_, window, cx| {
            window.click("wb-tool-cell:pi:mcp:github", cx);
            window.render_frame(cx);
        })
        .expect("toggle github tool in demo");
        assert!(
            events
                .borrow()
                .contains(&WorkbenchEvent::RequestCollapseHero)
        );
        assert!(events.borrow().iter().any(|ev| {
            matches!(
                ev,
                WorkbenchEvent::DemoActionTriggered {
                    agent_id,
                    tool_id: Some(tool)
                } if agent_id == "pi" && tool == "github"
            )
        }));
    }

    #[gpui_kit::test]
    async fn workbench_renders_worst_case_virtualized_and_emits_scroll_collapse(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Dark, cx);
        });

        // 1. WorstCase 数据集（120+ 字符名称、200+ 工具、极值数字）在 960x640 暗色模式下单行路由条不溢出且虚拟化滚动触发 Hero 收起
        let worst_store =
            cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Workbench, cx));
        let (worst_handle, worst_view) = cx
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

        let collapse_count = Rc::new(Cell::new(0usize));
        let collapse_counter = collapse_count.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&worst_view, move |_, ev: &WorkbenchEvent, _| {
                if matches!(ev, WorkbenchEvent::RequestCollapseHero) {
                    collapse_counter.set(collapse_counter.get() + 1);
                }
            })
        });

        cx.update_window(worst_handle, |_, window, cx| {
            window.render_frame(cx);
            let page_bounds = window.find("workbench-page").bounds();
            let detail_bounds = window.find("workbench-detail").bounds();
            let routing_bounds = window.find("workbench-routing-row").bounds();
            assert!(page_bounds.size.width <= px(960.5));
            assert!(detail_bounds.right() <= px(960.5));
            assert!(
                (f32::from(routing_bounds.size.height) - 48.0).abs() < 1.5,
                "WorstCase 960x640 下路由条不得折行增高，实测高: {:?}",
                routing_bounds.size.height
            );

            // 验证虚拟化生效：200+ 工具在 640px 窗口仅挂载可视窗口内的少量行，尾项尚未渲染
            let last_tool_id = worst_store
                .read(cx)
                .model()
                .matrix_rows()
                .last()
                .expect("worst-case has 200+ tools")
                .assignment
                .id
                .clone();
            let selected_agent_id = worst_store
                .read(cx)
                .model()
                .selected_agent_id
                .clone()
                .expect("worst-case has selected agent");
            let last_slot_id = format!("wb-tool-cell:{selected_agent_id}:skills:{last_tool_id}");
            assert!(
                window.try_find(SharedString::from(last_slot_id)).is_none(),
                "uniform_list 虚拟化后首屏不应渲染第 200+ 项工具"
            );

            // 验证虚拟化工具网格滚动 > 12px 时发出一次 RequestCollapseHero
            assert_eq!(collapse_count.get(), 0);
            worst_view
                .read(cx)
                .tools_scroll_handle()
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.0), px(-36.0)));
            window.render_frame(cx);
        })
        .expect("scroll worst-case virtual grid");
        assert_eq!(collapse_count.get(), 1);

        cx.update_window(worst_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("rerender at same scroll offset");
        assert_eq!(
            collapse_count.get(),
            1,
            "连续帧保持滚动位置时不得重复发射收起事件"
        );

        cx.update_window(worst_handle, |_, window, cx| {
            // WorstCase 下打开 Sync Proof Sheet 也应稳定适配 960x640（468px 右侧滑出）
            window.click("wb-preview-diff-slot", cx);
            window.render_frame(cx);
            let sheet_bounds = window.find("sync-diff-modal").bounds();
            assert!((f32::from(sheet_bounds.size.width) - 468.0).abs() < 1.5);
            assert!(sheet_bounds.size.height <= px(640.5));
        })
        .expect("verify worst-case sync proof sheet");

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
