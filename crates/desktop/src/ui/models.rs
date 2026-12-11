//! ZenPie 桌面端模型与供应商页面（`ModelsView`）。
//!
//! 严格遵循 `DESIGN.md` 规范：
//! - **86px `PageHead`**：全页唯一一处 `24px` Geist Pixel Square 分子读数（如 `8`，任一密钥 429 限流时转 `warn`）+
//!   `11px ink-3` 分母与单位（`/ 9 可用密钥`）、2 组键值（`首字延迟`、`在用供应商`）与右侧无边框全局路由策略
//!   `SegmentedUnderline`（`故障转移` / `均衡轮询`）+ 默认折叠的极简无边框放大镜搜索按钮（点按或 `/` 展开 `160ms ease-out` `FilterInput`）；
//! - **44px 无边框页面内输入条**（`bench` 底 + 统一单条底线）：承接粘贴 API Key、`curl` 或 `.env` 片段，
//!   自动加密入池（命中已知前缀直接写入并打开抽屉，未命中时保留明文预填至抽屉添加表单），提交反馈以非挤压浮动提示浮层呈现；
//! - **虚拟化全宽 6 列 `56px` `ListRow` 列表**（`gpui_kit::uniform_list` + `Scrollbar::vertical`，绝不做左右分栏主从视图）：
//!   1. `17px` 单色品牌 SVG + 名称与 `mono` Host 副标题；
//!   2. 固定宽度大号 `8×16px` `MeterSegments`（最多渲染 8 格，超 8 把 Key 显示 6 格 + `+N` 角标，零列偏移）+ 永不截断的 `avail/total` 与固定槽状态点；
//!   3. 可交互无边框单色 SVG `AgentStrip`（展示全部已接管 Agent，点击直接将该供应商主模型绑定至对应 Agent 并标记待同步）；
//!   4. 居中对称 `VernierScaleView`（窄窗 `< 1040px` 自动收紧至 16 格，由各池独立 `VernierSpring` 帧同步驱动，`reduced_motion` 下直接吸附）+ 永不截断的配额读数；
//!   5. 右对齐紧凑延迟读数（`compact_latency_ms`，测试连通 / 刷新后经 `event_lit_intensity` 在 1.4s 内平滑褪色）；
//!   6. 去噪模型预览（`strip_model_display_noise`，窄列 `< 96px` 降级为 `"{n} 模型"`，`OverflowTooltipText` 仅溢出或精简时提示）与悬停微弱箭头；
//! - **`468px` 右侧动画 `DetailDrawer`（基于 `base::Presence` 无遮罩进出场，零手动后台定时任务；列表保持可点击、点另一行原地 160ms 切换、关闭 180ms 滑出）**：
//!   - 顶部单行不换行三列 `cp-meta`（`协议 | 首字延迟 + 测试 | 剩余配额 + 刷新`，三列值行统一 `24px` 居中基线）；
//!   - 全宽边到边发丝线分区，标题统一 `15px Headline ink` + `items_baseline()`：`密钥列表`（行内折叠 `+ 添加密钥` 表单 + `40px` 单行密集行 + 悬停/聚焦浮层 `上移` / `备注` / `轮换` / 两段确认 `移除`）、
//!     `路由到这里`（去噪模型 ID、备用供应商与单色 Agent SVG）、`模型可见性`（`uniform_list` 虚拟化 + 键盘可聚焦 `ZpCheckbox`）；
//!   - 底部内凹 `bench` 底栏：网关加密安全说明（武装时切换为实时影响提示）+ 幽灵两段确认 `移除供应商`。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::{Presence, Transition};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, AsyncApp, BoxShadow, ClipboardItem, Context, Entity, FocusHandle,
    Focusable, Hsla, InteractiveElement as _, IntoElement, KeyBinding, ListSizingBehavior,
    MouseButton, ParentElement as _, Pixels, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Task, TestSupportExt as _,
    UniformListScrollHandle, Window, actions, deferred, div, px, svg, uniform_list,
};
use zenpie_api::{
    ModelPolicyDto, PoolKeyStatus, PoolStatus, ProtocolStatus, ProviderModelFetchStatus,
    ProviderModelsEntry, ProviderQuotaEntry, ProviderQuotaStatus, ProviderQuotaWindow,
    RouterConfigDto,
};

use crate::icons::{agent_icon_path, provider_icon_path};
use crate::orrery::math::{AgentTakeoverMode, NodeStatus};
use crate::orrery::spring::VernierSpring;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::{MotionTokens, px_to_rems};
use crate::ui::components::{
    AgentChip, AgentChipState, AgentStrip, DetailDrawer, FilterInput, KeySegmentState, ListRow,
    MeterSegments, OverflowTooltipText, PageHead, PageHeadKv, SegmentItem, SegmentedUnderline,
    StatusTone, VernierScaleView, VernierTone, ZpButton, ZpButtonVariant, ZpCheckbox, ZpInput,
    compact_latency_ms, strip_model_display_noise,
};
use crate::ui::shell::NavTab;
use crate::ui::state::{
    CustomProviderDraft, DangerAction, DesktopModel, DesktopStore, EVENT_LIT_DURATION_MS,
    OAuthFlowStage, QUOTA_WARN_REMAINING_PCT, agent_short_label,
};
use crate::ui::state_models::{normalize_std_protocol, split_remote_node_model};

const MODELS_KEY_CONTEXT: &str = "ZenPieModels";
const MODELS_CONTROL_KEY_CONTEXT: &str = "ZenPieModelsControl";

/// 列表行大号计量竖条单行最大段数，防止 16 把 Key 极限场景挤偏右侧列。
const MAX_VISIBLE_METER_SEGMENTS: usize = 8;

/// 列表行 Agent 条单行最大图标数，超出时改为 3 图标 + `+N` 避免挤偏右侧配额列。
const MAX_VISIBLE_AGENT_ICONS: usize = 4;

/// 游标刻度尺标准刻度数（与 `DESIGN.md` 与 HTML Demo 对齐）。
const QUOTA_VERNIER_TICKS: usize = 20;

/// 窄视口（`< 1040px`）游标刻度尺紧凑刻度数，为右侧精确读数保留充裕水平余量。
const QUOTA_VERNIER_COMPACT_TICKS: usize = 16;

/// 窄视口切换紧凑游标刻度的阈值（像素）。
const COMPACT_VERNIER_VIEWPORT_THRESHOLD_PX: f32 = 1040.0;

/// 模型预览列降级为 `"{n} 模型"` 紧凑计数的宽度阈值（像素）。
const MODELS_COL_COMPACT_THRESHOLD_PX: f32 = 96.0;

/// `ListRow` 固定壳体开销：左右 `24px` 边距 + `17px` 图标 + `16px` 间距 + `220px` 名称列 + `16px` 间距 + `16px` 行尾间距。
const LIST_ROW_FIXED_OVERHEAD_PX: f32 = 48.0 + 17.0 + 16.0 + 220.0 + 16.0 + 16.0;

/// 列表行各列固定宽度与间距预算（像素），确保 `960px` 最小窗口总行宽 `<= 960px` 零裁切。
const METER_COL_WIDTH_PX: f32 = 152.0;
const AGENTS_COL_WIDTH_PX: f32 = 108.0;
const QUOTA_COL_WIDTH_PX: f32 = 148.0;
const QUOTA_COL_WIDE_WIDTH_PX: f32 = 160.0;
const LATENCY_COL_WIDTH_PX: f32 = 60.0;
const CHEVRON_COL_WIDTH_PX: f32 = 16.0;
const ROW_COL_GAP_PX: f32 = 12.0;
const ROW_RIGHT_SAFETY_MARGIN_PX: f32 = 4.0;

/// 移除供应商二次确认自动解除时长（毫秒）。
const REMOVE_PROVIDER_ARM_TIMEOUT_MS: u64 = 4_000;

/// 单帧步进最大 `dt`（秒），防止窗口长期切到后台恢复后弹簧瞬跳。
const MAX_FRAME_DT_SECS: f64 = 0.05;

/// 列表行响应式列宽预算（`960px` 零裁切、`1400px` 铺满，永不截断精确数字）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PoolRowColumnBudget {
    pub meter_col_px: f32,
    pub agents_col_px: f32,
    pub quota_col_px: f32,
    pub latency_col_px: f32,
    pub models_col_px: f32,
    pub vernier_ticks: usize,
    pub vernier_major_every: usize,
    pub compact_models_count: bool,
}

impl PoolRowColumnBudget {
    /// 根据当前视口宽度计算列表行各列预算。
    pub(crate) fn for_viewport(viewport_w_px: f32) -> Self {
        let (vernier_ticks, vernier_major_every, quota_col_px) =
            if viewport_w_px < COMPACT_VERNIER_VIEWPORT_THRESHOLD_PX {
                (QUOTA_VERNIER_COMPACT_TICKS, 4, QUOTA_COL_WIDTH_PX)
            } else {
                (QUOTA_VERNIER_TICKS, 5, QUOTA_COL_WIDE_WIDTH_PX)
            };
        let fixed_without_models = LIST_ROW_FIXED_OVERHEAD_PX
            + METER_COL_WIDTH_PX
            + ROW_COL_GAP_PX
            + AGENTS_COL_WIDTH_PX
            + ROW_COL_GAP_PX
            + quota_col_px
            + LATENCY_COL_WIDTH_PX
            + ROW_COL_GAP_PX
            + ROW_COL_GAP_PX
            + CHEVRON_COL_WIDTH_PX;
        let models_col_px =
            (viewport_w_px - fixed_without_models - ROW_RIGHT_SAFETY_MARGIN_PX).clamp(64.0, 440.0);
        Self {
            meter_col_px: METER_COL_WIDTH_PX,
            agents_col_px: AGENTS_COL_WIDTH_PX,
            quota_col_px,
            latency_col_px: LATENCY_COL_WIDTH_PX,
            models_col_px,
            vernier_ticks,
            vernier_major_every,
            compact_models_count: models_col_px < MODELS_COL_COMPACT_THRESHOLD_PX,
        }
    }

    /// 计算该预算下整行实际占用宽度（像素，含 `ListRow` 左右 `24px` 边距与全部列间距）。
    #[cfg(test)]
    pub(crate) fn total_row_width_px(&self) -> f32 {
        LIST_ROW_FIXED_OVERHEAD_PX
            + self.meter_col_px
            + ROW_COL_GAP_PX
            + self.agents_col_px
            + ROW_COL_GAP_PX
            + self.quota_col_px
            + self.latency_col_px
            + ROW_COL_GAP_PX
            + self.models_col_px
            + ROW_COL_GAP_PX
            + CHEVRON_COL_WIDTH_PX
    }
}

actions!(
    zenpie_models,
    [
        SelectPrevPool,
        SelectNextPool,
        OpenSelectedPoolDrawer,
        CloseModelsDrawer,
        FocusModelsSearch,
    ]
);

/// 注册模型页键盘导航快捷键（`↑` / `↓` / `Enter` / `Esc` / `/`）。
pub fn bind_models_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevPool, Some(MODELS_KEY_CONTEXT)),
        KeyBinding::new("down", SelectNextPool, Some(MODELS_KEY_CONTEXT)),
        KeyBinding::new(
            "enter",
            OpenSelectedPoolDrawer,
            Some("ZenPieModels && !Input && !ZenPieModelsControl"),
        ),
        KeyBinding::new("escape", CloseModelsDrawer, Some(MODELS_KEY_CONTEXT)),
        KeyBinding::new("/", FocusModelsSearch, Some("ZenPieModels && !Input")),
    ]);
}

fn register_test_target<E: gpui_kit::TestSupportExt + IntoElement>(el: E) -> gpui_kit::AnyElement {
    el.test_support().into_any_element()
}

#[inline]
fn inset_focus_shadow(color: Hsla, width: Pixels) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.0), px(0.0), color)
            .blur_radius(px(0.0))
            .spread_radius(width)
            .inset(),
    ]
}

fn oauth_method_label(method: &str) -> &'static str {
    match method.trim().to_ascii_lowercase().as_str() {
        "oauth_device" | "device_code" => "设备码登录",
        "subscription" => "订阅授权",
        _ => "浏览器授权",
    }
}

// ============================================================================
// 纯领域派生与格式化辅助函数
// ============================================================================

/// 单个供应商密钥池在列表行与抽屉中的配额派生视图。
#[derive(Debug, Clone, PartialEq)]
pub enum PoolQuotaDisplay {
    /// 成功获取到配额或余额快照。
    Ok {
        /// 主受限窗口的剩余百分比（`0.0..=100.0`）。
        remaining_pct: f64,
        /// 已用百分比（`> 100.0` 时表示超限）。
        used_pct: f64,
        /// 归一化到 `0.0..=1.0` 的游标刻度位置。
        normalized: f32,
        /// 是否低于 `45%` 警示阈值或已超限。
        is_low: bool,
        /// 是否已超过 100% 额度上限。
        is_over_limit: bool,
        /// 列表行 / 抽屉配额数值读数（如 `"66%"`、`"32%"`、`"已用 142%（超限）"`）。
        readout: String,
        /// 主受限窗口名称（如 `"5 小时"`）。
        primary_window_name: Option<String>,
        /// 余额展示文本（如 `"$78.40"`）。
        balance_display: Option<String>,
        /// 告警提示（如有）。
        warning: Option<String>,
        /// 探测延迟（毫秒）。
        latency_ms: u64,
    },
    /// 供应商不支持配额查询。
    Unsupported(String),
    /// 尚未配置配额查询密钥。
    Unconfigured(String),
    /// 上游配额查询失败。
    Error(String),
    /// 尚未有配额快照条目。
    Missing,
}

/// 抽屉「路由到这里」分区中的单条模型路由记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolRouteEntry {
    /// 逻辑模型 ID。
    pub model_id: String,
    /// 备用供应商展示名（无备用时为 `None`）。
    pub fallback_label: Option<String>,
    /// 当前通过该模型路由到此池的已接管 Agent（`(agent_id, display_name)`）。
    pub agents: Vec<(String, String)>,
}

/// 44px 页面内输入条的解析结果（不暴露完整明文密钥）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeParseResult {
    /// 推测命中的供应商 / 密钥池标识（如有）。
    pub provider_hint: Option<String>,
    /// 已脱敏的密钥摘要（如 `sk-ant…9f2a`）。
    pub masked_key: String,
}

/// 统计全部密钥池的 `(可用健康密钥数, 总密钥数)`。
pub fn aggregate_key_counts(model: &DesktopModel) -> (usize, usize) {
    aggregate_key_counts_excluding(model, &BTreeSet::new())
}

fn aggregate_key_counts_excluding(
    model: &DesktopModel,
    removed_pools: &BTreeSet<String>,
) -> (usize, usize) {
    model
        .keypools()
        .iter()
        .filter(|pool| !removed_pools.contains(&pool.pool))
        .fold((0usize, 0usize), |(ok_acc, total_acc), pool| {
            let (ok, total) = model.pool_available_key_counts(pool);
            (ok_acc + ok, total_acc + total)
        })
}

/// 检查是否存在任意一把处于 429 限流状态的密钥（用于 PageHead 主读数转 `warn`）。
pub fn has_any_rate_limited_key(model: &DesktopModel) -> bool {
    has_any_rate_limited_key_excluding(model, &BTreeSet::new())
}

fn has_any_rate_limited_key_excluding(
    model: &DesktopModel,
    removed_pools: &BTreeSet<String>,
) -> bool {
    model
        .keypools()
        .iter()
        .filter(|pool| !removed_pools.contains(&pool.pool))
        .any(|pool| {
            model
                .pool_meter_segments(pool)
                .into_iter()
                .any(|seg| matches!(seg, KeySegmentState::RateLimited))
        })
}

/// 派生页头协议引擎摘要文本（区分内置 4 协议与外部独占协议插件，零 `·` 拼接）。
pub fn protocol_engine_summary(status: &ProtocolStatus) -> SharedString {
    match status.active_plugin.as_deref().map(str::trim) {
        None | Some("") | Some("protocol-core") => SharedString::from("内置 4 协议"),
        Some(plugin_id) => SharedString::from(format!("外部插件 {plugin_id}")),
    }
}

/// 派生当前协议引擎支持的协议集合（未声明时回退内置 4 协议）。
pub fn protocol_supported_list(status: &ProtocolStatus) -> Vec<String> {
    if let Some(caps) = &status.capabilities
        && !caps.protocols.is_empty()
    {
        return caps.protocols.clone();
    }
    vec![
        "openai_chat".to_string(),
        "openai_responses".to_string(),
        "anthropic".to_string(),
        "gemini".to_string(),
    ]
}

/// 将策略编码映射为正式中文文案。
pub fn strategy_label(strategy: &str) -> SharedString {
    if strategy.eq_ignore_ascii_case("failover") {
        SharedString::from("故障转移")
    } else if strategy.eq_ignore_ascii_case("round_robin") {
        SharedString::from("均衡轮询")
    } else if strategy.trim().is_empty() {
        SharedString::from("故障转移")
    } else {
        SharedString::from(strategy.to_string())
    }
}

/// 派生全局路由策略高亮态（当所有可见池均采用 `round_robin` 时为 `"round_robin"`，否则 `"failover"`）。
pub fn derive_global_strategy(
    model: &DesktopModel,
    removed_pools: &BTreeSet<String>,
) -> &'static str {
    let mut any = false;
    let mut all_round_robin = true;
    for pool in model
        .keypools()
        .iter()
        .filter(|p| !removed_pools.contains(&p.pool))
    {
        any = true;
        if !pool.strategy.eq_ignore_ascii_case("round_robin") {
            all_round_robin = false;
            break;
        }
    }
    if any && all_round_robin {
        "round_robin"
    } else {
        "failover"
    }
}

/// 将单把 API Key 的计量段状态映射为非色彩文字线索与语义色调（零 `·` 拼接）。
pub fn key_segment_cue(
    state: KeySegmentState,
    cooldown_secs: Option<u64>,
) -> (SharedString, StatusTone) {
    match state {
        KeySegmentState::Active => (SharedString::from("承接请求"), StatusTone::Neutral),
        KeySegmentState::Standby => (SharedString::from("备用"), StatusTone::Neutral),
        KeySegmentState::Disabled => (SharedString::from("已停用"), StatusTone::Neutral),
        KeySegmentState::RateLimited => {
            let text = match cooldown_secs.filter(|&s| s > 0) {
                Some(secs) => format!("429 限流 {secs}s"),
                None => "429 限流".to_string(),
            };
            (SharedString::from(text), StatusTone::Warn)
        }
        KeySegmentState::Error => (SharedString::from("异常"), StatusTone::Err),
    }
}

/// 派生密钥池的状态徽标文案与色调（严格遵守 `The Second Cue Rule`）。
pub fn pool_status_badge(
    model: &DesktopModel,
    pool: &PoolStatus,
    is_used: bool,
) -> (SharedString, StatusTone) {
    let segments = model.pool_meter_segments(pool);
    match model.pool_status_tone(pool) {
        NodeStatus::Err => (SharedString::from("密钥异常"), StatusTone::Err),
        NodeStatus::Warn => {
            if segments
                .iter()
                .any(|s| matches!(s, KeySegmentState::RateLimited))
            {
                (SharedString::from("429 限流"), StatusTone::Warn)
            } else {
                (SharedString::from("配额偏低"), StatusTone::Warn)
            }
        }
        NodeStatus::Neutral | NodeStatus::Live => {
            if pool.keys.is_empty() {
                (SharedString::from("未配置密钥"), StatusTone::Neutral)
            } else if !is_used {
                (SharedString::from("未使用"), StatusTone::Neutral)
            } else {
                (SharedString::from("运行正常"), StatusTone::Neutral)
            }
        }
    }
}

/// 提取供应商上游 Host 展示文本（去除 `https://` 与尾部 `/`，如 `api.anthropic.com`、`zenmux.ai/api/v1`）。
pub fn pool_host(model: &DesktopModel, pool: &PoolStatus) -> String {
    let cap = model
        .provider_capabilities()
        .iter()
        .find(|p| p.plugin_id == pool.plugin && p.provider_id == pool.pool)
        .or_else(|| {
            model
                .provider_capabilities()
                .iter()
                .find(|p| p.provider_id == pool.pool)
        });

    let strip_url = |raw: &str| -> Option<String> {
        let stripped = raw
            .trim()
            .strip_prefix("https://")
            .or_else(|| raw.trim().strip_prefix("http://"))
            .unwrap_or(raw.trim())
            .trim_end_matches('/');
        (!stripped.is_empty()).then(|| stripped.to_string())
    };

    if let Some(url) = cap.and_then(|c| c.default_base_url.as_deref())
        && let Some(host) = strip_url(url)
    {
        return host;
    }
    if let Some(inst) = model.find_provider_std_instance(&pool.pool)
        && let Some(host) = strip_url(&inst.base_url)
    {
        return host;
    }
    pool.pool.clone()
}

/// 派生抽屉 `cp-meta` 协议列展示文案。
pub fn pool_protocol_label(model: &DesktopModel, pool: &PoolStatus) -> String {
    let cap_protocols: Option<&[String]> = model
        .provider_capabilities()
        .iter()
        .find(|p| p.plugin_id == pool.plugin && p.provider_id == pool.pool)
        .or_else(|| {
            model
                .provider_capabilities()
                .iter()
                .find(|p| p.provider_id == pool.pool)
        })
        .map(|c| c.protocols.as_slice())
        .filter(|p| !p.is_empty());

    let model_protocols: Option<&[String]> =
        find_pool_models_entry(model, pool).and_then(|entry| {
            if entry.protocols.is_empty() {
                None
            } else {
                Some(entry.protocols.as_slice())
            }
        });

    let Some(protos) = cap_protocols.or(model_protocols) else {
        if let Some(inst) = model.find_provider_std_instance(&pool.pool) {
            return match inst.protocol.as_str() {
                "anthropic" => "Anthropic Messages".to_string(),
                "gemini" => "Gemini API".to_string(),
                _ => "OpenAI 兼容".to_string(),
            };
        }
        return "OpenAI 兼容".to_string();
    };

    if protos.len() == 1 {
        return match protos[0].as_str() {
            "anthropic" => "Anthropic Messages".to_string(),
            "openai_chat" => "OpenAI 兼容".to_string(),
            "openai_responses" => "OpenAI Responses".to_string(),
            "gemini" => "Gemini API".to_string(),
            other => other.to_string(),
        };
    }

    let mut labels = Vec::with_capacity(protos.len());
    for proto in protos {
        let short = match proto.as_str() {
            "anthropic" => "Anthropic",
            "openai_chat" => "OpenAI",
            "openai_responses" => "Responses",
            "gemini" => "Gemini",
            other => other,
        };
        if !labels.iter().any(|existing| existing == &short) {
            labels.push(short);
        }
    }
    labels.join(" / ")
}

/// 推导单个密钥池的首字延迟（毫秒）：优先活跃追踪 TTFT，其次健康密钥延迟、模型目录探测延迟、配额延迟。
pub fn pool_latency_ms(
    model: &DesktopModel,
    pool: &PoolStatus,
    probed_override: Option<u64>,
) -> Option<u64> {
    if let Some(ms) = probed_override.filter(|&v| v > 0) {
        return Some(ms);
    }

    // 1. 来自近期真实推理追踪的 TTFT
    let pool_lower = pool.pool.to_ascii_lowercase();
    let mut trace_sum = 0u64;
    let mut trace_cnt = 0u64;
    for row in model.trace_rows() {
        if row.kind != "inference" {
            continue;
        }
        let prov_lower = row.provider.to_ascii_lowercase();
        let matches = prov_lower == pool_lower
            || (!prov_lower.is_empty()
                && (pool_lower.starts_with(&prov_lower) || prov_lower.starts_with(&pool_lower)));
        if matches && let Some(ttft) = row.ttft_ms.filter(|&v| v > 0) {
            trace_sum = trace_sum.saturating_add(ttft);
            trace_cnt += 1;
        }
    }
    if let Some(avg) = trace_sum
        .saturating_add(trace_cnt / 2)
        .checked_div(trace_cnt)
    {
        return Some(avg);
    }

    // 2. 启用密钥的平均连通测试延迟
    let mut key_sum = 0u64;
    let mut key_cnt = 0u64;
    for key in &pool.keys {
        let Some(meta) = model.key_meta(&pool.plugin, &pool.pool, key.id) else {
            continue;
        };
        if !meta.disabled
            && let Some(ms) = meta.latency_ms.filter(|&v| v > 0)
        {
            key_sum = key_sum.saturating_add(ms);
            key_cnt += 1;
        }
    }
    if let Some(avg) = key_sum.saturating_add(key_cnt / 2).checked_div(key_cnt) {
        return Some(avg);
    }

    // 3. 供应商模型目录拉取延迟
    if let Some(entry) = find_pool_models_entry(model, pool)
        && entry.latency_ms > 0
    {
        return Some(entry.latency_ms);
    }

    // 4. 供应商配额探测延迟
    if let Some(entry) = find_pool_quota_entry(model, pool)
        && entry.latency_ms > 0
    {
        return Some(entry.latency_ms);
    }

    None
}

/// 聚合页头「首字延迟」均值（优先取在用供应商，若均未使用则回退全部池）。
pub fn aggregate_first_token_latency_ms(
    model: &DesktopModel,
    probed: &BTreeMap<String, u64>,
    removed_pools: &BTreeSet<String>,
) -> Option<u64> {
    let active_latencies: Vec<u64> = model
        .keypools()
        .iter()
        .filter(|p| !removed_pools.contains(&p.pool) && model.is_pool_used(&p.pool))
        .filter_map(|p| pool_latency_ms(model, p, probed.get(&p.pool).copied()))
        .collect();

    let source = if !active_latencies.is_empty() {
        active_latencies
    } else {
        model
            .keypools()
            .iter()
            .filter(|p| !removed_pools.contains(&p.pool))
            .filter_map(|p| pool_latency_ms(model, p, probed.get(&p.pool).copied()))
            .collect()
    };

    let count = source.len() as u64;
    let sum: u64 = source.into_iter().sum();
    sum.saturating_add(count / 2).checked_div(count)
}

/// 紧凑格式化毫秒延迟（`< 10_000ms` 显示 `"{ms}ms"`，`>= 10_000ms` 转为 `"{:.1}s"`，永不截断精确数字）。
#[inline]
fn format_latency_compact(ms: u64) -> String {
    compact_latency_ms(ms.min(u64::from(u32::MAX)) as u32)
}

/// 紧凑格式化单把密钥的今日请求次数（大数自动转为 `K` / `M`，永不截断或溢出固定列）。
#[inline]
fn format_request_count(requests: u64) -> String {
    if requests == 0 {
        "—".to_string()
    } else if requests >= 1_000_000 {
        format!("{:.1}M 次", requests as f64 / 1_000_000.0)
    } else if requests >= 10_000 {
        format!("{:.1}K 次", requests as f64 / 1_000.0)
    } else {
        format!("{requests} 次")
    }
}

/// 为列表行第 6 列生成去噪模型预览与完整悬停提示（零 `·` 拼接）。
pub fn pool_models_preview(model: &DesktopModel, pool: &PoolStatus) -> (String, Option<String>) {
    pool_models_preview_for_budget(model, pool, false)
}

/// 按列宽预算生成第 6 列模型展示文本：
/// - `compact_count == true`（列宽 `< 96px`）时降级为紧凑计数 `"{n} 模型"`，避免半词截断（如 `"son…"`）；
/// - 否则使用 `strip_model_display_noise` 去除共享供应商前缀与日期后缀；
/// - 返回的第二个元素为完整原始模型清单，供 `OverflowTooltipText` 仅在溢出或精简时提示。
pub(crate) fn pool_models_preview_for_budget(
    model: &DesktopModel,
    pool: &PoolStatus,
    compact_count: bool,
) -> (String, Option<String>) {
    let Some(entry) = find_pool_models_entry(model, pool) else {
        return (String::new(), None);
    };
    if entry.models.is_empty() {
        return (String::new(), None);
    }

    let enabled: Vec<&str> = entry
        .models
        .iter()
        .filter(|m| m.enabled)
        .map(|m| m.id.as_str())
        .collect();
    let list: Vec<&str> = if enabled.is_empty() {
        entry.models.iter().map(|m| m.id.as_str()).collect()
    } else {
        enabled
    };

    let full_tooltip = list.join(", ");
    if compact_count {
        return (format!("{} 模型", list.len()), Some(full_tooltip));
    }

    let mut parts: Vec<String> = list
        .iter()
        .take(3)
        .map(|id| strip_model_display_noise(id, Some(&pool.pool)))
        .collect();
    if list.len() > 3 {
        parts.push(format!("+{}", list.len() - 3));
    }
    (parts.join("  "), Some(full_tooltip))
}

/// 派生抽屉「路由到这里」分区的模型、备用供应商及使用中的 Agent 列表。
pub fn pool_routed_routes(model: &DesktopModel, pool_name: &str) -> Vec<PoolRouteEntry> {
    let router = model.router_config();
    let managed = model.managed_agents();
    let mut entries = Vec::new();

    for route in &router.routes {
        let Some(pos) = route
            .candidates
            .iter()
            .position(|c| c.pool.as_deref().or(c.provider.as_deref()) == Some(pool_name))
        else {
            continue;
        };

        // 优先取当前池之后的下一个备用候选，否则取其他候选
        let fallback_pool = route
            .candidates
            .iter()
            .skip(pos + 1)
            .chain(route.candidates.iter().take(pos))
            .filter_map(|c| c.pool.as_deref().or(c.provider.as_deref()))
            .find(|&p| p != pool_name);
        let fallback_label = fallback_pool.map(|p| model.pool_label(p));

        let mut agents = Vec::new();
        for agent in &managed {
            let eff_model = agent
                .policy
                .default_model
                .as_deref()
                .or(router.default_route.as_deref());
            let Some(raw_model) = eff_model else {
                continue;
            };
            let resolved = router
                .aliases
                .get(raw_model)
                .map_or(raw_model, String::as_str);
            if resolved == route.name || raw_model == route.name {
                agents.push((agent.agent_id.clone(), agent.name.clone()));
            }
        }

        entries.push(PoolRouteEntry {
            model_id: route.name.clone(),
            fallback_label,
            agents,
        });
    }

    entries
}

/// 组装移除供应商时的实时影响提示文案（武装态底部栏展示）。
pub fn build_remove_provider_impact(routes: &[PoolRouteEntry]) -> String {
    let mut notes = Vec::new();
    let mut seen_agents = BTreeSet::new();

    for route in routes {
        for (agent_id, agent_name) in &route.agents {
            if !seen_agents.insert(agent_id.clone()) {
                continue;
            }
            let note = match &route.fallback_label {
                Some(fb) => format!("{agent_name} 将改用备用 {fb}"),
                None => format!("{agent_name} 将没有可用模型"),
            };
            notes.push(note);
        }
    }

    if notes.is_empty() {
        "没有 Agent 依赖这个供应商".to_string()
    } else {
        notes.join("；")
    }
}

/// 按真实网关持久化优先级 `(priority, id)` 投影单池密钥与对应计量竖条段状态。
fn ordered_keys_and_segments(
    model: &DesktopModel,
    pool: &PoolStatus,
) -> Vec<(PoolKeyStatus, KeySegmentState)> {
    let base_segments = model.pool_meter_segments(pool);
    let mut pairs: Vec<(PoolKeyStatus, KeySegmentState)> =
        pool.keys.iter().cloned().zip(base_segments).collect();
    pairs.sort_by_key(|(k, _)| (k.priority, k.id));
    pairs
}

/// 内部解析 44px 页面内输入条：返回脱敏展示结果与待加密写入的原始密钥明文。
fn parse_intake_with_secret(raw: &str) -> Option<(IntakeParseResult, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 提取可能的 token（支持 KEY=VALUE、Bearer <token>、引号包裹或裸密钥）
    let mut candidate: Option<String> = None;
    for line in trimmed.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if let Some((_, rhs)) = l.split_once('=') {
            let cleaned = rhs
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim_end_matches(';');
            if !cleaned.is_empty() {
                candidate = Some(cleaned.to_string());
                break;
            }
        }
        for tok in l.split_whitespace() {
            let clean = tok
                .trim_matches('"')
                .trim_matches('\'')
                .trim_end_matches('\\');
            if clean.starts_with("sk-")
                || clean.starts_with("zm-")
                || clean.starts_with("mm-")
                || clean.starts_with("AIza")
            {
                candidate = Some(clean.to_string());
                break;
            }
        }
        if candidate.is_some() {
            break;
        }
    }

    let token = candidate.unwrap_or_else(|| {
        trimmed
            .split_whitespace()
            .last()
            .unwrap_or(trimmed)
            .trim_matches('"')
            .trim_matches('\'')
            .to_string()
    });
    if token.is_empty() {
        return None;
    }

    let upper = trimmed.to_ascii_uppercase();
    let lower_tok = token.to_ascii_lowercase();
    let provider_hint = if lower_tok.starts_with("sk-ant")
        || upper.contains("ANTHROPIC")
        || trimmed.contains("api.anthropic.com")
    {
        Some("anthropic".to_string())
    } else if lower_tok.starts_with("sk-zm")
        || lower_tok.starts_with("zm-")
        || upper.contains("ZENMUX")
        || trimmed.contains("zenmux.ai")
    {
        Some("zenmux-builder".to_string())
    } else if lower_tok.starts_with("mm-")
        || upper.contains("MINIMAX")
        || trimmed.contains("minimaxi.com")
    {
        Some("minimax-cn".to_string())
    } else if lower_tok.starts_with("sk-ds")
        || upper.contains("DEEPSEEK")
        || trimmed.contains("api.deepseek.com")
    {
        Some("deepseek".to_string())
    } else if token.starts_with("AIza")
        || upper.contains("GEMINI")
        || trimmed.contains("generativelanguage.googleapis.com")
    {
        Some("gemini".to_string())
    } else if lower_tok.starts_with("sk-")
        || upper.contains("OPENAI")
        || trimmed.contains("api.openai.com")
    {
        Some("openai".to_string())
    } else {
        None
    };

    let result = IntakeParseResult {
        provider_hint,
        masked_key: mask_secret_preview(&token),
    };
    Some((result, token))
}

/// 解析 44px 页面内输入条粘贴的 API Key、`curl` 命令或 `.env` 片段（脱敏返回，绝不回显明文）。
pub fn parse_intake_input(raw: &str) -> Option<IntakeParseResult> {
    parse_intake_with_secret(raw).map(|(res, _)| res)
}

fn mask_secret_preview(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 8 {
        "••••".to_string()
    } else {
        let prefix: String = chars[..4].iter().collect();
        let suffix: String = chars[chars.len() - 4..].iter().collect();
        format!("{prefix}…{suffix}")
    }
}

/// 根据 1.4s `event_lit_intensity`（`1.0 -> 0.0`）按 `ease-out` 曲线平滑混色（`reduced_motion` 直接返回基色）。
pub fn blend_event_lit_color(
    base: Hsla,
    live_fg: Hsla,
    intensity: f32,
    motion: &MotionTokens,
    reduced_motion: bool,
) -> Hsla {
    if reduced_motion || intensity <= 0.0 {
        return base;
    }
    let progress = (1.0 - intensity).clamp(0.0, 1.0);
    let eased_remaining = (1.0 - motion.gpui_ease_out().sample(progress)).clamp(0.0, 1.0);
    base.blend(live_fg.alpha(eased_remaining))
}

/// 查找密钥池对应的配额条目。
fn find_pool_quota_entry<'a>(
    model: &'a DesktopModel,
    pool: &PoolStatus,
) -> Option<&'a ProviderQuotaEntry> {
    model
        .provider_quotas()
        .entries
        .iter()
        .find(|e| e.plugin_id == pool.plugin && e.provider_id == pool.pool)
        .or_else(|| {
            model
                .provider_quotas()
                .entries
                .iter()
                .find(|e| e.provider_id == pool.pool)
        })
}

/// 查找密钥池对应的供应商模型目录条目。
fn find_pool_models_entry<'a>(
    model: &'a DesktopModel,
    pool: &PoolStatus,
) -> Option<&'a ProviderModelsEntry> {
    model
        .provider_models()
        .providers
        .iter()
        .find(|e| e.plugin_id == pool.plugin && (e.pool == pool.pool || e.provider_id == pool.pool))
        .or_else(|| {
            model
                .provider_models()
                .providers
                .iter()
                .find(|e| e.pool == pool.pool || e.provider_id == pool.pool)
        })
}

/// 选取最受限的主配额窗口（优先非 `aside` 窗口，按使用率最高排序）。
fn select_primary_quota_window(windows: &[ProviderQuotaWindow]) -> Option<&ProviderQuotaWindow> {
    let pick_from = |only_primary: bool| {
        windows
            .iter()
            .filter(|w| (!only_primary || !w.aside) && w.usage_percent.is_some())
            .max_by(|a, b| {
                let ua = a.usage_percent.unwrap_or(0.0);
                let ub = b.usage_percent.unwrap_or(0.0);
                ua.total_cmp(&ub)
            })
    };
    pick_from(true).or_else(|| pick_from(false))
}

/// 从 `DesktopModel` 派生指定密钥池的配额展示模型。
pub fn derive_pool_quota(model: &DesktopModel, pool: &PoolStatus) -> PoolQuotaDisplay {
    let Some(entry) = find_pool_quota_entry(model, pool) else {
        return PoolQuotaDisplay::Missing;
    };
    match entry.status {
        ProviderQuotaStatus::Unsupported => PoolQuotaDisplay::Unsupported(
            entry
                .message
                .clone()
                .unwrap_or_else(|| "无配额接口".to_string()),
        ),
        ProviderQuotaStatus::Unconfigured => PoolQuotaDisplay::Unconfigured(
            entry
                .message
                .clone()
                .unwrap_or_else(|| "未配置配额密钥".to_string()),
        ),
        ProviderQuotaStatus::Error => PoolQuotaDisplay::Error(
            entry
                .message
                .clone()
                .unwrap_or_else(|| "配额查询失败".to_string()),
        ),
        ProviderQuotaStatus::Ok => {
            let Some(snapshot) = &entry.quota else {
                return PoolQuotaDisplay::Missing;
            };
            let primary = select_primary_quota_window(&snapshot.windows);
            if let Some(window) = primary {
                let used_pct = window.usage_percent.unwrap_or(0.0);
                let remaining_pct = (100.0 - used_pct).clamp(0.0, 100.0);
                let normalized = (remaining_pct / 100.0).clamp(0.0, 1.0) as f32;
                let is_over_limit = used_pct > 100.0;
                let is_low = remaining_pct < QUOTA_WARN_REMAINING_PCT || is_over_limit;
                let readout = if is_over_limit {
                    format!("已用 {:.0}%（超限）", used_pct)
                } else {
                    format!("{:.0}%", remaining_pct)
                };
                PoolQuotaDisplay::Ok {
                    remaining_pct,
                    used_pct,
                    normalized,
                    is_low,
                    is_over_limit,
                    readout,
                    primary_window_name: if window.name.trim().is_empty() {
                        None
                    } else {
                        Some(window.name.clone())
                    },
                    balance_display: snapshot.display.clone(),
                    warning: snapshot.warning.clone(),
                    latency_ms: entry.latency_ms,
                }
            } else if let Some(display) = &snapshot.display {
                let is_negative = snapshot.balance.is_some_and(|b| b < 0.0);
                PoolQuotaDisplay::Ok {
                    remaining_pct: if is_negative { 0.0 } else { 100.0 },
                    used_pct: if is_negative { 100.0 } else { 0.0 },
                    normalized: if is_negative { 0.0 } else { 1.0 },
                    is_low: is_negative,
                    is_over_limit: is_negative,
                    readout: display.clone(),
                    primary_window_name: None,
                    balance_display: Some(display.clone()),
                    warning: snapshot.warning.clone(),
                    latency_ms: entry.latency_ms,
                }
            } else {
                PoolQuotaDisplay::Missing
            }
        }
        _ => PoolQuotaDisplay::Missing,
    }
}

/// 投影路由到指定密钥池的已接管 Agent 单色 SVG 芯片序列（只含真正路由至此池的 Agent，未路由的不占位）。
pub fn pool_routed_agent_chips(model: &DesktopModel, pool_name: &str) -> Vec<AgentChip> {
    let scene = model.orrery_scene_input();
    let pool_map: BTreeMap<String, Vec<String>> = scene
        .agents
        .into_iter()
        .filter(|a| a.takeover == AgentTakeoverMode::Managed)
        .map(|a| (a.id, a.pool_ids))
        .collect();

    model
        .managed_agents()
        .into_iter()
        .filter(|agent| {
            pool_map
                .get(&agent.agent_id)
                .is_some_and(|pools| pools.iter().any(|p| p == pool_name))
        })
        .map(|agent| {
            AgentChip::new(
                agent.agent_id.clone(),
                agent_short_label(&agent.agent_id, &agent.name),
                agent.name.clone(),
                AgentChipState::Assigned,
            )
            .icon_path(agent_icon_path(&agent.agent_id))
        })
        .collect()
}

/// 投影模型页供应商行的可交互已接管 Agent 芯片序列（仅包含已接管 Agent，支持点击绑定供应商主模型并显示待写入态）。
pub fn pool_interactive_agent_chips(model: &DesktopModel, pool_name: &str) -> Vec<AgentChip> {
    let scene = model.orrery_scene_input();
    let pool_map: BTreeMap<String, Vec<String>> = scene
        .agents
        .into_iter()
        .filter(|a| a.takeover == AgentTakeoverMode::Managed)
        .map(|a| (a.id, a.pool_ids))
        .collect();

    model
        .managed_agents()
        .into_iter()
        .map(|agent| {
            let synced_default = model
                .synced_agent_policy(&agent.agent_id)
                .and_then(|p| p.default_model.as_deref());
            let current_default = agent.policy.default_model.as_deref();
            let model_changed = current_default != synced_default;

            let routed_by_default =
                current_default.is_some_and(|m| model.pool_matches_model(pool_name, m));
            let routed_by_scene = pool_map
                .get(&agent.agent_id)
                .is_some_and(|pools| pools.iter().any(|p| p == pool_name));
            let is_routed = if current_default.is_some() {
                routed_by_default || (!model_changed && routed_by_scene)
            } else {
                routed_by_scene
            };
            let was_synced_here =
                synced_default.is_some_and(|m| model.pool_matches_model(pool_name, m));

            let state = if is_routed {
                if agent.pending_sync && model_changed {
                    AgentChipState::PendingWrite
                } else {
                    AgentChipState::Assigned
                }
            } else if agent.pending_sync && model_changed && was_synced_here {
                AgentChipState::PendingRemove
            } else {
                AgentChipState::Unassigned
            };

            AgentChip::new(
                agent.agent_id.clone(),
                agent_short_label(&agent.agent_id, &agent.name),
                agent.name.clone(),
                state,
            )
            .icon_path(agent_icon_path(&agent.agent_id))
        })
        .collect()
}

/// 按筛选关键词过滤密钥池列表（严格保持原有顺序，绝不因状态变化重排）。
pub fn filter_pools<'a>(model: &'a DesktopModel, raw_query: &str) -> Vec<&'a PoolStatus> {
    let query = raw_query.trim().to_lowercase();
    if query.is_empty() {
        return model.keypools().iter().collect();
    }

    model
        .keypools()
        .iter()
        .filter(|pool| {
            let label = model.pool_label(&pool.pool).to_lowercase();
            let host = pool_host(model, pool).to_lowercase();
            let strategy_zh = strategy_label(&pool.strategy).to_lowercase();
            if pool.pool.to_lowercase().contains(&query)
                || label.contains(&query)
                || host.contains(&query)
                || pool.plugin.to_lowercase().contains(&query)
                || pool.strategy.to_lowercase().contains(&query)
                || strategy_zh.contains(&query)
            {
                return true;
            }
            if pool.keys.iter().any(|k| {
                k.label.to_lowercase().contains(&query) || k.masked.to_lowercase().contains(&query)
            }) {
                return true;
            }
            if let Some(entry) = find_pool_models_entry(model, pool)
                && entry.models.iter().any(|m| {
                    m.id.to_lowercase().contains(&query) || m.name.to_lowercase().contains(&query)
                })
            {
                return true;
            }
            false
        })
        .collect()
}

/// 按筛选关键词过滤完整可见供应商列表（含真实密钥池、自定义 `provider-std` 实例与 OAuth 供应商）。
fn filter_visible_pools(model: &DesktopModel, raw_query: &str) -> Vec<PoolStatus> {
    let all = model.visible_model_pools();
    let query = raw_query.trim().to_lowercase();
    if query.is_empty() {
        return all;
    }

    all.into_iter()
        .filter(|pool| {
            let label = model.resolve_pool_display_name(&pool.pool).to_lowercase();
            let host = pool_host(model, pool).to_lowercase();
            let strategy_zh = strategy_label(&pool.strategy).to_lowercase();
            if pool.pool.to_lowercase().contains(&query)
                || label.contains(&query)
                || host.contains(&query)
                || pool.plugin.to_lowercase().contains(&query)
                || pool.strategy.to_lowercase().contains(&query)
                || strategy_zh.contains(&query)
            {
                return true;
            }
            if pool.keys.iter().any(|k| {
                k.label.to_lowercase().contains(&query) || k.masked.to_lowercase().contains(&query)
            }) {
                return true;
            }
            if let Some(entry) = find_pool_models_entry(model, pool)
                && entry.models.iter().any(|m| {
                    m.id.to_lowercase().contains(&query) || m.name.to_lowercase().contains(&query)
                })
            {
                return true;
            }
            false
        })
        .collect()
}

/// 解析「全局最大上下文 Token 上限」输入（留空表示不限，支持 `128K` / `256k` / `1M` 或纯正整数）。
pub fn parse_context_cap_input(raw: &str) -> Result<Option<u64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let clean = trimmed.replace([',', '_', ' '], "");
    let lower = clean.to_ascii_lowercase();
    let parsed = if let Some(num) = lower.strip_suffix('k') {
        num.parse::<u64>().ok().and_then(|v| v.checked_mul(1_000))
    } else if let Some(num) = lower.strip_suffix('m') {
        num.parse::<u64>()
            .ok()
            .and_then(|v| v.checked_mul(1_000_000))
    } else {
        lower.parse::<u64>().ok()
    };
    match parsed {
        Some(v) if v > 0 => Ok(Some(v)),
        _ => Err("全局上下文上限必须为正整数（如 524288、200K），或留空表示不限".to_string()),
    }
}

/// 渲染远程节点来源标识：严格遵守单色服务器图标 + 等宽节点名（不着色、不加彩底）。
fn render_remote_node_marker(peer_id: &str, cx: &App) -> impl IntoElement + use<> {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);

    h_flex()
        .flex_shrink_0()
        .items_center()
        .gap(tokens.spacing.xs)
        .child(
            Icon::new(IconName::HardDrive)
                .size(px_to_rems(12.0))
                .text_color(c.ink_3),
        )
        .child(
            div()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.mono, &fonts)
                .child(peer_id.to_string()),
        )
}

/// 将上下文 / 输出 token 上限格式化为紧凑对齐文本（如 `200K`、`1M`）。
pub fn format_token_limit(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        if tokens.is_multiple_of(1_000_000) {
            format!("{}M", tokens / 1_000_000)
        } else {
            format!("{:.1}M", tokens as f64 / 1_000_000.0)
        }
    } else if tokens >= 1_000 {
        if tokens.is_multiple_of(1_000) {
            format!("{}K", tokens / 1_000)
        } else {
            format!("{:.1}K", tokens as f64 / 1_000.0)
        }
    } else {
        tokens.to_string()
    }
}

// ============================================================================
// ModelsView：GPUI 响应式页面视图
// ============================================================================

/// 抽屉内单把密钥的行内编辑模式（编辑备注或轮换密钥明文）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyInlineEditorMode {
    Label,
    RotateSecret,
}

/// 当前正在行内编辑的密钥目标状态。
#[derive(Debug, Clone, PartialEq, Eq)]
struct KeyInlineEditorState {
    plugin: String,
    pool: String,
    key_id: u64,
    mode: KeyInlineEditorMode,
    error: Option<String>,
}

/// ZenPie 桌面端模型与供应商页面视图。
///
/// 观察 [`DesktopStore`]，持有筛选框与页面内输入条 [`InputState`]、虚拟列表滚动句柄 [`UniformListScrollHandle`]、
/// 各池独立的 [`VernierSpring`] 物理指针与帧同步 `event_lit_intensity` 平滑褪色时钟；
/// 抽屉退场由 `base::Presence` 原生驱动，空闲态零后台定时任务；业务状态归属 [`DesktopStore`]。
pub struct ModelsView {
    store: Entity<DesktopStore>,
    focus_handle: FocusHandle,
    filter_input: Entity<InputState>,
    /// 页头筛选输入框是否处于展开态（默认折叠为安静的无边框放大镜图标按钮，点按或按 `/` 展开）。
    search_expanded: bool,
    /// 记录上一帧 `filter_input` 是否曾获得焦点，用于稳定检测失焦自动折叠。
    search_was_focused: bool,
    intake_input: Entity<InputState>,
    pool_list_scroll_handle: UniformListScrollHandle,
    /// 页面内输入条提交后的非挤压浮动反馈消息（点击浮层或继续输入时自动清除）。
    intake_feedback: Option<(String, StatusTone)>,
    /// 键盘 `↑`/`↓` 聚焦行标识（仅在抽屉打开或用户显式键盘导航时高亮，杜绝关闭态误高亮）。
    selected_pool: Option<String>,
    keyboard_nav_active: bool,
    /// 记录最近一次打开的抽屉池，供 `base::Presence` 在 180ms 滑出退场期间渲染退场内容。
    last_open_drawer_pool: Option<String>,
    /// 记录最近一次打开的自定义 `provider-std` 草稿，供退场动画渲染。
    last_custom_provider_draft: Option<CustomProviderDraft>,
    /// 各供应商配额游标刻度尺的二阶阻尼振子指针（范围 `0.0..=100.0`）。
    quota_springs: BTreeMap<String, VernierSpring>,
    /// 连通测试覆盖延迟（毫秒）。
    probed_latencies: BTreeMap<String, u64>,
    /// 抽屉底部「移除供应商」二次确认武装态（按 `Esc` 优先解除）。
    armed_remove_provider: Option<String>,
    remove_provider_arm_task: Option<Task<()>>,
    /// 编辑自定义 `provider-std` 抽屉底部的二次确认删除武装态。
    armed_delete_custom_provider: Option<String>,
    /// 离线演示模式下确认移除的供应商集合。
    removed_pools: BTreeSet<String>,
    /// 演示模式下的真实壁钟起点映射（驱动 `model.event_lit_intensity` 在 `--demo` 下同样 1.4s 平滑褪色）。
    demo_lit_wall_starts: BTreeMap<String, Instant>,
    /// 本地瞬时事件亮起时钟（例如抽屉内「测试连通」反馈）。
    local_lit_starts: BTreeMap<String, Instant>,
    last_observed_toast_id: Option<u64>,
    /// 上一动画帧时间戳（仅在弹簧运动或 1.4s 褪色期间通过 `window.request_animation_frame()` 帧同步推进，空闲态零定时器）。
    last_animation_tick: Option<Instant>,
    /// 抽屉「模型可见性」虚拟列表滚动句柄（支持 200+ 模型平滑滚动）。
    models_visibility_scroll_handle: UniformListScrollHandle,
    // ---- Batch 3 & Stage 2: OAuth / 自定义供应商 / 密钥行内添加与编辑 / 高级路由抽屉控件状态 ----
    add_key_open: bool,
    add_key_from_unmatched_intake: bool,
    add_key_target_pool: Option<(String, String)>,
    add_key_secret_input: Entity<InputState>,
    add_key_label_input: Entity<InputState>,
    add_key_error: Option<String>,
    oauth_callback_input: Entity<InputState>,
    oauth_copied_feedback: bool,
    custom_label_input: Entity<InputState>,
    custom_id_input: Entity<InputState>,
    custom_url_input: Entity<InputState>,
    custom_key_input: Entity<InputState>,
    custom_protocol_draft: String,
    key_inline_editor: Option<KeyInlineEditorState>,
    key_editor_input: Entity<InputState>,
    adv_default_route_input: Entity<InputState>,
    adv_alias_key_input: Entity<InputState>,
    adv_alias_target_input: Entity<InputState>,
    adv_max_context_input: Entity<InputState>,
    adv_router_draft: RouterConfigDto,
    adv_policy_draft: ModelPolicyDto,
    adv_error: Option<String>,
    adv_initialized: bool,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for ModelsView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelsView")
            .field("selected_pool", &self.selected_pool)
            .field("keyboard_nav_active", &self.keyboard_nav_active)
            .field("quota_springs_count", &self.quota_springs.len())
            .finish()
    }
}

impl ModelsView {
    /// 创建模型与供应商页面视图，并订阅 [`DesktopStore`] 与输入框变化。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选供应商或模型"));
        let intake_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("粘贴 API Key、curl 命令或 .env 配置")
        });
        let add_key_secret_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("粘贴 API Key")
        });
        let add_key_label_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("备注（可选，例如 生产主力）"));
        let oauth_callback_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("可选：粘贴浏览器回调授权码"));
        let custom_label_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如 DeepSeek 或公司内网网关"));
        let custom_id_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("小写字母、数字、- 或 _，例如 deepseek")
        });
        let custom_url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://api.deepseek.com/v1"));
        let custom_key_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("可选，保存后加密写入密钥池"));
        let key_editor_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入新备注或粘贴新 API Key"));
        let adv_default_route_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("留空表示不设全局默认路由"));
        let adv_alias_key_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("别名，例如 fast"));
        let adv_alias_target_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("目标模型，例如 gpt-5.4 或 hk-gpu/deepseek-r1")
        });
        let adv_max_context_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("留空表示不限制，例如 524288 或 200K")
        });

        let (
            initial_drawer,
            initial_springs,
            initial_toast_id,
            initial_router,
            initial_policy,
            initial_custom_draft,
        ) = {
            let model = store.read(cx).model();
            let mut springs = BTreeMap::new();
            for pool in model.keypools() {
                if let PoolQuotaDisplay::Ok { remaining_pct, .. } = derive_pool_quota(model, pool) {
                    springs.insert(pool.pool.clone(), VernierSpring::new(remaining_pct));
                }
            }
            (
                model.models_drawer_pool.clone(),
                springs,
                model.toast.as_ref().map(|t| t.id),
                model.router_config().clone(),
                model.model_policy().clone(),
                model.custom_provider_drawer().cloned(),
            )
        };

        let store_sub = cx.observe(&store, |this, store, cx| {
            this.sync_from_store(&store, cx);
            cx.notify();
        });
        let filter_sub = cx.observe(&filter_input, |this, _, cx| {
            this.ensure_valid_selection(cx);
            cx.notify();
        });
        let filter_event_sub = cx.subscribe_in(
            &filter_input,
            window,
            |this, _, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Blur)
                    && this.search_expanded
                    && this.filter_input.read(cx).value().trim().is_empty()
                {
                    this.search_expanded = false;
                    cx.notify();
                }
            },
        );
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
        let add_key_secret_sub = cx.subscribe_in(
            &add_key_secret_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.submit_add_key(window, cx);
                }
                InputEvent::Change if this.add_key_error.is_some() => {
                    this.add_key_error = None;
                    cx.notify();
                }
                _ => {}
            },
        );
        let add_key_label_sub = cx.subscribe_in(
            &add_key_label_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.submit_add_key(window, cx);
                }
                InputEvent::Change if this.add_key_error.is_some() => {
                    this.add_key_error = None;
                    cx.notify();
                }
                _ => {}
            },
        );
        let key_editor_sub = cx.subscribe_in(
            &key_editor_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.submit_key_inline_editor(window, cx);
                }
                InputEvent::Change => {
                    if let Some(editor) = this.key_inline_editor.as_mut()
                        && editor.error.is_some()
                    {
                        editor.error = None;
                        cx.notify();
                    }
                }
                _ => {}
            },
        );
        let oauth_input_sub = cx.subscribe_in(
            &oauth_callback_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_oauth_finish(window, cx);
                }
            },
        );

        Self {
            store,
            focus_handle,
            filter_input,
            search_expanded: false,
            search_was_focused: false,
            intake_input,
            pool_list_scroll_handle: UniformListScrollHandle::new(),
            intake_feedback: None,
            selected_pool: initial_drawer.clone(),
            keyboard_nav_active: false,
            last_open_drawer_pool: initial_drawer,
            last_custom_provider_draft: initial_custom_draft,
            quota_springs: initial_springs,
            probed_latencies: BTreeMap::new(),
            armed_remove_provider: None,
            remove_provider_arm_task: None,
            armed_delete_custom_provider: None,
            removed_pools: BTreeSet::new(),
            demo_lit_wall_starts: BTreeMap::new(),
            local_lit_starts: BTreeMap::new(),
            last_observed_toast_id: initial_toast_id,
            last_animation_tick: None,
            models_visibility_scroll_handle: UniformListScrollHandle::new(),
            add_key_open: false,
            add_key_from_unmatched_intake: false,
            add_key_target_pool: None,
            add_key_secret_input,
            add_key_label_input,
            add_key_error: None,
            oauth_callback_input,
            oauth_copied_feedback: false,
            custom_label_input,
            custom_id_input,
            custom_url_input,
            custom_key_input,
            custom_protocol_draft: "openai".to_string(),
            key_inline_editor: None,
            key_editor_input,
            adv_default_route_input,
            adv_alias_key_input,
            adv_alias_target_input,
            adv_max_context_input,
            adv_router_draft: initial_router,
            adv_policy_draft: initial_policy,
            adv_error: None,
            adv_initialized: false,
            _subscriptions: vec![
                store_sub,
                filter_sub,
                filter_event_sub,
                intake_sub,
                add_key_secret_sub,
                add_key_label_sub,
                key_editor_sub,
                oauth_input_sub,
            ],
        }
    }

    /// 返回关联的统一状态仓库句柄。
    pub fn store(&self) -> &Entity<DesktopStore> {
        &self.store
    }

    /// 返回当前列表选中的密钥池 ID（初始抽屉关闭时为 `None`，与键盘 `↑`/`↓` 焦点一致）。
    pub fn selected_pool(&self) -> Option<&str> {
        self.selected_pool.as_deref()
    }

    /// 详情抽屉当前是否打开。
    pub fn is_drawer_open(&self, cx: &App) -> bool {
        self.store.read(cx).model().models_drawer_pool.is_some()
    }

    /// 读取当前筛选框文本。
    pub fn filter_query(&self, cx: &App) -> SharedString {
        self.filter_input.read(cx).value()
    }

    /// 页头折叠式搜索框当前是否处于展开态（显式展开或包含非空筛选词）。
    pub fn is_search_expanded(&self, cx: &App) -> bool {
        self.search_expanded || !self.filter_input.read(cx).value().trim().is_empty()
    }

    /// 展开页头行内搜索框并自动聚焦输入光标（点击放大镜图标或按 `/` 触发）。
    pub fn expand_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_expanded = true;
        let fh = self.filter_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    /// 读取指定密钥池当前的 `VernierSpring` 物理指针（供测试校验弹簧收敛与 `reduced_motion` 吸附）。
    pub fn quota_spring(&self, pool_id: &str) -> Option<&VernierSpring> {
        self.quota_springs.get(pool_id)
    }

    /// 清空筛选框、收起折叠搜索并将焦点归还列表。
    pub fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_expanded = false;
        self.search_was_focused = false;
        self.filter_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.ensure_valid_selection(cx);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// 返回顶部 44px 智能接入输入框实体（供跨视图集成测试校验焦点与提交链路）。
    pub fn intake_input(&self) -> &Entity<InputState> {
        &self.intake_input
    }

    /// 提交 44px 页面内输入条（粘贴 API Key / `curl` / `.env`），自动加密入池或预填至抽屉添加表单。
    pub fn submit_intake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.intake_input.read(cx).value();
        let Some((parsed, secret)) = parse_intake_with_secret(raw.as_ref()) else {
            self.intake_feedback = Some((
                "请粘贴 API Key、curl 命令或 .env 配置片段".to_string(),
                StatusTone::Neutral,
            ));
            let intake_fh = self.intake_input.read(cx).focus_handle(cx);
            window.focus(&intake_fh, cx);
            cx.notify();
            return;
        };

        self.intake_input
            .update(cx, |input, cx| input.set_value("", window, cx));

        let (matched_pool, fallback_pool) = {
            let model = self.store.read(cx).model();
            let visible: Vec<PoolStatus> = model
                .visible_model_pools()
                .into_iter()
                .filter(|p| !self.removed_pools.contains(&p.pool))
                .collect();
            let matched = parsed.provider_hint.as_deref().and_then(|hint| {
                visible.iter().find(|p| p.pool == hint).map(|p| {
                    (
                        p.plugin.clone(),
                        p.pool.clone(),
                        model.resolve_pool_display_name(&p.pool),
                    )
                })
            });
            let fallback = self
                .selected_pool
                .as_deref()
                .and_then(|sel| {
                    visible.iter().find(|p| {
                        p.pool == sel && !model.is_provider_oauth_capable(&p.plugin, &p.pool)
                    })
                })
                .or_else(|| {
                    visible
                        .iter()
                        .find(|p| !model.is_provider_oauth_capable(&p.plugin, &p.pool))
                })
                .or_else(|| visible.first())
                .map(|p| (p.plugin.clone(), p.pool.clone()));
            (matched, fallback)
        };

        if let Some((plugin_id, pool_id, label)) = matched_pool {
            let add_res = self.store.update(cx, |s, cx| {
                s.add_pool_key(&plugin_id, &pool_id, "", &secret, cx)
            });
            match add_res {
                Ok(()) => {
                    let bound_agent = self.maybe_bind_origin_agent_after_key_add(&pool_id, cx);
                    let feedback_msg = match bound_agent {
                        Some((agent_name, model_id)) => format!(
                            "已向 {label} 写入密钥 {}，并绑定 {model_id} 至 {agent_name}",
                            parsed.masked_key
                        ),
                        None => format!("已向 {label} 写入密钥 {}", parsed.masked_key),
                    };
                    self.intake_feedback = Some((feedback_msg, StatusTone::Live));
                    self.add_key_open = false;
                    self.add_key_from_unmatched_intake = false;
                    self.add_key_target_pool = None;
                    self.add_key_error = None;
                    self.trigger_local_lit("intake", cx);
                    self.selected_pool = Some(pool_id.clone());
                    self.last_open_drawer_pool = Some(pool_id.clone());
                    self.store.update(cx, |s, cx| {
                        s.set_newly_added_highlight(Some(pool_id.clone()), cx);
                        s.open_pool_in_models(&pool_id, cx);
                    });
                }
                Err(err) => {
                    self.intake_feedback = Some((err, StatusTone::Err));
                }
            }
        } else if let Some((plugin_id, pool_id)) = fallback_pool {
            // 未命中已知前缀：绝不丢失用户粘贴的明文，自动打开抽屉并预填至行内 `+ 添加密钥` + 供应商选择流
            self.key_inline_editor = None;
            self.add_key_open = true;
            self.add_key_from_unmatched_intake = true;
            self.add_key_target_pool = Some((plugin_id, pool_id.clone()));
            self.add_key_error = None;
            self.add_key_secret_input
                .update(cx, |input, cx| input.set_value(secret, window, cx));
            self.add_key_label_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.selected_pool = Some(pool_id.clone());
            self.last_open_drawer_pool = Some(pool_id.clone());
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(&pool_id, cx));
            self.intake_feedback = Some((
                format!(
                    "已暂存密钥 {}，请在抽屉选择供应商并确认添加",
                    parsed.masked_key
                ),
                StatusTone::Live,
            ));
            self.trigger_local_lit("intake", cx);
        } else {
            // 暂无可用供应商池：打开自定义供应商抽屉并预填首把密钥
            self.open_add_custom_provider(window, cx);
            self.custom_key_input
                .update(cx, |input, cx| input.set_value(secret, window, cx));
            self.intake_feedback = Some((
                format!("已将密钥 {} 预填至自定义供应商表单", parsed.masked_key),
                StatusTone::Live,
            ));
            self.trigger_local_lit("intake", cx);
        }
        cx.notify();
    }

    /// 双入口 Loop A：若本次添密源自工作台/能力页的某个 Agent 跳转，则自动将该供应商主模型绑定至该 Agent 并标记待同步。
    fn maybe_bind_origin_agent_after_key_add(
        &mut self,
        pool_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<(String, String)> {
        let origin_agent = self
            .store
            .update(cx, |s, cx| s.take_intake_origin_agent(cx))?;
        let agent_name = self
            .store
            .read(cx)
            .model()
            .find_agent(&origin_agent)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| origin_agent.clone());
        let (model_id, assigned) = self.store.update(cx, |s, cx| {
            s.assign_pool_primary_model_to_agent(pool_id, &origin_agent, cx)
        })?;
        assigned.then_some((agent_name, model_id))
    }

    /// 打开抽屉内行内 `+ 添加密钥` 折叠表单。
    fn open_add_key_form(
        &mut self,
        plugin_id: &str,
        pool_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.key_inline_editor = None;
        self.add_key_open = true;
        self.add_key_from_unmatched_intake = false;
        self.add_key_target_pool = Some((plugin_id.to_string(), pool_id.to_string()));
        self.add_key_error = None;
        self.add_key_secret_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.add_key_label_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        let fh = self.add_key_secret_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    /// 关闭抽屉内行内 `+ 添加密钥` 表单并清空临时明文。
    fn close_add_key_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_key_open = false;
        self.add_key_from_unmatched_intake = false;
        self.add_key_target_pool = None;
        self.add_key_error = None;
        self.add_key_secret_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.add_key_label_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// 在未匹配前缀的预填添加表单中切换目标供应商（保留已粘贴密钥不丢失）。
    fn select_add_key_target_pool(
        &mut self,
        plugin_id: &str,
        pool_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.add_key_target_pool = Some((plugin_id.to_string(), pool_id.to_string()));
        self.add_key_error = None;
        self.selected_pool = Some(pool_id.to_string());
        self.last_open_drawer_pool = Some(pool_id.to_string());
        self.store
            .update(cx, |s, cx| s.open_pool_in_models(pool_id, cx));
        cx.notify();
    }

    /// 提交抽屉内行内 `+ 添加密钥` 表单（实时下发 `AddPoolKey` 并联动双入口 Agent 绑定）。
    fn submit_add_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.add_key_target_pool.clone().or_else(|| {
            let model = self.store.read(cx).model();
            let pool_id = model.models_drawer_pool.as_deref()?;
            let pool = model.find_pool_or_virtual(pool_id)?;
            Some((pool.plugin, pool.pool))
        });
        let Some((plugin_id, pool_id)) = target else {
            self.add_key_error = Some("请选择目标供应商".to_string());
            cx.notify();
            return;
        };

        let secret = self.add_key_secret_input.read(cx).value().to_string();
        let label = self.add_key_label_input.read(cx).value().to_string();
        let res = self.store.update(cx, |s, cx| {
            s.add_pool_key(&plugin_id, &pool_id, &label, &secret, cx)
        });
        match res {
            Ok(()) => {
                let _ = self.maybe_bind_origin_agent_after_key_add(&pool_id, cx);
                self.add_key_open = false;
                self.add_key_from_unmatched_intake = false;
                self.add_key_target_pool = None;
                self.add_key_error = None;
                self.add_key_secret_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.add_key_label_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.store.update(cx, |s, cx| {
                    s.set_newly_added_highlight(Some(pool_id.clone()), cx);
                });
                window.focus(&self.focus_handle, cx);
            }
            Err(err) => {
                self.add_key_error = Some(err);
            }
        }
        cx.notify();
    }

    /// 单击某个供应商行：点同一行关闭抽屉，点另一行原地切换抽屉内容。
    pub fn click_pool_row(&mut self, pool_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let already_open =
            self.store.read(cx).model().models_drawer_pool.as_deref() == Some(pool_id);
        self.clear_remove_provider_arm();
        self.key_inline_editor = None;
        if !self.add_key_from_unmatched_intake {
            self.add_key_open = false;
            self.add_key_target_pool = None;
            self.add_key_error = None;
        }
        self.armed_delete_custom_provider = None;
        self.oauth_copied_feedback = false;
        if already_open {
            self.add_key_open = false;
            self.add_key_from_unmatched_intake = false;
            self.add_key_target_pool = None;
            self.add_key_error = None;
            self.keyboard_nav_active = false;
            self.store.update(cx, |s, cx| s.close_models_drawer(cx));
        } else {
            if self.add_key_from_unmatched_intake
                && let Some(pool) = self.store.read(cx).model().find_pool_or_virtual(pool_id)
            {
                self.add_key_target_pool = Some((pool.plugin, pool.pool));
            }
            self.selected_pool = Some(pool_id.to_string());
            self.last_open_drawer_pool = Some(pool_id.to_string());
            self.keyboard_nav_active = false;
            self.store.update(cx, |s, cx| {
                s.close_custom_provider_drawer(cx);
                s.close_advanced_routing_drawer(cx);
                s.open_pool_in_models(pool_id, cx);
            });
        }
        cx.notify();
    }

    /// 方向键 `↑`/`↓` 移动选择；若抽屉已打开则原地切换抽屉内容（Interaction Convention #3）。
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> Option<String> {
        let visible_ids: Vec<String> = {
            let query = self.filter_input.read(cx).value();
            let model = self.store.read(cx).model();
            filter_visible_pools(model, query.as_ref())
                .into_iter()
                .filter(|p| !self.removed_pools.contains(&p.pool))
                .map(|p| p.pool)
                .collect()
        };
        if visible_ids.is_empty() {
            return None;
        }

        let current_ix = self
            .selected_pool
            .as_deref()
            .and_then(|id| visible_ids.iter().position(|x| x == id));

        let next_ix = match current_ix {
            Some(ix) => (ix as isize + delta).clamp(0, (visible_ids.len() - 1) as isize) as usize,
            None => {
                if delta >= 0 {
                    0
                } else {
                    visible_ids.len() - 1
                }
            }
        };

        let next_pool = visible_ids[next_ix].clone();
        self.selected_pool = Some(next_pool.clone());
        self.keyboard_nav_active = true;
        self.pool_list_scroll_handle
            .scroll_to_item(next_ix, ScrollStrategy::Nearest);
        self.clear_remove_provider_arm();
        self.key_inline_editor = None;
        let drawer_open = self.store.read(cx).model().models_drawer_pool.is_some();
        if drawer_open {
            self.last_open_drawer_pool = Some(next_pool.clone());
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(&next_pool, cx));
        }
        cx.notify();
        Some(next_pool)
    }

    /// 回车键打开当前选中供应商的详情抽屉。
    pub fn open_selected_drawer(&mut self, cx: &mut Context<Self>) {
        let target = {
            let query = self.filter_input.read(cx).value();
            let model = self.store.read(cx).model();
            let visible: Vec<PoolStatus> = filter_visible_pools(model, query.as_ref())
                .into_iter()
                .filter(|p| !self.removed_pools.contains(&p.pool))
                .collect();
            if let Some(sel) = self.selected_pool.as_deref()
                && visible.iter().any(|p| p.pool == sel)
            {
                Some(sel.to_string())
            } else {
                visible.first().map(|p| p.pool.clone())
            }
        };
        if let Some(pool_id) = target {
            self.selected_pool = Some(pool_id.clone());
            self.last_open_drawer_pool = Some(pool_id.clone());
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(&pool_id, cx));
            cx.notify();
        }
    }

    /// 响应 `Esc`：遵循 `The Topmost First Rule` 先关闭行内添加/编辑与二次确认，再逐层关闭 OAuth / 自定义供应商 / 高级路由 / 详情抽屉并归还焦点。
    pub fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 1. 优先关闭抽屉内的单把密钥行内编辑或添加面板
        if self.key_inline_editor.is_some() {
            self.key_inline_editor = None;
            window.focus(&self.focus_handle, cx);
            cx.notify();
            return;
        }
        if self.add_key_open {
            self.close_add_key_form(window, cx);
            return;
        }
        // 2. 优先解除「移除供应商」或「删除自定义供应商」二次确认武装态，不关闭抽屉
        if self.armed_remove_provider.is_some() {
            self.clear_remove_provider_arm();
            cx.notify();
            return;
        }
        if self.armed_delete_custom_provider.is_some() {
            self.armed_delete_custom_provider = None;
            cx.notify();
            return;
        }
        // 3. 若折叠式搜索框当前聚焦，优先清空并折叠回安静放大镜图标
        if self
            .filter_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            self.clear_filter(window, cx);
            return;
        }
        let any_drawer_before = self.is_any_models_drawer_open(cx);
        let handled = self.store.update(cx, |s, cx| s.handle_escape(cx));
        if handled && any_drawer_before && !self.is_any_models_drawer_open(cx) {
            self.keyboard_nav_active = false;
            self.adv_initialized = false;
            window.focus(&self.focus_handle, cx);
        }
        if handled {
            cx.notify();
            return;
        }
        // 4. 无上层抽屉或危险确认时，按 Esc 收起展开态搜索框
        if self.is_search_expanded(cx) {
            self.clear_filter(window, cx);
        }
    }

    fn is_any_models_drawer_open(&self, cx: &App) -> bool {
        let model = self.store.read(cx).model();
        model.models_drawer_pool.is_some()
            || model.custom_provider_drawer().is_some()
            || model.is_advanced_routing_drawer_open()
    }

    /// 直接关闭当前打开的模型页右侧抽屉（点击关闭按钮或列表空白处）并将焦点归还列表。
    pub fn close_drawer_direct(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_remove_provider_arm();
        self.key_inline_editor = None;
        self.add_key_open = false;
        self.add_key_from_unmatched_intake = false;
        self.add_key_target_pool = None;
        self.add_key_error = None;
        self.armed_delete_custom_provider = None;
        self.adv_initialized = false;
        if self.is_any_models_drawer_open(cx) {
            self.keyboard_nav_active = false;
            self.store.update(cx, |s, cx| {
                s.cancel_provider_oauth(cx);
                s.close_custom_provider_drawer(cx);
                s.close_advanced_routing_drawer(cx);
                s.close_models_drawer(cx);
            });
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    // ---------------------------------------------------------------- Batch 3 交互动作：自定义供应商 / OAuth / 密钥行内编辑 / 高级路由

    /// 打开 468px「添加自定义供应商」抽屉并重置输入框。
    pub fn open_add_custom_provider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_remove_provider_arm();
        self.key_inline_editor = None;
        self.armed_delete_custom_provider = None;
        self.custom_protocol_draft = "openai".to_string();
        self.custom_label_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.custom_id_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.custom_url_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.custom_key_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.store
            .update(cx, |s, cx| s.open_custom_provider_drawer_new(cx));
        let label_fh = self.custom_label_input.read(cx).focus_handle(cx);
        window.focus(&label_fh, cx);
        cx.notify();
    }

    /// 打开 468px「编辑自定义供应商」抽屉并回填已有实例字段。
    pub fn open_edit_custom_provider(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(inst) = self.store.read(cx).model().find_provider_std_instance(id) else {
            return;
        };
        self.clear_remove_provider_arm();
        self.key_inline_editor = None;
        self.armed_delete_custom_provider = None;
        self.custom_protocol_draft = inst.protocol.clone();
        self.custom_label_input.update(cx, |input, cx| {
            input.set_value(inst.label.clone(), window, cx)
        });
        self.custom_id_input
            .update(cx, |input, cx| input.set_value(inst.id.clone(), window, cx));
        self.custom_url_input.update(cx, |input, cx| {
            input.set_value(inst.base_url.clone(), window, cx)
        });
        self.custom_key_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.store
            .update(cx, |s, cx| s.open_custom_provider_drawer_edit(&inst.id, cx));
        let label_fh = self.custom_label_input.read(cx).focus_handle(cx);
        window.focus(&label_fh, cx);
        cx.notify();
    }

    /// 提交自定义 `provider-std` 供应商表单（新增或编辑）。
    pub fn submit_custom_provider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editing_id = self
            .store
            .read(cx)
            .model()
            .custom_provider_drawer()
            .and_then(|d| d.editing_id.clone());
        let id = editing_id.unwrap_or_else(|| self.custom_id_input.read(cx).value().to_string());
        let label = self.custom_label_input.read(cx).value().to_string();
        let base_url = self.custom_url_input.read(cx).value().to_string();
        let protocol = normalize_std_protocol(&self.custom_protocol_draft).to_string();
        let raw_key = self.custom_key_input.read(cx).value().to_string();
        let initial_key = (!raw_key.trim().is_empty()).then_some(raw_key.as_str());

        let result = self.store.update(cx, |s, cx| {
            s.save_custom_provider(&id, &label, &protocol, &base_url, initial_key, cx)
        });
        if result.is_ok() {
            self.custom_key_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.armed_delete_custom_provider = None;
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// 编辑抽屉内的两段确认删除自定义 `provider-std` 实例。
    fn click_delete_custom_provider_in_drawer(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.armed_delete_custom_provider.as_deref() == Some(id) {
            self.armed_delete_custom_provider = None;
            self.store
                .update(cx, |s, cx| s.delete_provider_std_instance(id, cx));
            if self.selected_pool.as_deref() == Some(id) {
                self.selected_pool = None;
            }
            window.focus(&self.focus_handle, cx);
        } else {
            self.armed_delete_custom_provider = Some(id.to_string());
        }
        cx.notify();
    }

    /// 复制 OAuth 设备码到系统剪贴板并给出明确提示。
    fn copy_oauth_code(&mut self, code: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()));
        self.oauth_copied_feedback = true;
        self.trigger_local_lit("oauth:copy", cx);
        cx.notify();
    }

    /// 提交 OAuth 第二步「完成授权入池」。
    pub fn submit_oauth_finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let callback = self.oauth_callback_input.read(cx).value().to_string();
        let res = self
            .store
            .update(cx, |s, cx| s.finish_provider_oauth(&callback, None, cx));
        if res.is_ok() {
            self.oauth_callback_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.oauth_copied_feedback = false;
        }
        cx.notify();
    }

    /// 打开指定密钥的行内编辑器（编辑备注或轮换密钥）。
    fn open_key_inline_editor(
        &mut self,
        target: KeyInlineEditorState,
        current_label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode = target.mode;
        self.add_key_open = false;
        self.add_key_from_unmatched_intake = false;
        self.add_key_target_pool = None;
        self.add_key_error = None;
        self.key_inline_editor = Some(target);
        let initial_val = match mode {
            KeyInlineEditorMode::Label => current_label,
            KeyInlineEditorMode::RotateSecret => String::new(),
        };
        let placeholder = match mode {
            KeyInlineEditorMode::Label => "输入新备注名称",
            KeyInlineEditorMode::RotateSecret => "粘贴新的 API Key（保存后重置健康状态）",
        };
        self.key_editor_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx);
            input.set_value(initial_val, window, cx);
        });
        let fh = self.key_editor_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    /// 取消单把密钥行内编辑。
    fn cancel_key_inline_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.key_inline_editor = None;
        self.key_editor_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// 提交单把密钥备注修改或密钥轮换（`UpdatePoolKey`）。
    fn submit_key_inline_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.key_inline_editor.clone() else {
            return;
        };
        let raw = self.key_editor_input.read(cx).value().to_string();
        let (label_arg, secret_arg) = match editor.mode {
            KeyInlineEditorMode::Label => (Some(raw.as_str()), None),
            KeyInlineEditorMode::RotateSecret => (None, Some(raw.as_str())),
        };
        let res = self.store.update(cx, |s, cx| {
            s.update_pool_key(
                &editor.plugin,
                &editor.pool,
                editor.key_id,
                label_arg,
                secret_arg,
                cx,
            )
        });
        match res {
            Ok(()) => {
                self.key_inline_editor = None;
                self.key_editor_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                window.focus(&self.focus_handle, cx);
            }
            Err(err) => {
                if let Some(active) = self.key_inline_editor.as_mut() {
                    active.error = Some(err);
                }
            }
        }
        cx.notify();
    }

    /// 打开 468px「高级路由」抽屉并从仓库同步最新草稿。
    pub fn open_advanced_routing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_remove_provider_arm();
        self.key_inline_editor = None;
        self.armed_delete_custom_provider = None;
        self.store
            .update(cx, |s, cx| s.open_advanced_routing_drawer(cx));
        self.sync_advanced_routing_draft(window, cx);
        cx.notify();
    }

    fn sync_advanced_routing_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (router, policy) = {
            let model = self.store.read(cx).model();
            (model.router_config().clone(), model.model_policy().clone())
        };
        let default_route_val = router.default_route.clone().unwrap_or_default();
        let max_ctx_val = policy
            .global_max_context_tokens
            .map(|v| v.to_string())
            .unwrap_or_default();
        self.adv_router_draft = router;
        self.adv_policy_draft = policy;
        self.adv_error = None;
        self.adv_initialized = true;
        self.adv_default_route_input.update(cx, |input, cx| {
            input.set_value(default_route_val, window, cx)
        });
        self.adv_alias_key_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.adv_alias_target_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.adv_max_context_input
            .update(cx, |input, cx| input.set_value(max_ctx_val, window, cx));
    }

    /// 向高级路由草稿添加一条虚拟别名映射（`alias -> target`）。
    fn add_adv_alias(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let alias = self.adv_alias_key_input.read(cx).value().trim().to_string();
        let target = self
            .adv_alias_target_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if alias.is_empty() || target.is_empty() {
            self.adv_error = Some("请同时填写虚拟别名与目标模型".to_string());
            cx.notify();
            return;
        }
        if alias == target {
            self.adv_error = Some("别名与目标模型不能相同".to_string());
            cx.notify();
            return;
        }
        self.adv_router_draft.aliases.insert(alias, target);
        self.adv_error = None;
        self.adv_alias_key_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.adv_alias_target_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    /// 从高级路由草稿移除一条虚拟别名映射。
    fn remove_adv_alias(&mut self, alias: &str, cx: &mut Context<Self>) {
        self.adv_router_draft.aliases.remove(alias);
        self.adv_error = None;
        cx.notify();
    }

    /// 保存「高级路由」抽屉修改（同步下发 `SaveRouterConfig` 与 `SaveModelPolicy`）。
    pub fn submit_advanced_routing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_ctx = self.adv_max_context_input.read(cx).value().to_string();
        let parsed_cap = match parse_context_cap_input(&raw_ctx) {
            Ok(cap) => cap,
            Err(err) => {
                self.adv_error = Some(err);
                cx.notify();
                return;
            }
        };

        let mut router = self.adv_router_draft.clone();
        let raw_default = self
            .adv_default_route_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        router.default_route = (!raw_default.is_empty()).then_some(raw_default);

        let mut policy = self.adv_policy_draft.clone();
        policy.global_max_context_tokens = parsed_cap;

        self.adv_error = None;
        self.adv_initialized = false;
        self.store.update(cx, |s, cx| {
            s.save_advanced_routing(router, policy, cx);
            s.close_advanced_routing_drawer(cx);
        });
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// 抽屉内「上移」单把密钥优先级（调用 `store.update_pool_key_priority` 持久化到 `zenpied` 并更新池内顺序）。
    fn move_key_up(&mut self, pool_id: &str, key_id: u64, cx: &mut Context<Self>) {
        let Some((plugin_id, mut sorted_keys)) = ({
            let model = self.store.read(cx).model();
            model.find_pool(pool_id).map(|pool| {
                let mut keys = pool.keys.clone();
                keys.sort_by_key(|k| (k.priority, k.id));
                (pool.plugin.clone(), keys)
            })
        }) else {
            return;
        };

        let Some(pos) = sorted_keys.iter().position(|k| k.id == key_id) else {
            return;
        };
        if pos == 0 {
            return;
        }
        sorted_keys.swap(pos, pos - 1);

        // 归一化交换后的优先级并持久化到后端（先更新被顺延的密钥，最后更新上移目标密钥以获得干净提示）
        let mut updates: Vec<(u64, u32)> = Vec::new();
        for (idx, key) in sorted_keys.iter().enumerate() {
            let next_prio = idx as u32;
            if key.id != key_id && key.priority != next_prio {
                updates.push((key.id, next_prio));
            }
        }
        updates.push((key_id, (pos - 1) as u32));

        self.store.update(cx, |s, cx| {
            for (kid, prio) in updates {
                let _ = s.update_pool_key_priority(&plugin_id, pool_id, kid, prio, cx);
            }
        });
        self.trigger_local_lit(&format!("keyorder:{pool_id}"), cx);
        cx.notify();
    }

    /// 抽屉 `cp-meta`「测试连通」动作：刷新延迟并以 1.4s `live_fg` 平滑亮起。
    fn probe_pool_latency(&mut self, pool_id: &str, cx: &mut Context<Self>) {
        let (is_demo, plugin, current_ms) = {
            let model = self.store.read(cx).model();
            let Some(pool) = model.find_pool(pool_id) else {
                return;
            };
            (
                model.is_demo(),
                pool.plugin.clone(),
                pool_latency_ms(model, pool, self.probed_latencies.get(pool_id).copied()),
            )
        };

        if is_demo {
            let base = current_ms.unwrap_or(120);
            let next = if base > 48 {
                base.saturating_sub(6)
            } else {
                base.saturating_add(4)
            };
            self.probed_latencies.insert(pool_id.to_string(), next);
        } else {
            self.store.update(cx, |s, cx| {
                s.refresh_provider_models(Some(plugin), Some(pool_id.to_string()), false, cx);
            });
        }
        self.trigger_local_lit(&format!("probe:{pool_id}"), cx);
        cx.notify();
    }

    /// 抽屉底部「移除供应商」两段确认动作。
    fn click_remove_provider(&mut self, pool_id: &str, cx: &mut Context<Self>) {
        if self.armed_remove_provider.as_deref() == Some(pool_id) {
            self.clear_remove_provider_arm();
            let is_custom_std = self
                .store
                .read(cx)
                .model()
                .is_custom_provider_std_pool(pool_id);
            if is_custom_std {
                self.store
                    .update(cx, |s, cx| s.delete_provider_std_instance(pool_id, cx));
                if self.selected_pool.as_deref() == Some(pool_id) {
                    self.selected_pool = None;
                }
                cx.notify();
                return;
            }
            let (is_demo, plugin, key_ids) = {
                let model = self.store.read(cx).model();
                match model.find_pool_or_virtual(pool_id) {
                    Some(pool) => (
                        model.is_demo(),
                        pool.plugin.clone(),
                        pool.keys.iter().map(|k| k.id).collect::<Vec<u64>>(),
                    ),
                    None => return,
                }
            };
            if is_demo {
                self.removed_pools.insert(pool_id.to_string());
                self.store.update(cx, |s, cx| s.close_models_drawer(cx));
                if self.selected_pool.as_deref() == Some(pool_id) {
                    self.selected_pool = None;
                }
            } else {
                // 实时模式依次确认移除池内密钥并关闭抽屉
                for key_id in key_ids {
                    let action = DangerAction::RemovePoolKey {
                        plugin: plugin.clone(),
                        pool: pool_id.to_string(),
                        key_id,
                    };
                    self.store.update(cx, |s, cx| {
                        s.trigger_danger_action(action.clone(), cx);
                        s.trigger_danger_action(action, cx);
                    });
                }
                self.store.update(cx, |s, cx| s.close_models_drawer(cx));
            }
            cx.notify();
        } else {
            self.armed_remove_provider = Some(pool_id.to_string());
            let pool_owned = pool_id.to_string();
            self.remove_provider_arm_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(REMOVE_PROVIDER_ARM_TIMEOUT_MS))
                    .await;
                let _ = this.update(cx, |view, cx| {
                    if view.armed_remove_provider.as_deref() == Some(pool_owned.as_str()) {
                        view.armed_remove_provider = None;
                        view.remove_provider_arm_task = None;
                        cx.notify();
                    }
                });
            }));
            cx.notify();
        }
    }

    fn clear_remove_provider_arm(&mut self) {
        self.armed_remove_provider = None;
        self.remove_provider_arm_task = None;
    }

    fn apply_global_strategy(&mut self, strategy: &str, cx: &mut Context<Self>) {
        let targets: Vec<(String, String)> = {
            let model = self.store.read(cx).model();
            model
                .keypools()
                .iter()
                .filter(|p| !self.removed_pools.contains(&p.pool))
                .filter(|p| !p.strategy.eq_ignore_ascii_case(strategy))
                .map(|p| (p.plugin.clone(), p.pool.clone()))
                .collect()
        };
        if targets.is_empty() {
            return;
        }
        self.store.update(cx, |s, cx| {
            for (plugin, pool) in targets {
                s.set_pool_strategy(&plugin, &pool, strategy, cx);
            }
        });
    }

    fn sync_from_store(&mut self, store: &Entity<DesktopStore>, cx: &mut Context<Self>) {
        let reduced_motion = cx.reduce_motion();
        let now = Instant::now();

        let (drawer_pool, toast_id, is_demo, lit_keys, quota_targets) = {
            let model = store.read(cx).model();
            let now_ms = model.now_ms();
            let mut lit = Vec::new();
            for key in ["quotas", "models"] {
                if model.is_event_lit(key, now_ms) {
                    lit.push(key.to_string());
                }
            }
            let mut targets = Vec::new();
            for pool in model.keypools() {
                let qk = format!("quota:{}", pool.pool);
                if model.is_event_lit(&qk, now_ms) {
                    lit.push(qk);
                }
                let pk = format!("provider:{}", pool.pool);
                if model.is_event_lit(&pk, now_ms) {
                    lit.push(pk);
                }
                if let PoolQuotaDisplay::Ok { remaining_pct, .. } = derive_pool_quota(model, pool) {
                    targets.push((pool.pool.clone(), remaining_pct));
                }
            }
            (
                model.models_drawer_pool.clone(),
                model.toast.as_ref().map(|t| t.id),
                model.is_demo(),
                lit,
                targets,
            )
        };

        // 1. 同步抽屉状态（退场由 `base::Presence` 原生驱动，零后台定时任务）
        if drawer_pool != self.last_open_drawer_pool {
            self.clear_remove_provider_arm();
            if let Some(ref next_open) = drawer_pool {
                self.last_open_drawer_pool = Some(next_open.clone());
            }
        }

        if let Some(pool) = drawer_pool {
            self.selected_pool = Some(pool);
        } else {
            self.ensure_valid_selection(cx);
        }

        // 2. 更新各池 VernierSpring 目标值（新池直接初始化，已有池按真实读数变化平滑追赶）
        let active_ids: BTreeSet<String> = quota_targets.iter().map(|(id, _)| id.clone()).collect();
        self.quota_springs.retain(|id, _| active_ids.contains(id));
        for (pool_id, target_pct) in quota_targets {
            match self.quota_springs.get_mut(&pool_id) {
                Some(spring) => {
                    if (spring.target() - target_pct).abs() > 1e-3 {
                        spring.set_target(target_pct, reduced_motion);
                    } else if reduced_motion && !spring.is_settled() {
                        spring.snap_to(target_pct);
                    }
                }
                None => {
                    self.quota_springs
                        .insert(pool_id, VernierSpring::new(target_pct));
                }
            }
        }

        // 3. 记录 --demo 模式下新触发的 event_lit 壁钟起点，确保 1.4s 平滑褪色同样生效
        let toast_bumped = toast_id != self.last_observed_toast_id;
        self.last_observed_toast_id = toast_id;
        if is_demo && !reduced_motion {
            for key in lit_keys {
                if toast_bumped || !self.demo_lit_wall_starts.contains_key(&key) {
                    self.demo_lit_wall_starts.insert(key, now);
                }
            }
        }
    }

    fn trigger_local_lit(&mut self, key: &str, cx: &mut Context<Self>) {
        if !cx.reduce_motion() {
            self.local_lit_starts
                .insert(key.to_string(), Instant::now());
        }
    }

    fn restart_store_lit_in_demo(&mut self, keys: &[String], cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            return;
        }
        let now = Instant::now();
        for key in keys {
            self.demo_lit_wall_starts.insert(key.clone(), now);
        }
        cx.notify();
    }

    /// 计算指定业务键当前的 `live` 亮起强度（`1.0 -> 0.0`），统一复用 `DesktopModel::event_lit_intensity`。
    fn watched_lit_intensity(&self, key: &str, cx: &App) -> f32 {
        let model = self.store.read(cx).model();
        let store_intensity = if model.is_demo() {
            if let Some(started) = self.demo_lit_wall_starts.get(key) {
                let elapsed = started.elapsed().as_millis() as u64;
                let effective_now = model.now_ms().saturating_add(elapsed);
                model.event_lit_intensity(key, effective_now)
            } else {
                0.0
            }
        } else {
            model.event_lit_intensity(key, model.now_ms())
        };

        let local_intensity = self.local_lit_starts.get(key).map_or(0.0, |started| {
            let elapsed = started.elapsed().as_millis() as u64;
            if elapsed >= EVENT_LIT_DURATION_MS {
                0.0
            } else {
                1.0 - (elapsed as f32 / EVENT_LIT_DURATION_MS as f32)
            }
        });

        store_intensity.max(local_intensity)
    }

    fn needs_animation_tick(&self, cx: &App) -> bool {
        if cx.reduce_motion() {
            return false;
        }
        if self.quota_springs.values().any(|s| !s.is_settled()) {
            return true;
        }
        if self
            .local_lit_starts
            .values()
            .any(|started| (started.elapsed().as_millis() as u64) < EVENT_LIT_DURATION_MS)
        {
            return true;
        }
        let model = self.store.read(cx).model();
        if model.is_demo() {
            if self.demo_lit_wall_starts.iter().any(|(k, started)| {
                let effective_now = model
                    .now_ms()
                    .saturating_add(started.elapsed().as_millis() as u64);
                model.event_lit_intensity(k, effective_now) > 0.0
            }) {
                return true;
            }
        } else {
            let now_ms = model.now_ms();
            if model.event_lit_intensity("quotas", now_ms) > 0.0
                || model.event_lit_intensity("models", now_ms) > 0.0
                || model.keypools().iter().any(|p| {
                    model.event_lit_intensity(&format!("quota:{}", p.pool), now_ms) > 0.0
                        || model.event_lit_intensity(&format!("provider:{}", p.pool), now_ms) > 0.0
                })
            {
                return true;
            }
        }
        false
    }

    /// 帧同步推进配额游标弹簧与 1.4s 事件亮起褪色：仅在有活跃动画时请求下一帧，空闲态零后台定时任务。
    fn step_animations_for_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            for spring in self.quota_springs.values_mut() {
                if !spring.is_settled() {
                    let target = spring.target();
                    spring.snap_to(target);
                }
            }
            self.local_lit_starts.clear();
            self.demo_lit_wall_starts.clear();
            self.last_animation_tick = None;
            return;
        }

        if !self.needs_animation_tick(cx) {
            self.last_animation_tick = None;
            return;
        }

        let now = Instant::now();
        if let Some(prev) = self.last_animation_tick {
            let dt_secs = now
                .saturating_duration_since(prev)
                .as_secs_f64()
                .min(MAX_FRAME_DT_SECS);
            for spring in self.quota_springs.values_mut() {
                if !spring.is_settled() {
                    spring.step(dt_secs, false);
                }
            }
        }
        self.last_animation_tick = Some(now);

        self.local_lit_starts
            .retain(|_, started| (started.elapsed().as_millis() as u64) < EVENT_LIT_DURATION_MS);
        let is_demo = self.store.read(cx).model().is_demo();
        if is_demo {
            let model = self.store.read(cx).model();
            self.demo_lit_wall_starts.retain(|k, started| {
                let effective_now = model
                    .now_ms()
                    .saturating_add(started.elapsed().as_millis() as u64);
                model.event_lit_intensity(k, effective_now) > 0.0
            });
        }

        if self.needs_animation_tick(cx) {
            window.request_animation_frame();
        } else {
            self.last_animation_tick = None;
        }
    }

    fn ensure_valid_selection(&mut self, cx: &App) {
        let Some(sel) = self.selected_pool.as_deref() else {
            return;
        };
        let query = self.filter_input.read(cx).value();
        let model = self.store.read(cx).model();
        let still_valid = filter_visible_pools(model, query.as_ref())
            .into_iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .any(|p| p.pool == sel);
        if !still_valid {
            self.selected_pool = None;
            self.keyboard_nav_active = false;
        }
    }

    // ---------------------------------------------------------------- 1. PageHead (86px)

    fn render_page_head(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();
        let (healthy_keys, total_keys) = aggregate_key_counts_excluding(model, &self.removed_pools);
        let any_rate_limited = has_any_rate_limited_key_excluding(model, &self.removed_pools);
        let pending_write_count = model.total_pending_write_count();
        let active_pools = model
            .active_pools()
            .into_iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .count();
        let total_pools = model
            .visible_model_pools()
            .into_iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .count();
        let latency_text = match aggregate_first_token_latency_ms(
            model,
            &self.probed_latencies,
            &self.removed_pools,
        ) {
            Some(ms) => format_latency_compact(ms),
            None => "—".to_string(),
        };
        let active_strategy = derive_global_strategy(model, &self.removed_pools);
        let adv_open = model.is_advanced_routing_drawer_open();
        let custom_open = model.custom_provider_drawer().is_some();

        let readout_tone = if total_keys > 0 && healthy_keys == 0 {
            StatusTone::Err
        } else if any_rate_limited {
            StatusTone::Warn
        } else {
            StatusTone::Neutral
        };

        let view_handle = cx.entity().clone();
        let search_open = self.is_search_expanded(cx);
        let viewport_w_px: f32 = window.viewport_size().width.into();
        let search_slot_w =
            if viewport_w_px > 0.0 && viewport_w_px < COMPACT_VERNIER_VIEWPORT_THRESHOLD_PX {
                124.0
            } else {
                140.0
            };

        // 固定宽待写入直达槽位（pending_write_count == 0 时留白占位，状态切换 0.0px 布局偏移）
        let store_for_diff = self.store.clone();
        let diff_focus = window
            .use_keyed_state("models-page-head-preview-diff-fh", cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let focus_stroke_width = tokens.layout.focus_stroke_width;
        let pending_diff_slot = h_flex()
            .w(px_to_rems(150.0))
            .h(tokens.height.small_control)
            .flex_shrink_0()
            .justify_end()
            .items_center()
            .when(pending_write_count > 0, |this| {
                let diff_label = format!("待写入 {pending_write_count} 处 · 预览 Diff");
                this.child(
                    h_flex()
                        .id("models-page-head-preview-diff-wrap")
                        .key_context(MODELS_CONTROL_KEY_CONTEXT)
                        .h(tokens.height.small_control)
                        .px(tokens.spacing.sm)
                        .rounded(tokens.radius.md)
                        .bg(c.warn_soft)
                        .border_1()
                        .border_color(c.warn_line)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .test_support()
                        .track_focus(&diff_focus)
                        .focus_visible(move |s| {
                            s.shadow(inset_focus_shadow(c.ink, focus_stroke_width))
                        })
                        .hover(move |s| s.bg(c.hover_on(c.warn_soft)))
                        .active(move |s| s.bg(c.pressed))
                        .on_click(move |_, _, cx| {
                            store_for_diff.update(cx, |s, cx| {
                                s.open_pending_sync_diff(None, cx);
                            });
                        })
                        .child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .flex_shrink_0()
                                .bg(c.warn),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.warn_fg)
                                .zp_text(tokens.typography.label, &fonts)
                                .zp_tabular_nums()
                                .child(diff_label),
                        ),
                )
            });

        // 固定右对齐搜索槽位并置于策略分段左侧：展开/失焦时 0ms 切换、零 width 布局动画，
        // 右侧 `故障转移 | 均衡轮询` 坐标偏移严格为 0.0px（The Fixed Position Rule）。
        let search_control = h_flex()
            .w(px_to_rems(search_slot_w))
            .flex_shrink_0()
            .justify_end()
            .child(if search_open {
                div()
                    .w(px_to_rems(search_slot_w))
                    .flex_shrink_0()
                    .child(FilterInput::filter(
                        "models-filter-input",
                        &self.filter_input,
                    ))
                    .into_any_element()
            } else {
                ZpButton::new("models-search-toggle")
                    .icon_only()
                    .smooth_hover(true)
                    .icon(IconName::Search)
                    .tooltip("筛选供应商或模型（/）")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.expand_search(window, cx);
                    }))
                    .into_any_element()
            });

        PageHead::new(healthy_keys.to_string())
            .readout_denominator(total_keys.to_string())
            .readout_unit("可用密钥")
            .readout_tone(readout_tone)
            .kv(PageHeadKv::new("首字延迟", latency_text))
            .kv(PageHeadKv::new(
                "在用供应商",
                format!("{active_pools} / {total_pools}"),
            ))
            .control(pending_diff_slot)
            .control(search_control)
            .control(register_test_target(
                div().id("models-global-strategy").child(
                    SegmentedUnderline::new(
                        "models-global-strategy-segment",
                        vec![
                            SegmentItem::new("failover", "故障转移"),
                            SegmentItem::new("round_robin", "均衡轮询"),
                        ],
                        active_strategy,
                    )
                    .on_select(move |selected: &SharedString, _, cx| {
                        view_handle.update(cx, |this, cx| {
                            this.apply_global_strategy(selected.as_ref(), cx);
                        });
                    }),
                ),
            ))
            .control(register_test_target(
                div().id("models-open-advanced-routing-wrap").child(
                    ZpButton::new("models-open-advanced-routing")
                        .small()
                        .ghost()
                        .icon(IconName::Settings2)
                        .selected(adv_open)
                        .label("高级路由")
                        .tooltip("配置虚拟路由别名、全局默认路由与上下文上限")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this
                                .store
                                .read(cx)
                                .model()
                                .is_advanced_routing_drawer_open()
                            {
                                this.close_drawer_direct(window, cx);
                            } else {
                                this.open_advanced_routing(window, cx);
                            }
                        })),
                ),
            ))
            .control(register_test_target(
                div().id("models-add-custom-provider-wrap").child(
                    ZpButton::new("models-add-custom-provider")
                        .small()
                        .icon(IconName::Plus)
                        .selected(custom_open)
                        .label("添加自定义供应商")
                        .tooltip("添加 OpenAI / Anthropic / Gemini 兼容上游")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this
                                .store
                                .read(cx)
                                .model()
                                .custom_provider_drawer()
                                .is_some()
                            {
                                this.close_drawer_direct(window, cx);
                            } else {
                                this.open_add_custom_provider(window, cx);
                            }
                        })),
                ),
            ))
    }

    // ---------------------------------------------------------------- 2. 44px Borderless Inline Intake Bar

    fn render_intake_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let has_intake_input = !self.intake_input.read(cx).value().trim().is_empty();
        let any_drawer_open = self.store.read(cx).model().has_any_right_drawer_open();
        let submit_variant = if has_intake_input && !any_drawer_open {
            ZpButtonVariant::Primary
        } else {
            ZpButtonVariant::Default
        };

        let intake_input_el = Input::new(&self.intake_input).xsmall().appearance(false);

        h_flex()
            .id("models-intake-bar")
            .w_full()
            .h(tokens.height.topbar)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .gap(tokens.spacing.md)
            .child(register_test_target(
                div()
                    .id("models-intake-input")
                    .flex_1()
                    .min_w_0()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.control, &fonts)
                    .child(intake_input_el),
            ))
            .child(register_test_target(
                div().id("models-intake-submit-wrap").child(
                    ZpButton::new("models-intake-submit")
                        .with_variant(submit_variant)
                        .small()
                        .label("接入密钥")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_intake(window, cx);
                        })),
                ),
            ))
    }

    /// 锚定于输入条右下方的高层级浮动反馈胶囊：零输入宽挤压、零纵向布局位移，点击或继续输入即关闭。
    fn render_intake_feedback_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (msg, tone) = self.intake_feedback.as_ref()?;
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let dot_color = match tone {
            StatusTone::Neutral => None,
            StatusTone::Live => Some(c.live),
            StatusTone::Warn => Some(c.warn),
            StatusTone::Err => Some(c.err),
        };

        let pill = register_test_target(
            h_flex()
                .id("models-intake-feedback-pill")
                .h(tokens.height.control)
                .max_w(px_to_rems(420.0))
                .px(tokens.spacing.md)
                .rounded(tokens.radius.md)
                .bg(c.ink)
                .text_color(c.ink_inv)
                .zp_text(tokens.typography.control, &fonts)
                .shadow(tokens.shadow.overlay_shadows())
                .items_center()
                .gap(tokens.spacing.sm)
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.intake_feedback = None;
                    cx.notify();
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
                    OverflowTooltipText::new("models-intake-feedback-text", msg.clone())
                        .role(tokens.typography.control)
                        .color(c.ink_inv)
                        .flex_1(),
                ),
        );

        Some(
            deferred(
                div()
                    .id("models-intake-feedback-host")
                    .absolute()
                    .top(tokens.spacing.sm)
                    .right(tokens.spacing.xl)
                    .child(pill),
            )
            .with_priority(1),
        )
    }

    // ---------------------------------------------------------------- 3. Virtualized Full-width 6-column 56px ListRow List

    fn render_pool_list(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let query = self.filter_input.read(cx).value();
        let model = self.store.read(cx).model();
        let total_pools = model
            .visible_model_pools()
            .into_iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .count();
        let filtered: Vec<PoolStatus> = filter_visible_pools(model, query.as_ref())
            .into_iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .collect();

        // 空状态分支：遵循 Interaction Convention #5（说明原因并给出出路）
        if filtered.is_empty() {
            let trimmed = query.trim().to_string();
            let store_for_refresh = self.store.clone();
            return v_flex()
                .id("models-list-empty")
                .size_full()
                .bg(c.bench)
                .items_center()
                .justify_center()
                .gap(tokens.spacing.md)
                .px(tokens.spacing.xl)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child(if total_pools == 0 {
                            SharedString::from("尚未添加任何供应商")
                        } else {
                            SharedString::from(format!("没有匹配“{trimmed}”的供应商或模型"))
                        }),
                )
                .child(if total_pools == 0 {
                    register_test_target(
                        div().id("models-empty-refresh-wrap").child(
                            ZpButton::new("models-empty-refresh")
                                .label("刷新目录")
                                .on_click(move |_, _, cx| {
                                    store_for_refresh.update(cx, |s, cx| {
                                        s.refresh_provider_models(None, None, true, cx);
                                    });
                                }),
                        ),
                    )
                    .into_any_element()
                } else {
                    register_test_target(
                        div().id("models-clear-filter-wrap").child(
                            ZpButton::new("models-clear-filter")
                                .label("清除筛选")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.clear_filter(window, cx);
                                })),
                        ),
                    )
                    .into_any_element()
                })
                .into_any_element();
        }

        // 计算所有行共享的响应式列宽预算，保证 960px 总行宽严格 <= 960px 零裁切，1400px 铺满无留白
        let viewport_w_px: f32 = window.viewport_size().width.into();
        let budget = PoolRowColumnBudget::for_viewport(viewport_w_px);
        let filtered_rc = Rc::new(filtered);
        let item_count = filtered_rc.len();

        let list_el = uniform_list(
            "models-pool-list",
            item_count,
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                let drawer_pool = this.store.read(cx).model().models_drawer_pool.clone();
                let mut rows = Vec::with_capacity(range.len());
                for ix in range {
                    if let Some(pool) = filtered_rc.get(ix) {
                        rows.push(
                            this.render_pool_row(pool, drawer_pool.as_deref(), budget, cx)
                                .into_any_element(),
                        );
                    }
                }
                rows
            }),
        )
        .with_sizing_behavior(ListSizingBehavior::Infer)
        .track_scroll(&self.pool_list_scroll_handle)
        .w_full()
        .max_h_full();

        v_flex()
            .id("models-list-scroll")
            .size_full()
            .overflow_hidden()
            .bg(c.bench)
            .child(
                div()
                    .relative()
                    .w_full()
                    .max_h_full()
                    .flex_shrink_1()
                    .min_h_0()
                    .child(list_el)
                    .child(div().absolute().inset_0().child(
                        Scrollbar::vertical(&self.pool_list_scroll_handle).viewport_from_layout(),
                    )),
            )
            // 列表下方兄弟空白区：点击关闭抽屉（绝不作为行祖先包裹，杜绝冒泡吞并）
            .child(register_test_target(
                div()
                    .id("models-list-blank-area")
                    .flex_1()
                    .w_full()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_drawer_direct(window, cx);
                    })),
            ))
            .into_any_element()
    }

    fn render_pool_row(
        &self,
        pool: &PoolStatus,
        drawer_pool: Option<&str>,
        budget: PoolRowColumnBudget,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let reduced_motion = cx.reduce_motion();
        let model = self.store.read(cx).model();

        let pool_id = pool.pool.clone();
        let label = model.resolve_pool_display_name(&pool.pool);
        let host = pool_host(model, pool);
        let is_used = model.is_pool_used(&pool.pool);

        // 仅当抽屉在此行打开或用户显式键盘 ↑/↓ 导航至此行时才高亮
        let is_selected = drawer_pool == Some(pool.pool.as_str())
            || (drawer_pool.is_none()
                && self.keyboard_nav_active
                && self.selected_pool.as_deref() == Some(pool.pool.as_str()));

        // Column 2：固定宽度大号 8×16px MeterSegments + 永不截断的 avail/total 读数 + 固定槽状态点
        let ordered = ordered_keys_and_segments(model, pool);
        let all_segments: Vec<KeySegmentState> = ordered.iter().map(|(_, s)| *s).collect();
        let segment_cap = if all_segments.len() > MAX_VISIBLE_METER_SEGMENTS {
            6
        } else {
            MAX_VISIBLE_METER_SEGMENTS
        };
        let visible_segments: Vec<KeySegmentState> =
            all_segments.iter().copied().take(segment_cap).collect();
        let overflow_keys = all_segments.len().saturating_sub(segment_cap);

        let (avail, total) = model.pool_available_key_counts(pool);
        let rate_limited_count = all_segments
            .iter()
            .filter(|s| matches!(s, KeySegmentState::RateLimited))
            .count();
        let error_count = all_segments
            .iter()
            .filter(|s| matches!(s, KeySegmentState::Error))
            .count();
        let has_rate_limit = rate_limited_count > 0;
        let has_error = error_count > 0;
        let meter_summary = format!("{avail}/{total}");
        let meter_summary_color = if has_error {
            c.err_fg
        } else if has_rate_limit {
            c.warn_fg
        } else {
            c.ink_2
        };
        let meter_status_tip: Option<SharedString> = if has_error && has_rate_limit {
            Some(SharedString::from(format!(
                "{avail}/{total} 可用，{error_count} 把异常，{rate_limited_count} 把 429 限流"
            )))
        } else if has_error {
            Some(SharedString::from(format!(
                "{avail}/{total} 可用，{error_count} 把密钥异常"
            )))
        } else if has_rate_limit {
            Some(SharedString::from(format!(
                "{avail}/{total} 可用，{rate_limited_count} 把 429 限流"
            )))
        } else {
            None
        };
        let meter_dot_color = if has_error { c.err } else { c.warn };

        let meter_col = h_flex()
            .id(SharedString::from(format!("models-meter-col-{pool_id}")))
            .w(px_to_rems(budget.meter_col_px))
            .flex_shrink_0()
            .items_center()
            .gap(tokens.spacing.xs)
            .when_some(meter_status_tip, |this, tip| {
                this.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .child(
                MeterSegments::new(
                    SharedString::from(format!("models-meter-{pool_id}")),
                    visible_segments,
                )
                .large(),
            )
            .when(overflow_keys > 0, |this| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.mono, &fonts)
                        .zp_tabular_nums()
                        .child(format!("+{overflow_keys}")),
                )
            })
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(meter_summary_color)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(meter_summary),
            )
            // 固定占位 5px 状态圆点（仅异常/限流时显形，零行内文字追加与零位移）
            .child(
                div()
                    .size(tokens.layout.status_dot_size)
                    .flex_shrink_0()
                    .rounded(tokens.radius.full)
                    .bg(meter_dot_color)
                    .opacity(if has_error || has_rate_limit {
                        1.0
                    } else {
                        0.0
                    }),
            );

        // Column 3：可交互无框单色 SVG AgentStrip（展示已接管 Agent，点击直接将该供应商主模型绑定至对应 Agent）
        let interactive_chips = pool_interactive_agent_chips(model, &pool.pool);
        let chip_cap = if interactive_chips.len() > MAX_VISIBLE_AGENT_ICONS {
            MAX_VISIBLE_AGENT_ICONS.saturating_sub(1)
        } else {
            MAX_VISIBLE_AGENT_ICONS
        };
        let overflow_agents = interactive_chips.len().saturating_sub(chip_cap);
        let visible_chips: Vec<AgentChip> = interactive_chips.into_iter().take(chip_cap).collect();
        let store_for_strip = self.store.clone();
        let pool_id_for_strip = pool.pool.clone();

        let agents_col = h_flex()
            .w(px_to_rems(budget.agents_col_px))
            .flex_shrink_0()
            .overflow_hidden()
            .items_center()
            .gap(tokens.spacing.xs)
            .map(|this| {
                if visible_chips.is_empty() {
                    this.child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("未使用"),
                    )
                } else {
                    // 阻止点击 Agent 芯片时冒泡触发整行 ListRow 打开/关闭抽屉
                    let strip_wrap = div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            AgentStrip::new(
                                SharedString::from(format!("models-agents-{pool_id}")),
                                visible_chips,
                            )
                            .on_toggle(
                                move |agent_id: &SharedString, _, cx| {
                                    store_for_strip.update(cx, |s, cx| {
                                        s.assign_pool_primary_model_to_agent(
                                            &pool_id_for_strip,
                                            agent_id.as_ref(),
                                            cx,
                                        );
                                    });
                                },
                            ),
                        );
                    this.child(strip_wrap).when(overflow_agents > 0, |this| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(format!("+{overflow_agents}")),
                        )
                    })
                }
            });

        // Column 4：居中对称 VernierScaleView（窄窗自动收紧至 16 格）+ 永不截断的配额读数
        let quota_display = derive_pool_quota(model, pool);
        let quota_lit = self
            .watched_lit_intensity(&format!("quota:{}", pool.pool), cx)
            .max(self.watched_lit_intensity("quotas", cx));

        let quota_col = match quota_display {
            PoolQuotaDisplay::Ok {
                remaining_pct,
                used_pct,
                normalized,
                is_low,
                is_over_limit,
                readout,
                balance_display,
                ..
            } => {
                // 窄列表行超限时以紧凑 `"超限 142%"` 配合 `err_fg` 明确区分于剩余百分比，完整说明见悬停与抽屉
                let row_readout = if is_over_limit {
                    format!("超限 {:.0}%", used_pct)
                } else {
                    readout.clone()
                };
                let (animated_norm, animated_readout) =
                    if let Some(spring) = self.quota_springs.get(&pool.pool) {
                        let disp = spring.display_value().clamp(0.0, 100.0);
                        let norm = (disp / 100.0).clamp(0.0, 1.0) as f32;
                        let text = if is_over_limit {
                            row_readout.clone()
                        } else if !spring.is_settled() {
                            format!("{:.0}%", disp)
                        } else {
                            row_readout.clone()
                        };
                        (norm, text)
                    } else {
                        (normalized, row_readout.clone())
                    };

                // 正常 / 低配额读数用沉静 ink-3（让 warn 游标尖端承担警示）；超限用 err-fg 明确区分
                let base_color = if is_over_limit { c.err_fg } else { c.ink_3 };
                let readout_color = blend_event_lit_color(
                    base_color,
                    c.live_fg,
                    quota_lit,
                    &tokens.motion,
                    reduced_motion,
                );
                let quota_tip = if is_over_limit {
                    SharedString::from(format!("已用 {:.0}%（超限）", used_pct))
                } else if let Some(bal) = balance_display {
                    SharedString::from(format!("剩余 {:.0}%  余额 {bal}", remaining_pct))
                } else {
                    SharedString::from(format!("剩余配额 {:.0}%", remaining_pct))
                };

                h_flex()
                    .id(SharedString::from(format!("models-quota-col-{pool_id}")))
                    .w(px_to_rems(budget.quota_col_px))
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .tooltip(move |window, cx| Tooltip::new(quota_tip.clone()).build(window, cx))
                    .child(
                        VernierScaleView::new(
                            SharedString::from(format!("models-vernier-{pool_id}")),
                            animated_norm,
                        )
                        .tick_count(budget.vernier_ticks)
                        .major_every(budget.vernier_major_every)
                        .tone(if is_low {
                            VernierTone::Warn
                        } else {
                            VernierTone::Quota
                        }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_color(readout_color)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(animated_readout),
                    )
                    .into_any_element()
            }
            PoolQuotaDisplay::Unsupported(_) => div()
                .w(px_to_rems(budget.quota_col_px))
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("无配额接口")
                .into_any_element(),
            PoolQuotaDisplay::Unconfigured(_) => div()
                .w(px_to_rems(budget.quota_col_px))
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("未配置配额")
                .into_any_element(),
            PoolQuotaDisplay::Error(_) => div()
                .w(px_to_rems(budget.quota_col_px))
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.err_fg)
                .zp_text(tokens.typography.label, &fonts)
                .child("查询失败")
                .into_any_element(),
            PoolQuotaDisplay::Missing => div()
                .w(px_to_rems(budget.quota_col_px))
                .flex_shrink_0()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("—")
                .into_any_element(),
        };

        let middle = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(tokens.spacing.md)
            .child(meter_col)
            .child(agents_col)
            .child(quota_col);

        // Column 5 & 6（行尾）：紧凑延迟读数（永不截断）+ 去噪模型预览（<96px 降级为 "{n} 模型"）+ 悬停微弱箭头
        let latency_ms =
            pool_latency_ms(model, pool, self.probed_latencies.get(&pool.pool).copied());
        let latency_text = match latency_ms {
            Some(ms) => format_latency_compact(ms),
            None => "—".to_string(),
        };
        let latency_lit = self
            .watched_lit_intensity(&format!("probe:{}", pool.pool), cx)
            .max(quota_lit);
        let latency_color = blend_event_lit_color(
            c.ink_2,
            c.live_fg,
            latency_lit,
            &tokens.motion,
            reduced_motion,
        );

        let (models_preview, models_tip) =
            pool_models_preview_for_budget(model, pool, budget.compact_models_count);
        let models_preview_text = if models_preview.is_empty() {
            "—".to_string()
        } else {
            models_preview
        };
        let mut models_preview_el = OverflowTooltipText::new(
            SharedString::from(format!("models-preview-{pool_id}")),
            models_preview_text,
        )
        .role(if budget.compact_models_count {
            tokens.typography.label
        } else {
            tokens.typography.mono
        })
        .color(c.ink_3)
        .tabular_nums(budget.compact_models_count)
        .available_width_hint(px(budget.models_col_px))
        .w(px_to_rems(budget.models_col_px))
        .flex_shrink_0();
        if let Some(tip) = models_tip {
            models_preview_el = models_preview_el.full_text(tip);
        }

        let trailing = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(tokens.spacing.md)
            .child(
                div()
                    .w(px_to_rems(budget.latency_col_px))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_right()
                    .text_color(latency_color)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(latency_text),
            )
            .child(models_preview_el)
            .child(
                div()
                    .w(px_to_rems(CHEVRON_COL_WIDTH_PX))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .opacity(if is_selected { 1.0 } else { 0.0 })
                    .group_hover("row", |s| s.opacity(1.0))
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size(px_to_rems(13.0))
                            .text_color(c.ink_3),
                    ),
            );

        let click_pool_id = pool_id.clone();
        let row_test_id = SharedString::from(format!("models-row-{pool_id}"));
        let list_row = ListRow::new(
            SharedString::from(format!("models-list-row-{pool_id}")),
            label,
        )
        .leading_icon_path(provider_icon_path(&pool.pool))
        .subtitle(host)
        .selected(is_selected)
        .unused(!is_used)
        .show_unused_tag(false)
        .middle(middle)
        .trailing(trailing)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.click_pool_row(&click_pool_id, window, cx);
        }));

        register_test_target(
            div()
                .id(row_test_id)
                .w_full()
                .h(tokens.height.list_row)
                .child(list_row),
        )
    }

    // ---------------------------------------------------------------- 4. 468px Right DetailDrawer

    fn render_detail_drawer(
        &self,
        pool_id: &str,
        closing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let model = self.store.read(cx).model();
        let pool = model.find_pool_or_virtual(pool_id)?;
        let title = model.resolve_pool_display_name(&pool.pool);
        let host = pool_host(model, &pool);
        let routes = pool_routed_routes(model, &pool.pool);
        let is_custom_std = model.is_custom_provider_std_pool(&pool.pool);
        let is_oauth = model.is_provider_oauth_capable(&pool.plugin, &pool.pool);

        let meta_strip = self.render_drawer_meta_strip(&pool, window, cx);
        let custom_bar = is_custom_std.then(|| self.render_drawer_custom_std_bar(&pool, cx));
        let oauth_section = is_oauth.then(|| self.render_drawer_oauth_section(&pool, window, cx));
        let section_keys = self.render_drawer_keys_section(&pool, window, cx);
        let section_routes = self.render_drawer_routes_section(&pool.pool, &routes, cx);
        let section_models = self.render_drawer_models_section(&pool, window, cx);
        let footer = self.render_drawer_footer(&pool, &routes, window, cx);

        let mut drawer = DetailDrawer::new("models-detail-drawer", title)
            .icon_path(provider_icon_path(&pool.pool))
            .subtitle(host)
            .content_key(pool.pool.clone())
            .instant_swap(self.keyboard_nav_active)
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .child(meta_strip);

        if let Some(bar) = custom_bar {
            drawer = drawer.child(bar);
        }
        if let Some(oauth) = oauth_section {
            drawer = drawer.child(oauth);
        }

        let drawer = drawer
            .child(section_keys)
            .child(section_routes)
            .child(section_models)
            .footer(footer);

        Some(register_test_target(
            div()
                .id("models-drawer-host")
                .absolute()
                .top_0()
                .right_0()
                .bottom_0()
                .child(drawer),
        ))
    }

    /// 自定义 `provider-std` 供应商实例信息栏：展示实例 ID 并提供「编辑配置」入口。
    fn render_drawer_custom_std_bar(
        &self,
        pool: &PoolStatus,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let inst = self
            .store
            .read(cx)
            .model()
            .find_provider_std_instance(&pool.pool);
        let instance_id = inst
            .as_ref()
            .map_or_else(|| pool.pool.clone(), |i| i.id.clone());
        let view_for_edit = cx.entity().clone();
        let edit_id = instance_id.clone();

        h_flex()
            .id("models-drawer-custom-std-bar")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.sm)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("自定义实例"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(instance_id),
                    ),
            )
            .child(register_test_target(
                div().id("models-drawer-edit-custom-wrap").child(
                    ZpButton::new("models-drawer-edit-custom")
                        .small()
                        .ghost()
                        .label("编辑配置")
                        .on_click(move |_, window, cx| {
                            view_for_edit.update(cx, |this, cx| {
                                this.open_edit_custom_provider(&edit_id, window, cx);
                            });
                        }),
                ),
            ))
    }

    /// 抽屉 OAuth / 设备码浏览器授权分区（仅对支持 OAuth 鉴权的供应商展示）。
    fn render_drawer_oauth_section(
        &self,
        pool: &PoolStatus,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rem_size = window.rem_size();
        let oauth_primary_variant = if self.add_key_open || self.key_inline_editor.is_some() {
            ZpButtonVariant::Default
        } else {
            ZpButtonVariant::Primary
        };
        let model = self.store.read(cx).model();

        let active_flow = model
            .oauth_flow()
            .filter(|f| f.provider == pool.pool && f.plugin == pool.plugin)
            .cloned();
        let method = model.provider_oauth_method(&pool.plugin, &pool.pool);

        let store_for_start = self.store.clone();
        let start_plugin = pool.plugin.clone();
        let start_provider = pool.pool.clone();
        let start_method = method.clone();

        let store_for_cancel = self.store.clone();
        let view_for_copy = cx.entity().clone();
        let view_for_finish = cx.entity().clone();
        let copied = self.oauth_copied_feedback;

        v_flex()
            .id("models-drawer-oauth-section")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_baseline()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.headline, &fonts)
                            .child("账号授权"),
                    )
                    .when_some(method, |this, m| {
                        this.child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(oauth_method_label(&m)),
                        )
                    }),
            )
            .child(match active_flow {
                None => h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("通过浏览器设备码登录，凭据自动加密入池"),
                    )
                    .child(register_test_target(
                        div().id("models-oauth-start-wrap").child(
                            ZpButton::new("models-oauth-start")
                                .small()
                                .with_variant(oauth_primary_variant)
                                .icon(IconName::ExternalLink)
                                .label("浏览器授权登录")
                                .on_click(move |_, _, cx| {
                                    store_for_start.update(cx, |s, cx| {
                                        s.start_provider_oauth(
                                            &start_plugin,
                                            &start_provider,
                                            start_method.as_deref(),
                                            cx,
                                        );
                                    });
                                }),
                        ),
                    ))
                    .into_any_element(),
                Some(flow) if flow.stage == OAuthFlowStage::Authorizing => h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.control, &fonts)
                            .child("正在获取设备授权码…"),
                    )
                    .child(register_test_target(
                        div().id("models-oauth-cancel-wrap").child(
                            ZpButton::new("models-oauth-cancel")
                                .small()
                                .ghost()
                                .label("取消")
                                .on_click(move |_, _, cx| {
                                    store_for_cancel.update(cx, |s, cx| {
                                        s.cancel_provider_oauth(cx);
                                    });
                                }),
                        ),
                    ))
                    .into_any_element(),
                Some(flow) if flow.stage == OAuthFlowStage::Succeeded => h_flex()
                    .id("models-oauth-succeeded")
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .flex_shrink_0()
                                    .rounded(tokens.radius.full)
                                    .bg(c.live),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(c.live_fg)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("授权凭据已加密入池"),
                            ),
                    )
                    .child(register_test_target(
                        div().id("models-oauth-dismiss-wrap").child(
                            ZpButton::new("models-oauth-dismiss")
                                .small()
                                .ghost()
                                .label("完成")
                                .on_click(move |_, _, cx| {
                                    store_for_cancel.update(cx, |s, cx| {
                                        s.cancel_provider_oauth(cx);
                                    });
                                }),
                        ),
                    ))
                    .into_any_element(),
                Some(flow) => {
                    let is_finishing = flow.stage == OAuthFlowStage::Finishing;
                    let code_opt = flow.user_code.clone();
                    let uri_opt = flow.verification_uri.clone();
                    let err_opt = flow.error.clone();
                    let expires_text = flow
                        .expires_in_secs
                        .filter(|&s| s > 0)
                        .map(|s| format!("有效期 {} 分钟", s.div_ceil(60)));

                    v_flex()
                        .id("models-oauth-active-panel")
                        .w_full()
                        .p(tokens.spacing.md)
                        .rounded(tokens.radius.md)
                        .bg(c.bench)
                        .border_t_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.sm)
                        .when_some(code_opt, |this, code| {
                            let copy_code = code.clone();
                            this.child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(tokens.spacing.xxs)
                                            .child(
                                                div()
                                                    .text_color(c.ink_3)
                                                    .zp_text(tokens.typography.label, &fonts)
                                                    .child("设备授权码"),
                                            )
                                            .child(register_test_target(
                                                div()
                                                    .id("models-oauth-user-code")
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_color(c.ink)
                                                    .zp_text(tokens.typography.mono, &fonts)
                                                    .child(code),
                                            )),
                                    )
                                    .child(register_test_target(
                                        div().id("models-oauth-copy-code-wrap").child(
                                            ZpButton::new("models-oauth-copy-code")
                                                .small()
                                                .icon(if copied {
                                                    IconName::Check
                                                } else {
                                                    IconName::Copy
                                                })
                                                .fixed_width(px_to_rems(88.0).to_pixels(rem_size))
                                                .label(if copied {
                                                    "已复制"
                                                } else {
                                                    "复制授权码"
                                                })
                                                .on_click(move |_, _, cx| {
                                                    view_for_copy.update(cx, |this, cx| {
                                                        this.copy_oauth_code(&copy_code, cx);
                                                    });
                                                }),
                                        ),
                                    )),
                            )
                        })
                        .when_some(uri_opt, |this, uri| {
                            let open_uri = uri.clone();
                            this.child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        OverflowTooltipText::new("models-oauth-uri", uri)
                                            .role(tokens.typography.mono)
                                            .color(c.ink_2)
                                            .flex_1(),
                                    )
                                    .child(register_test_target(
                                        div().id("models-oauth-open-link-wrap").child(
                                            ZpButton::new("models-oauth-open-link")
                                                .small()
                                                .ghost()
                                                .icon(IconName::ExternalLink)
                                                .label("打开验证页")
                                                .on_click(move |_, _, cx| {
                                                    cx.open_url(&open_uri);
                                                }),
                                        ),
                                    )),
                            )
                        })
                        .when_some(expires_text, |this, exp| {
                            this.child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(exp),
                            )
                        })
                        .child(
                            ZpInput::new("models-oauth-callback-input", &self.oauth_callback_input)
                                .disabled(is_finishing),
                        )
                        .when_some(err_opt, |this, err| {
                            this.child(
                                div()
                                    .id("models-oauth-error")
                                    .w_full()
                                    .px(tokens.spacing.sm)
                                    .py(tokens.spacing.xs)
                                    .rounded(tokens.radius.sm)
                                    .bg(c.err_soft)
                                    .border_1()
                                    .border_color(c.err_line)
                                    .text_color(c.err_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(err),
                            )
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_end()
                                .gap(tokens.spacing.sm)
                                .child(register_test_target(
                                    div().id("models-oauth-cancel-wrap").child(
                                        ZpButton::new("models-oauth-cancel")
                                            .small()
                                            .ghost()
                                            .disabled(is_finishing)
                                            .label("取消")
                                            .on_click(move |_, _, cx| {
                                                store_for_cancel.update(cx, |s, cx| {
                                                    s.cancel_provider_oauth(cx);
                                                });
                                            }),
                                    ),
                                ))
                                .child(register_test_target(
                                    div().id("models-oauth-finish-wrap").child(
                                        ZpButton::new("models-oauth-finish")
                                            .small()
                                            .with_variant(oauth_primary_variant)
                                            .disabled(is_finishing)
                                            .label(if is_finishing {
                                                "验证中…"
                                            } else {
                                                "完成授权入池"
                                            })
                                            .on_click(move |_, window, cx| {
                                                view_for_finish.update(cx, |this, cx| {
                                                    this.submit_oauth_finish(window, cx);
                                                });
                                            }),
                                    ),
                                )),
                        )
                        .into_any_element()
                }
            })
    }

    /// 抽屉顶部单行固定三列 `cp-meta`（协议 | 首字延迟 + 测试 | 剩余配额 + 刷新），统一 `24px` 居中基线，永不折行。
    fn render_drawer_meta_strip(
        &self,
        pool: &PoolStatus,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rem_size = window.rem_size();
        let reduced_motion = cx.reduce_motion();
        let model = self.store.read(cx).model();

        let protocol_text = pool_protocol_label(model, pool);
        let latency_ms =
            pool_latency_ms(model, pool, self.probed_latencies.get(&pool.pool).copied());
        let latency_text = match latency_ms {
            Some(ms) => format_latency_compact(ms),
            None => "—".to_string(),
        };
        let quotas_loading = model.is_provider_quotas_loading();
        let quota_display = derive_pool_quota(model, pool);

        let quota_lit = self
            .watched_lit_intensity(&format!("quota:{}", pool.pool), cx)
            .max(self.watched_lit_intensity("quotas", cx));
        let probe_lit = self
            .watched_lit_intensity(&format!("probe:{}", pool.pool), cx)
            .max(quota_lit);

        let latency_color =
            blend_event_lit_color(c.ink, c.live_fg, probe_lit, &tokens.motion, reduced_motion);

        let probe_pool_id = pool.pool.clone();
        let view_for_probe = cx.entity().clone();
        let store_for_quotas = self.store.clone();
        let view_for_quotas = cx.entity().clone();
        let refresh_lit_key = format!("quota:{}", pool.pool);

        let quota_value_el = match quota_display {
            PoolQuotaDisplay::Ok {
                normalized,
                is_low,
                is_over_limit,
                readout,
                ..
            } => {
                let (anim_norm, anim_readout) =
                    if let Some(spring) = self.quota_springs.get(&pool.pool) {
                        let disp = spring.display_value().clamp(0.0, 100.0);
                        let norm = (disp / 100.0).clamp(0.0, 1.0) as f32;
                        let text = if is_over_limit {
                            readout
                        } else if !spring.is_settled() {
                            format!("{:.0}%", disp)
                        } else {
                            readout
                        };
                        (norm, text)
                    } else {
                        (normalized, readout)
                    };
                let base_color = if is_over_limit { c.err_fg } else { c.ink };
                let val_color = blend_event_lit_color(
                    base_color,
                    c.live_fg,
                    quota_lit,
                    &tokens.motion,
                    reduced_motion,
                );
                let drawer_ticks = if is_over_limit {
                    12
                } else {
                    QUOTA_VERNIER_COMPACT_TICKS
                };
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .child(
                        VernierScaleView::new(
                            SharedString::from(format!("models-drawer-vernier-{}", pool.pool)),
                            anim_norm,
                        )
                        .tick_count(drawer_ticks)
                        .major_every(4)
                        .tone(if is_low {
                            VernierTone::Warn
                        } else {
                            VernierTone::Quota
                        }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_color(val_color)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(anim_readout),
                    )
                    .into_any_element()
            }
            PoolQuotaDisplay::Unsupported(_) => div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.control, &fonts)
                .child("无配额接口")
                .into_any_element(),
            PoolQuotaDisplay::Unconfigured(_) => div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.control, &fonts)
                .child("未配置")
                .into_any_element(),
            PoolQuotaDisplay::Error(_) => div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.err_fg)
                .zp_text(tokens.typography.control, &fonts)
                .child("查询失败")
                .into_any_element(),
            PoolQuotaDisplay::Missing => div()
                .flex_shrink_0()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.control, &fonts)
                .child("—")
                .into_any_element(),
        };

        let meta_value_row_h = tokens.height.small_control;

        register_test_target(
            h_flex()
                .id("models-drawer-meta-strip")
                .w_full()
                .flex_nowrap()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .border_b_1()
                .border_color(c.line)
                .items_start()
                .justify_between()
                .gap(tokens.spacing.md)
                // 1. 协议（固定 3 列首列，多协议极端文本通过溢出感知提示单行截断，绝不换行推低抽屉正文）
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(tokens.spacing.xxs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("协议"),
                        )
                        .child(
                            h_flex().h(meta_value_row_h).min_w_0().items_center().child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!(
                                        "models-drawer-protocol-{}",
                                        pool.pool
                                    )),
                                    protocol_text,
                                )
                                .role(tokens.typography.name)
                                .color(c.ink)
                                .w_full(),
                            ),
                        ),
                )
                // 2. 首字延迟 + 测试连通
                .child(
                    v_flex()
                        .flex_shrink_0()
                        .gap(tokens.spacing.xxs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("首字延迟"),
                        )
                        .child(
                            h_flex()
                                .h(meta_value_row_h)
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .text_color(latency_color)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .zp_tabular_nums()
                                        .child(latency_text),
                                )
                                .child(register_test_target(
                                    div().id("models-drawer-probe-wrap").child(
                                        ZpButton::new("models-drawer-probe")
                                            .small()
                                            .ghost()
                                            .label("测试")
                                            .tooltip("测试连通")
                                            .on_click(move |_, _, cx| {
                                                view_for_probe.update(cx, |this, cx| {
                                                    this.probe_pool_latency(&probe_pool_id, cx);
                                                });
                                            }),
                                    ),
                                )),
                        ),
                )
                // 3. 剩余配额 + 刷新
                .child(
                    v_flex()
                        .flex_shrink_0()
                        .gap(tokens.spacing.xxs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("剩余配额"),
                        )
                        .child(
                            h_flex()
                                .h(meta_value_row_h)
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(quota_value_el)
                                .child(register_test_target(
                                    div().id("models-drawer-refresh-quotas-wrap").child(
                                        ZpButton::new("models-drawer-refresh-quotas")
                                            .small()
                                            .ghost()
                                            .fixed_width(px_to_rems(56.0).to_pixels(rem_size))
                                            .disabled(quotas_loading)
                                            .label(if quotas_loading {
                                                "刷新中"
                                            } else {
                                                "刷新"
                                            })
                                            .on_click(move |_, _, cx| {
                                                store_for_quotas.update(cx, |s, cx| {
                                                    s.refresh_provider_quotas(cx)
                                                });
                                                view_for_quotas.update(cx, |this, cx| {
                                                    this.restart_store_lit_in_demo(
                                                        &[
                                                            "quotas".to_string(),
                                                            refresh_lit_key.clone(),
                                                        ],
                                                        cx,
                                                    );
                                                });
                                            }),
                                    ),
                                )),
                        ),
                ),
        )
    }

    /// 抽屉分区 1：密钥列表（`15px Headline ink` 标题 + 行内折叠 `+ 添加密钥` 表单 + 单行 `40px` 密集行 + 悬停/聚焦浮层操作，零常驻 236px 空白槽位）。
    fn render_drawer_keys_section(
        &self,
        pool: &PoolStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rem_size = window.rem_size();
        let is_failover = !pool.strategy.eq_ignore_ascii_case("round_robin");
        let row_hover_bg = c.hover_on(c.slab);
        let (
            ordered_snapshots,
            supports_api_key,
            show_demo_429_toggle,
            demo_429_active,
            picker_pools,
        ) = {
            let model = self.store.read(cx).model();
            let ordered = ordered_keys_and_segments(model, pool);
            let snapshots: Vec<(PoolKeyStatus, KeySegmentState, u64, Option<String>, bool)> =
                ordered
                    .into_iter()
                    .map(|(key, seg_state)| {
                        let meta = model.key_meta(&pool.plugin, &pool.pool, key.id);
                        let requests = meta.map_or(0, |m| m.requests);
                        let last_error = meta.and_then(|m| m.last_error.clone());
                        let danger_action = DangerAction::RemovePoolKey {
                            plugin: pool.plugin.clone(),
                            pool: pool.pool.clone(),
                            key_id: key.id,
                        };
                        let is_armed = model.is_danger_armed(&danger_action);
                        (key, seg_state, requests, last_error, is_armed)
                    })
                    .collect();
            let is_oauth_only = model.is_provider_oauth_capable(&pool.plugin, &pool.pool)
                && !model.provider_capabilities().iter().any(|cap| {
                    cap.plugin_id == pool.plugin
                        && cap.provider_id == pool.pool
                        && cap.auth.iter().any(|a| a.eq_ignore_ascii_case("api_key"))
                });
            let show_429 = model.is_demo() && pool.pool == "anthropic";
            let demo_429 = model.is_demo_429_simulated();
            let pickers: Vec<(String, String, String)> = if self.add_key_from_unmatched_intake {
                model
                    .visible_model_pools()
                    .into_iter()
                    .filter(|p| {
                        !self.removed_pools.contains(&p.pool)
                            && !model.is_provider_oauth_capable(&p.plugin, &p.pool)
                    })
                    .map(|p| {
                        let disp = model.resolve_pool_display_name(&p.pool);
                        (p.plugin, p.pool, disp)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            (snapshots, !is_oauth_only, show_429, demo_429, pickers)
        };

        let action_btn_w = px_to_rems(44.0).to_pixels(rem_size);
        let remove_btn_w = px_to_rems(68.0).to_pixels(rem_size);

        let mut key_rows = Vec::with_capacity(ordered_snapshots.len());
        for (idx, (key, seg_state, requests, last_error, is_armed)) in
            ordered_snapshots.into_iter().enumerate()
        {
            let req_text = format_request_count(requests);

            let (cue_text, cue_tone) = key_segment_cue(seg_state, key.cooldown_secs);
            let cue_color = match cue_tone {
                StatusTone::Err => c.err_fg,
                StatusTone::Warn => c.warn_fg,
                StatusTone::Live => c.live_fg,
                StatusTone::Neutral => match seg_state {
                    KeySegmentState::Active => c.ink_2,
                    _ => c.ink_3,
                },
            };

            let danger_action = DangerAction::RemovePoolKey {
                plugin: pool.plugin.clone(),
                pool: pool.pool.clone(),
                key_id: key.id,
            };

            let key_uid = SharedString::from(format!("{}:{}:{}", pool.plugin, pool.pool, key.id));
            let row_group = SharedString::from(format!("models-krow-{key_uid}"));
            let masked_text = if key.masked.trim().is_empty() {
                "••••".to_string()
            } else {
                key.masked.clone()
            };
            // 仅在限流 / 异常时行内展示脱敏错误并附完整 Tooltip
            let inline_error = if matches!(
                seg_state,
                KeySegmentState::RateLimited | KeySegmentState::Error
            ) {
                last_error
            } else {
                None
            };
            let error_color = if matches!(seg_state, KeySegmentState::Error) {
                c.err_fg
            } else {
                c.warn_fg
            };

            // 单把密钥 4×12px 迷你状态竖条
            let (seg_w, seg_h) = tokens.layout.meter_small;
            let mini_seg = div()
                .w(seg_w)
                .h(seg_h)
                .flex_shrink_0()
                .rounded(tokens.radius.px)
                .map(|el| match seg_state {
                    KeySegmentState::Active => el.bg(c.ink),
                    KeySegmentState::Standby => el.bg(c.ink).opacity(0.28),
                    KeySegmentState::Disabled => el.border_1().border_color(c.line_strong),
                    KeySegmentState::RateLimited => el.bg(c.warn),
                    KeySegmentState::Error => el.bg(c.err),
                });

            let key_text_color = match seg_state {
                KeySegmentState::Active | KeySegmentState::RateLimited | KeySegmentState::Error => {
                    c.ink
                }
                KeySegmentState::Standby | KeySegmentState::Disabled => c.ink_3,
            };

            let view_for_up = cx.entity().clone();
            let up_pool = pool.pool.clone();
            let up_key_id = key.id;

            let view_for_label = cx.entity().clone();
            let label_plugin = pool.plugin.clone();
            let label_pool = pool.pool.clone();
            let label_key_id = key.id;
            let current_key_label = key.label.clone();

            let view_for_rotate = cx.entity().clone();
            let rotate_plugin = pool.plugin.clone();
            let rotate_pool = pool.pool.clone();
            let rotate_key_id = key.id;
            let rotate_current_label = key.label.clone();

            let store_for_remove = self.store.clone();
            let remove_action = danger_action.clone();

            let active_editor = self.key_inline_editor.as_ref().filter(|ed| {
                ed.plugin == pool.plugin && ed.pool == pool.pool && ed.key_id == key.id
            });
            let is_editing_this_key = active_editor.is_some();
            let key_label_text = key.label.trim().to_string();

            let row_focus = window
                .use_keyed_state(
                    SharedString::from(format!("models-key-row-fh-{key_uid}")),
                    cx,
                    |_, cx| cx.focus_handle(),
                )
                .read(cx)
                .clone();
            let actions_pinned =
                is_armed || is_editing_this_key || row_focus.contains_focused(window, cx);

            let main_row = h_flex()
                .id(SharedString::from(format!("models-key-row-{key_uid}")))
                .group(row_group.clone())
                .track_focus(&row_focus)
                .relative()
                .w_full()
                .min_h(tokens.height.dense_row)
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xs)
                .items_center()
                .gap(tokens.spacing.sm)
                .hover(move |s| s.bg(row_hover_bg))
                // 1. 01 序号（故障转移模式显示，均衡轮询留白保持对齐）
                .child(
                    div()
                        .w(px_to_rems(20.0))
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.mono, &fonts)
                        .zp_tabular_nums()
                        .child(if is_failover {
                            format!("{:02}", idx + 1)
                        } else {
                            String::new()
                        }),
                )
                // 2. 迷你状态竖条
                .child(mini_seg)
                // 3. 脱敏密钥 + 完整备注 + 行内 429 报错（静止态享受整行剩余宽度，零 236px 空白预留）
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(tokens.spacing.xxs)
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("models-key-masked-{key_uid}")),
                                masked_text,
                            )
                            .role(tokens.typography.mono)
                            .color(key_text_color)
                            .w_full(),
                        )
                        .when(!key_label_text.is_empty(), |this| {
                            this.child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("models-key-label-{key_uid}")),
                                    key_label_text,
                                )
                                .role(tokens.typography.label)
                                .color(c.ink_3)
                                .w_full(),
                            )
                        })
                        .when_some(inline_error, |this, err| {
                            this.child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("models-key-err-{key_uid}")),
                                    err,
                                )
                                .role(tokens.typography.label)
                                .color(error_color)
                                .w_full(),
                            )
                        }),
                )
                // 4. 静止态紧凑状态与请求数（仅占自身自然宽度，悬停/聚焦/武装时平滑隐去）
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(tokens.spacing.sm)
                        .opacity(if actions_pinned { 0.0 } else { 1.0 })
                        .group_hover(row_group.clone(), |s| s.opacity(0.0))
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(cue_color)
                                .zp_text(tokens.typography.label, &fonts)
                                .zp_tabular_nums()
                                .child(cue_text),
                        )
                        .child(
                            div()
                                .min_w(px_to_rems(44.0))
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_right()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(req_text),
                        ),
                )
                // 5. 悬停/键盘聚焦浮层操作胶囊（绝对定位右对齐，静止零宽度占位，零按钮裁切）
                .child(
                    h_flex()
                        .absolute()
                        .right(tokens.spacing.xl)
                        .top_0()
                        .bottom_0()
                        .pl(tokens.spacing.sm)
                        .bg(if actions_pinned { c.slab } else { row_hover_bg })
                        .justify_end()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .opacity(if actions_pinned { 1.0 } else { 0.0 })
                        .group_hover(row_group, |s| s.opacity(1.0).bg(row_hover_bg))
                        .when(is_failover, |this| {
                            this.child(register_test_target(
                                div()
                                    .id(SharedString::from(format!("models-key-up-{}", key.id)))
                                    .child(
                                        ZpButton::new(SharedString::from(format!(
                                            "models-key-up-btn-{key_uid}"
                                        )))
                                        .small()
                                        .ghost()
                                        .fixed_width(action_btn_w)
                                        .disabled(idx == 0)
                                        .label("上移")
                                        .on_click(
                                            move |_, _, cx| {
                                                view_for_up.update(cx, |this, cx| {
                                                    this.move_key_up(&up_pool, up_key_id, cx);
                                                });
                                            },
                                        ),
                                    ),
                            ))
                        })
                        .child(register_test_target(
                            div()
                                .id(SharedString::from(format!(
                                    "models-key-edit-label-{}",
                                    key.id
                                )))
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "models-key-edit-label-btn-{key_uid}"
                                    )))
                                    .small()
                                    .ghost()
                                    .fixed_width(action_btn_w)
                                    .selected(matches!(
                                        active_editor.map(|e| e.mode),
                                        Some(KeyInlineEditorMode::Label)
                                    ))
                                    .label("备注")
                                    .tooltip("编辑备注")
                                    .on_click(
                                        move |_, window, cx| {
                                            view_for_label.update(cx, |this, cx| {
                                                this.open_key_inline_editor(
                                                    KeyInlineEditorState {
                                                        plugin: label_plugin.clone(),
                                                        pool: label_pool.clone(),
                                                        key_id: label_key_id,
                                                        mode: KeyInlineEditorMode::Label,
                                                        error: None,
                                                    },
                                                    current_key_label.clone(),
                                                    window,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                ),
                        ))
                        .child(register_test_target(
                            div()
                                .id(SharedString::from(format!("models-key-rotate-{}", key.id)))
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "models-key-rotate-btn-{key_uid}"
                                    )))
                                    .small()
                                    .ghost()
                                    .fixed_width(action_btn_w)
                                    .selected(matches!(
                                        active_editor.map(|e| e.mode),
                                        Some(KeyInlineEditorMode::RotateSecret)
                                    ))
                                    .label("轮换")
                                    .tooltip("轮换密钥")
                                    .on_click(
                                        move |_, window, cx| {
                                            view_for_rotate.update(cx, |this, cx| {
                                                this.open_key_inline_editor(
                                                    KeyInlineEditorState {
                                                        plugin: rotate_plugin.clone(),
                                                        pool: rotate_pool.clone(),
                                                        key_id: rotate_key_id,
                                                        mode: KeyInlineEditorMode::RotateSecret,
                                                        error: None,
                                                    },
                                                    rotate_current_label.clone(),
                                                    window,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                ),
                        ))
                        .child(register_test_target(
                            div()
                                .id(SharedString::from(format!("models-key-remove-{}", key.id)))
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "models-key-remove-btn-{key_uid}"
                                    )))
                                    .small()
                                    .with_variant(if is_armed {
                                        ZpButtonVariant::Danger
                                    } else {
                                        ZpButtonVariant::Ghost
                                    })
                                    .confirm_pending(is_armed)
                                    .fixed_width(remove_btn_w)
                                    .label(if is_armed { "确认移除" } else { "移除" })
                                    .on_click(
                                        move |_, _, cx| {
                                            store_for_remove.update(cx, |s, cx| {
                                                s.trigger_danger_action(remove_action.clone(), cx);
                                            });
                                        },
                                    ),
                                ),
                        )),
                );

            let inline_editor_panel = active_editor.map(|ed| {
                let view_for_save = cx.entity().clone();
                let view_for_cancel = cx.entity().clone();
                let (title_label, save_label) = match ed.mode {
                    KeyInlineEditorMode::Label => ("编辑备注", "保存备注"),
                    KeyInlineEditorMode::RotateSecret => {
                        ("轮换密钥（保存后自动重置健康与 429 冷却状态）", "确认轮换")
                    }
                };
                let ed_err = ed.error.clone();
                v_flex()
                    .id(SharedString::from(format!("models-key-editor-{}", key.id)))
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.sm)
                    .child(
                        v_flex()
                            .w_full()
                            .p(tokens.spacing.sm)
                            .rounded(tokens.radius.md)
                            .bg(c.bench)
                            .border_t_1()
                            .border_color(c.line)
                            .gap(tokens.spacing.xs)
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(title_label),
                            )
                            .child(ZpInput::new(
                                "models-key-editor-input",
                                &self.key_editor_input,
                            ))
                            .when_some(ed_err, |this, err| {
                                this.child(
                                    div()
                                        .text_color(c.err_fg)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(err),
                                )
                            })
                            .child(
                                h_flex()
                                    .w_full()
                                    .justify_end()
                                    .items_center()
                                    .gap(tokens.spacing.xs)
                                    .child(register_test_target(
                                        div().id("models-key-editor-cancel-wrap").child(
                                            ZpButton::new("models-key-editor-cancel")
                                                .small()
                                                .ghost()
                                                .label("取消")
                                                .on_click(move |_, window, cx| {
                                                    view_for_cancel.update(cx, |this, cx| {
                                                        this.cancel_key_inline_editor(window, cx);
                                                    });
                                                }),
                                        ),
                                    ))
                                    .child(register_test_target(
                                        div().id("models-key-editor-save-wrap").child(
                                            ZpButton::new("models-key-editor-save")
                                                .small()
                                                .primary()
                                                .label(save_label)
                                                .on_click(move |_, window, cx| {
                                                    view_for_save.update(cx, |this, cx| {
                                                        this.submit_key_inline_editor(window, cx);
                                                    });
                                                }),
                                        ),
                                    )),
                            ),
                    )
            });

            key_rows.push(
                v_flex()
                    .w_full()
                    .child(main_row)
                    .when_some(inline_editor_panel, |this, panel| this.child(panel)),
            );
        }

        let store_for_demo_429 = self.store.clone();
        let view_for_toggle_add = cx.entity().clone();
        let add_btn_plugin = pool.plugin.clone();
        let add_btn_pool = pool.pool.clone();
        let add_open_now = self.add_key_open;

        // 行内折叠 `+ 添加密钥` 表单（API Key 供应商常驻可用，未匹配输入条时附带供应商选择器以防明文丢失）
        let add_key_panel = (supports_api_key && self.add_key_open).then(|| {
            let active_target_pool = self
                .add_key_target_pool
                .as_ref()
                .map(|(_, pid)| pid.as_str())
                .unwrap_or(pool.pool.as_str());
            let picker_chips: Vec<_> = picker_pools
                .into_iter()
                .map(|(p_plugin, p_pool, p_label)| {
                    let selected = p_pool == active_target_pool;
                    let view_for_pick = cx.entity().clone();
                    let pick_plugin = p_plugin.clone();
                    let pick_pool = p_pool.clone();
                    register_test_target(
                        div()
                            .id(SharedString::from(format!("models-add-key-pick-{p_pool}")))
                            .child(
                                ZpButton::new(SharedString::from(format!(
                                    "models-add-key-pick-btn-{p_pool}"
                                )))
                                .small()
                                .selected(selected)
                                .label(p_label)
                                .on_click(move |_, _, cx| {
                                    view_for_pick.update(cx, |this, cx| {
                                        this.select_add_key_target_pool(
                                            &pick_plugin,
                                            &pick_pool,
                                            cx,
                                        );
                                    });
                                }),
                            ),
                    )
                })
                .collect();

            let view_for_cancel = cx.entity().clone();
            let view_for_submit = cx.entity().clone();
            let add_err = self.add_key_error.clone();

            v_flex()
                .id("models-add-key-form")
                .w_full()
                .px(tokens.spacing.xl)
                .pb(tokens.spacing.sm)
                .child(
                    v_flex()
                        .w_full()
                        .p(tokens.spacing.sm)
                        .rounded(tokens.radius.md)
                        .bg(c.bench)
                        .border_t_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.xs)
                        .when(!picker_chips.is_empty(), |this| {
                            this.child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("选择目标供应商"),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .flex_wrap()
                                    .gap(tokens.spacing.xs)
                                    .children(picker_chips),
                            )
                        })
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("API Key（密文输入，经本机网关加密写入）"),
                        )
                        .child(ZpInput::new(
                            "models-add-key-secret-input",
                            &self.add_key_secret_input,
                        ))
                        .child(ZpInput::new(
                            "models-add-key-label-input",
                            &self.add_key_label_input,
                        ))
                        .when_some(add_err, |this, err| {
                            this.child(
                                div()
                                    .id("models-add-key-error")
                                    .text_color(c.err_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(err),
                            )
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .justify_end()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(register_test_target(
                                    div().id("models-add-key-cancel-wrap").child(
                                        ZpButton::new("models-add-key-cancel")
                                            .small()
                                            .ghost()
                                            .label("取消")
                                            .on_click(move |_, window, cx| {
                                                view_for_cancel.update(cx, |this, cx| {
                                                    this.close_add_key_form(window, cx);
                                                });
                                            }),
                                    ),
                                ))
                                .child(register_test_target(
                                    div().id("models-add-key-submit-wrap").child(
                                        ZpButton::new("models-add-key-submit")
                                            .small()
                                            .primary()
                                            .label("添加密钥")
                                            .on_click(move |_, window, cx| {
                                                view_for_submit.update(cx, |this, cx| {
                                                    this.submit_add_key(window, cx);
                                                });
                                            }),
                                    ),
                                )),
                        ),
                )
        });

        v_flex()
            .w_full()
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.xs)
            .child(
                h_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.xs)
                    .items_baseline()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.headline, &fonts)
                            .child("密钥列表"),
                    )
                    .child(
                        h_flex()
                            .items_baseline()
                            .gap(tokens.spacing.sm)
                            .when(supports_api_key, |this| {
                                this.child(register_test_target(
                                    div().id("models-drawer-add-key-toggle-wrap").child(
                                        ZpButton::new("models-drawer-add-key-toggle")
                                            .small()
                                            .ghost()
                                            .icon(IconName::Plus)
                                            .selected(add_open_now)
                                            .label("添加密钥")
                                            .on_click(move |_, window, cx| {
                                                view_for_toggle_add.update(cx, |this, cx| {
                                                    if this.add_key_open {
                                                        this.close_add_key_form(window, cx);
                                                    } else {
                                                        this.open_add_key_form(
                                                            &add_btn_plugin,
                                                            &add_btn_pool,
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                });
                                            }),
                                    ),
                                ))
                            })
                            .when(show_demo_429_toggle, |this| {
                                this.child(register_test_target(
                                    div().id("models-drawer-demo-429-wrap").child(
                                        ZpButton::new("models-drawer-demo-429")
                                            .small()
                                            .ghost()
                                            .fixed_width(px_to_rems(68.0).to_pixels(rem_size))
                                            .label(if demo_429_active {
                                                "恢复正常"
                                            } else {
                                                "模拟限流"
                                            })
                                            .tooltip(if demo_429_active {
                                                "结束演示 429 限流并恢复主密钥"
                                            } else {
                                                "模拟主密钥触发 429 限流并切换备用"
                                            })
                                            .on_click(move |_, _, cx| {
                                                store_for_demo_429.update(cx, |s, cx| {
                                                    s.toggle_demo_429_simulation(cx);
                                                });
                                            }),
                                    ),
                                ))
                            })
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("今日请求"),
                            ),
                    ),
            )
            .when_some(add_key_panel, |this, panel| this.child(panel))
            .when(key_rows.is_empty(), |this| {
                this.child(
                    div()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.sm)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("暂无密钥"),
                )
            })
            .children(key_rows)
    }

    /// 抽屉分区 2：「路由到这里」（展示去噪模型 ID、备用供应商与单色 Agent SVG 图标）。
    fn render_drawer_routes_section(
        &self,
        pool_id: &str,
        routes: &[PoolRouteEntry],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let known_peers = self.store.read(cx).model().known_remote_peer_ids();

        let mut unique_agents = BTreeSet::new();
        for route in routes {
            for (agent_id, _) in &route.agents {
                unique_agents.insert(agent_id.clone());
            }
        }
        let dependent_count = unique_agents.len();

        let route_rows: Vec<_> = routes
            .iter()
            .map(|route| {
                let is_idle = route.agents.is_empty();
                let fb_text = match &route.fallback_label {
                    Some(fb) => format!("备用 {fb}"),
                    None => "无备用".to_string(),
                };
                let remote_split = split_remote_node_model(&route.model_id, &known_peers, None);
                let short_model_id = match remote_split {
                    Some((_, model_part)) => model_part.to_string(),
                    None => strip_model_display_noise(&route.model_id, Some(pool_id)),
                };
                let remote_peer = remote_split.map(|(peer, _)| peer.to_string());

                v_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.sm)
                    .gap(tokens.spacing.xs)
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
                                    .when_some(remote_peer, |this, peer| {
                                        this.child(render_remote_node_marker(&peer, cx))
                                    })
                                    .child(
                                        OverflowTooltipText::new(
                                            SharedString::from(format!(
                                                "models-route-model-{}",
                                                route.model_id
                                            )),
                                            short_model_id,
                                        )
                                        .full_text(route.model_id.clone())
                                        .role(tokens.typography.mono)
                                        .color(if is_idle { c.ink_3 } else { c.ink })
                                        .flex_1(),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .min_w_0()
                                    .max_w(px_to_rems(160.0))
                                    .child(
                                        OverflowTooltipText::new(
                                            SharedString::from(format!(
                                                "models-route-fb-{}",
                                                route.model_id
                                            )),
                                            fb_text,
                                        )
                                        .role(tokens.typography.label)
                                        .color(c.ink_3),
                                    ),
                            ),
                    )
                    .child(if route.agents.is_empty() {
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("没有 Agent 使用")
                            .into_any_element()
                    } else {
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .flex_wrap()
                            .items_center()
                            .gap(tokens.spacing.md)
                            .children(route.agents.iter().map(|(agent_id, agent_name)| {
                                h_flex()
                                    .min_w_0()
                                    .max_w(px_to_rems(160.0))
                                    .items_center()
                                    .gap(tokens.spacing.xs)
                                    .child(
                                        svg()
                                            .path(agent_icon_path(agent_id))
                                            .size(px_to_rems(12.0))
                                            .text_color(c.ink_2)
                                            .flex_shrink_0(),
                                    )
                                    .child(
                                        OverflowTooltipText::new(
                                            SharedString::from(format!(
                                                "models-route-agent-{}-{agent_id}",
                                                route.model_id
                                            )),
                                            agent_name.clone(),
                                        )
                                        .role(tokens.typography.control)
                                        .color(c.ink_2)
                                        .flex_1(),
                                    )
                            }))
                            .into_any_element()
                    })
            })
            .collect();

        v_flex()
            .id("models-drawer-routes-section")
            .w_full()
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.xs)
            .child(
                h_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.xs)
                    .items_baseline()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.headline, &fonts)
                            .child("路由到这里"),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(format!("{dependent_count} 个 Agent")),
                    ),
            )
            .when(route_rows.is_empty(), |this| {
                this.child(
                    div()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.xs)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("当前没有模型路由指向此供应商"),
                )
            })
            .children(route_rows)
    }

    /// 抽屉分区 3：模型可见性（`15px Headline ink` 标题 + 复用共享 `ZpCheckbox`）。
    fn render_drawer_models_section(
        &self,
        pool: &PoolStatus,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rem_size = window.rem_size();
        let reduced_motion = cx.reduce_motion();
        let model = self.store.read(cx).model();

        let entry = find_pool_models_entry(model, pool).cloned();
        let refreshing = model.is_provider_models_refreshing();
        let models_lit = self
            .watched_lit_intensity("models", cx)
            .max(self.watched_lit_intensity(&format!("provider:{}", pool.pool), cx));
        let count_color = blend_event_lit_color(
            c.ink_3,
            c.live_fg,
            models_lit,
            &tokens.motion,
            reduced_motion,
        );

        let (enabled_count, total_count) = match &entry {
            Some(e) => (
                e.models.iter().filter(|m| m.enabled).count(),
                e.models.len(),
            ),
            None => (0, 0),
        };

        let store_for_refresh = self.store.clone();
        let view_for_refresh = cx.entity().clone();
        let refresh_plugin = pool.plugin.clone();
        let refresh_provider = entry
            .as_ref()
            .map_or_else(|| pool.pool.clone(), |e| e.provider_id.clone());
        let provider_lit_key = format!("provider:{}", pool.pool);

        let known_peers = Rc::new(model.known_remote_peer_ids());
        let entry_rc = entry.clone().map(Rc::new);
        let pool_name_for_list = pool.pool.clone();

        let fetch_error = entry
            .as_ref()
            .filter(|e| e.status == ProviderModelFetchStatus::Error)
            .and_then(|e| e.error.clone());

        let models_list_body = if total_count == 0 {
            div()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xs)
                .text_color(c.ink_3)
                .zp_text(tokens.typography.body, &fonts)
                .child("暂未获取模型列表")
                .into_any_element()
        } else {
            let visible_rows = total_count.min(8) as f32;
            let row_h = px_to_rems(44.0);
            let list_h = px_to_rems(visible_rows * 44.0);
            let entry_for_list = entry_rc.clone();
            let peers_for_list = known_peers.clone();

            let virtual_models = uniform_list(
                SharedString::from(format!("models-visibility-list-{}", pool.pool)),
                total_count,
                cx.processor(move |this, range: Range<usize>, window, cx| {
                    let tokens = zp_tokens(cx);
                    let c = tokens.colors;
                    let fonts = zp_fonts(cx);
                    let focus_stroke_width = tokens.layout.focus_stroke_width;
                    let Some(ref e) = entry_for_list else {
                        return Vec::new();
                    };

                    let mut rows = Vec::with_capacity(range.len());
                    for ix in range {
                        let Some(item) = e.models.get(ix) else {
                            continue;
                        };
                        let checked = item.enabled;
                        let store_for_row = this.store.clone();
                        let store_for_cb = this.store.clone();
                        let plugin_id = e.plugin_id.clone();
                        let provider_id = e.provider_id.clone();
                        let model_id = item.id.clone();
                        let row_uid = SharedString::from(format!("{}:{}", provider_id, item.id));
                        let remote_split = split_remote_node_model(
                            &item.id,
                            &peers_for_list,
                            item.owned_by.as_deref(),
                        );
                        let remote_peer = remote_split.map(|(peer, _)| peer.to_string());
                        let short_id = match remote_split {
                            Some((_, model_part)) => model_part.to_string(),
                            None => strip_model_display_noise(&item.id, Some(&pool_name_for_list)),
                        };
                        let raw_name = item.name.trim();
                        let name_uses_id = raw_name.is_empty() || raw_name == item.id;
                        let (display_name, display_name_full) = if name_uses_id {
                            (short_id.clone(), item.id.clone())
                        } else {
                            (raw_name.to_string(), raw_name.to_string())
                        };
                        let show_id_sub = !name_uses_id && display_name != short_id;
                        let limit_summary = item
                            .limit
                            .as_ref()
                            .and_then(|l| l.context)
                            .map(format_token_limit);

                        let cb_plugin = plugin_id.clone();
                        let cb_provider = provider_id.clone();
                        let cb_model = model_id.clone();
                        let checkbox = ZpCheckbox::new(
                            SharedString::from(format!("models-visibility-cb-{row_uid}")),
                            checked,
                        )
                        .accessibility_label(display_name.clone())
                        .on_toggle(move |_, _, cx| {
                            store_for_cb.update(cx, |s, cx| {
                                s.set_provider_model_enabled(
                                    &cb_plugin,
                                    &cb_provider,
                                    &cb_model,
                                    !checked,
                                    cx,
                                );
                            });
                        });

                        let row_fh = window
                            .use_keyed_state(
                                SharedString::from(format!("models-visibility-fh-{row_uid}")),
                                cx,
                                |_, cx| cx.focus_handle().tab_stop(true),
                            )
                            .read(cx)
                            .clone();

                        rows.push(
                            div()
                                .id(SharedString::from(format!(
                                    "models-visibility-row-{row_uid}"
                                )))
                                .key_context(MODELS_CONTROL_KEY_CONTEXT)
                                .w_full()
                                .h(row_h)
                                .px(tokens.spacing.xl)
                                .py(tokens.spacing.xs)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .test_support()
                                .track_focus(&row_fh)
                                .focus_visible(move |s| {
                                    s.shadow(inset_focus_shadow(c.ink, focus_stroke_width))
                                })
                                .hover(move |s| s.bg(c.hover))
                                .active(move |s| s.bg(c.pressed))
                                .on_click(move |_, _, cx| {
                                    store_for_row.update(cx, |s, cx| {
                                        s.set_provider_model_enabled(
                                            &plugin_id,
                                            &provider_id,
                                            &model_id,
                                            !checked,
                                            cx,
                                        );
                                    });
                                })
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap(tokens.spacing.sm)
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "models-visibility-cb-wrap-{row_uid}"
                                                )))
                                                .on_click(|_, _, cx| cx.stop_propagation())
                                                .child(checkbox),
                                        )
                                        .when_some(remote_peer, |this, peer| {
                                            this.child(render_remote_node_marker(&peer, cx))
                                        })
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap(tokens.spacing.xxs)
                                                .child(
                                                    OverflowTooltipText::new(
                                                        SharedString::from(format!(
                                                            "models-vis-name-{row_uid}"
                                                        )),
                                                        display_name,
                                                    )
                                                    .full_text(display_name_full)
                                                    .role(if name_uses_id {
                                                        tokens.typography.mono
                                                    } else {
                                                        tokens.typography.name
                                                    })
                                                    .color(if checked { c.ink } else { c.ink_3 })
                                                    .w_full(),
                                                )
                                                .when(show_id_sub, |this| {
                                                    this.child(
                                                        OverflowTooltipText::new(
                                                            SharedString::from(format!(
                                                                "models-vis-id-{row_uid}"
                                                            )),
                                                            short_id,
                                                        )
                                                        .full_text(item.id.clone())
                                                        .role(tokens.typography.mono)
                                                        .color(c.ink_3)
                                                        .w_full(),
                                                    )
                                                }),
                                        ),
                                )
                                .when_some(limit_summary, |this, lim| {
                                    this.child(
                                        div()
                                            .flex_shrink_0()
                                            .whitespace_nowrap()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.mono, &fonts)
                                            .zp_tabular_nums()
                                            .child(lim),
                                    )
                                })
                                .into_any_element(),
                        );
                    }
                    rows
                }),
            )
            .track_scroll(&self.models_visibility_scroll_handle)
            .w_full()
            .h(list_h);

            div()
                .relative()
                .w_full()
                .h(list_h)
                .child(virtual_models)
                .when(total_count > 8, |this| {
                    this.child(
                        div().absolute().inset_0().child(
                            Scrollbar::vertical(&self.models_visibility_scroll_handle)
                                .viewport_from_layout(),
                        ),
                    )
                })
                .into_any_element()
        };

        v_flex()
            .w_full()
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.xs)
            .child(
                h_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.xs)
                    .items_baseline()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        h_flex()
                            .items_baseline()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.headline, &fonts)
                                    .child("模型可见性"),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(count_color)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("{enabled_count}/{total_count}")),
                            ),
                    )
                    .child(register_test_target(
                        div().id("models-drawer-refresh-models-wrap").child(
                            ZpButton::new("models-drawer-refresh-models")
                                .small()
                                .ghost()
                                .fixed_width(px_to_rems(88.0).to_pixels(rem_size))
                                .disabled(refreshing)
                                .label(if refreshing {
                                    "刷新中…"
                                } else {
                                    "刷新模型目录"
                                })
                                .on_click(move |_, _, cx| {
                                    store_for_refresh.update(cx, |s, cx| {
                                        s.refresh_provider_models(
                                            Some(refresh_plugin.clone()),
                                            Some(refresh_provider.clone()),
                                            true,
                                            cx,
                                        );
                                    });
                                    view_for_refresh.update(cx, |this, cx| {
                                        this.restart_store_lit_in_demo(
                                            &["models".to_string(), provider_lit_key.clone()],
                                            cx,
                                        );
                                    });
                                }),
                        ),
                    )),
            )
            .when_some(fetch_error, |this, err| {
                this.child(
                    div()
                        .w_full()
                        .px(tokens.spacing.xl)
                        .overflow_hidden()
                        .text_color(c.err_fg)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(err),
                )
            })
            .child(models_list_body)
    }

    /// 抽屉底部内凹 `bench` 底栏：本机网关加密说明（武装时切换实时影响警告）+ 固定宽两段确认「移除供应商」。
    fn render_drawer_footer(
        &self,
        pool: &PoolStatus,
        routes: &[PoolRouteEntry],
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rem_size = window.rem_size();

        let armed = self.armed_remove_provider.as_deref() == Some(pool.pool.as_str());
        let note_text = if armed {
            build_remove_provider_impact(routes)
        } else {
            "密钥经本机网关加密保存，不写入 Agent 明文配置".to_string()
        };
        let note_color = if armed { c.warn_fg } else { c.ink_3 };

        let view_handle = cx.entity().clone();
        let pool_id = pool.pool.clone();

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.md)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(note_color)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(note_text),
            )
            .child(register_test_target(
                div().id("models-drawer-remove-provider-wrap").child(
                    ZpButton::new("models-drawer-remove-provider")
                        .small()
                        .with_variant(if armed {
                            crate::ui::components::ZpButtonVariant::Danger
                        } else {
                            crate::ui::components::ZpButtonVariant::Ghost
                        })
                        .fixed_width(px_to_rems(84.0).to_pixels(rem_size))
                        .label(if armed {
                            "确认移除"
                        } else {
                            "移除供应商"
                        })
                        .on_click(move |_, _, cx| {
                            view_handle.update(cx, |this, cx| {
                                this.click_remove_provider(&pool_id, cx);
                            });
                        }),
                ),
            ))
    }

    // ---------------------------------------------------------------- 5. 468px Custom provider-std Drawer

    fn render_custom_provider_drawer(
        &self,
        draft: &CustomProviderDraft,
        closing: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rem_size = window.rem_size();

        let is_edit = draft.editing_id.is_some();
        let editing_id = draft.editing_id.clone();
        let title = if is_edit {
            "编辑自定义供应商"
        } else {
            "添加自定义供应商"
        };
        let saving = draft.saving;
        let error_msg = draft.error.clone();
        let active_protocol = normalize_std_protocol(&self.custom_protocol_draft);
        let delete_armed = editing_id
            .as_deref()
            .is_some_and(|id| self.armed_delete_custom_provider.as_deref() == Some(id));

        let view_for_proto = cx.entity().clone();
        let view_for_save = cx.entity().clone();
        let view_for_cancel = cx.entity().clone();
        let view_for_delete = cx.entity().clone();

        let form_body = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.lg)
            // 1. 展示名称
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("展示名称"),
                    )
                    .child(
                        ZpInput::new("models-custom-label-input", &self.custom_label_input)
                            .disabled(saving),
                    ),
            )
            // 2. 实例 ID
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(if is_edit {
                                "实例 ID（已锁定）"
                            } else {
                                "实例 ID"
                            }),
                    )
                    .child(
                        ZpInput::new("models-custom-id-input", &self.custom_id_input)
                            .disabled(saving || is_edit),
                    ),
            )
            // 3. 协议选择（OpenAI / Anthropic / Gemini）
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("上游协议"),
                    )
                    .child(register_test_target(
                        div().id("models-custom-protocol-segment-wrap").child(
                            SegmentedUnderline::new(
                                "models-custom-protocol-segment",
                                vec![
                                    SegmentItem::new("openai", "OpenAI"),
                                    SegmentItem::new("anthropic", "Anthropic"),
                                    SegmentItem::new("gemini", "Gemini"),
                                ],
                                active_protocol,
                            )
                            .on_select(
                                move |selected: &SharedString, _, cx| {
                                    view_for_proto.update(cx, |this, cx| {
                                        this.custom_protocol_draft =
                                            normalize_std_protocol(selected.as_ref()).to_string();
                                        this.store.update(cx, |s, cx| {
                                            s.set_custom_provider_protocol(selected.as_ref(), cx);
                                        });
                                        cx.notify();
                                    });
                                },
                            ),
                        ),
                    )),
            )
            // 4. Base URL
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("Base URL"),
                    )
                    .child(
                        ZpInput::new("models-custom-url-input", &self.custom_url_input)
                            .disabled(saving),
                    ),
            )
            // 5. 可选首把 API Key（仅新增模式显示）
            .when(!is_edit, |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("初始 API Key（可选）"),
                        )
                        .child(
                            ZpInput::new("models-custom-key-input", &self.custom_key_input)
                                .disabled(saving),
                        ),
                )
            })
            // 校验或保存错误
            .when_some(error_msg, |this, err| {
                this.child(
                    div()
                        .id("models-custom-provider-error")
                        .w_full()
                        .px(tokens.spacing.md)
                        .py(tokens.spacing.sm)
                        .rounded(tokens.radius.md)
                        .bg(c.err_soft)
                        .border_1()
                        .border_color(c.err_line)
                        .text_color(c.err_fg)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(err),
                )
            });

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(if let Some(del_id) = editing_id {
                register_test_target(
                    div().id("models-custom-delete-wrap").child(
                        ZpButton::new("models-custom-delete")
                            .small()
                            .with_variant(if delete_armed {
                                crate::ui::components::ZpButtonVariant::Danger
                            } else {
                                crate::ui::components::ZpButtonVariant::Ghost
                            })
                            .confirm_pending(delete_armed)
                            .fixed_width(px_to_rems(88.0).to_pixels(rem_size))
                            .label(if delete_armed {
                                "确认删除"
                            } else {
                                "删除供应商"
                            })
                            .on_click(move |_, window, cx| {
                                view_for_delete.update(cx, |this, cx| {
                                    this.click_delete_custom_provider_in_drawer(
                                        &del_id, window, cx,
                                    );
                                });
                            }),
                    ),
                )
                .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("保存后自动授予出站域名白名单")
                    .into_any_element()
            })
            .child(
                h_flex()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(register_test_target(
                        div().id("models-custom-cancel-wrap").child(
                            ZpButton::new("models-custom-cancel")
                                .small()
                                .ghost()
                                .disabled(saving)
                                .label("取消")
                                .on_click(move |_, window, cx| {
                                    view_for_cancel.update(cx, |this, cx| {
                                        this.close_drawer_direct(window, cx);
                                    });
                                }),
                        ),
                    ))
                    .child(register_test_target(
                        div().id("models-custom-save-wrap").child(
                            ZpButton::new("models-custom-save")
                                .small()
                                .primary()
                                .disabled(saving)
                                .label(if saving {
                                    "保存中…"
                                } else {
                                    "保存供应商"
                                })
                                .on_click(move |_, window, cx| {
                                    view_for_save.update(cx, |this, cx| {
                                        this.submit_custom_provider(window, cx);
                                    });
                                }),
                        ),
                    )),
            );

        let drawer = DetailDrawer::new("models-custom-provider-drawer", title)
            .subtitle("自定义兼容供应商")
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .child(form_body)
            .footer(footer);

        register_test_target(
            div()
                .id("models-custom-drawer-host")
                .absolute()
                .top_0()
                .right_0()
                .bottom_0()
                .child(drawer),
        )
    }

    // ---------------------------------------------------------------- 6. 468px Low-Frequency Advanced Routing Drawer

    fn render_advanced_routing_drawer(
        &self,
        closing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let focus_stroke_width = tokens.layout.focus_stroke_width;
        let model = self.store.read(cx).model();
        let known_peers = model.known_remote_peer_ids();
        let available_targets = model.available_route_targets();
        let proto_summary = protocol_engine_summary(model.protocol_status());

        let current_default = self
            .adv_default_route_input
            .read(cx)
            .value()
            .trim()
            .to_string();

        // 分区 1：全局默认路由（支持单色远程节点标记与完整键盘 Tab + Space/Enter 选择）
        let default_pick_chips: Vec<_> = available_targets
            .iter()
            .take(8)
            .map(|target| {
                let is_selected = current_default == *target;
                let target_click = target.clone();
                let view_for_pick = cx.entity().clone();
                let remote = split_remote_node_model(target, &known_peers, None);
                let display_text = match remote {
                    Some((_, m)) => m.to_string(),
                    None => strip_model_display_noise(target, None),
                };
                let remote_peer = remote.map(|(p, _)| p.to_string());
                let chip_fh = window
                    .use_keyed_state(
                        SharedString::from(format!("models-adv-default-pick-fh-{target}")),
                        cx,
                        |_, cx| cx.focus_handle().tab_stop(true),
                    )
                    .read(cx)
                    .clone();

                h_flex()
                    .id(SharedString::from(format!(
                        "models-adv-default-pick-{target}"
                    )))
                    .key_context(MODELS_CONTROL_KEY_CONTEXT)
                    .h(tokens.height.small_control)
                    .px(tokens.spacing.sm)
                    .rounded(tokens.radius.sm)
                    .border_1()
                    .border_color(if is_selected { c.ink } else { c.line })
                    .bg(if is_selected { c.slab } else { c.bench })
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .test_support()
                    .track_focus(&chip_fh)
                    .focus_visible(move |s| s.shadow(inset_focus_shadow(c.ink, focus_stroke_width)))
                    .hover(move |s| s.bg(c.hover_on(c.slab)))
                    .on_click(move |_, window, cx| {
                        view_for_pick.update(cx, |this, cx| {
                            this.adv_default_route_input.update(cx, |input, cx| {
                                input.set_value(target_click.clone(), window, cx);
                            });
                            cx.notify();
                        });
                    })
                    .when_some(remote_peer, |this, peer| {
                        this.child(render_remote_node_marker(&peer, cx))
                    })
                    .child(
                        div().max_w(px_to_rems(180.0)).min_w_0().child(
                            OverflowTooltipText::new(
                                SharedString::from(format!(
                                    "models-adv-default-pick-text-{target}"
                                )),
                                display_text,
                            )
                            .full_text(target.clone())
                            .role(tokens.typography.mono)
                            .color(if is_selected {
                                c.ink
                            } else {
                                c.ink_2
                            }),
                        ),
                    )
                    .into_any_element()
            })
            .collect();

        let section_default = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child("全局默认路由"),
            )
            .child(ZpInput::new(
                "models-adv-default-route-input",
                &self.adv_default_route_input,
            ))
            .when(!default_pick_chips.is_empty(), |this| {
                this.child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .gap(tokens.spacing.xs)
                        .children(default_pick_chips),
                )
            });

        // 分区 2：虚拟路由别名（alias -> target，支持增删与远程节点单色标记）
        let alias_rows: Vec<_> = self
            .adv_router_draft
            .aliases
            .iter()
            .map(|(alias, target)| {
                let alias_del = alias.clone();
                let view_for_del = cx.entity().clone();
                let remote = split_remote_node_model(target, &known_peers, None);
                let target_model_text = match remote {
                    Some((_, m)) => m.to_string(),
                    None => target.clone(),
                };
                let remote_peer = remote.map(|(p, _)| p.to_string());

                h_flex()
                    .id(SharedString::from(format!("models-adv-alias-row-{alias}")))
                    .w_full()
                    .min_h(tokens.height.command_item)
                    .py(tokens.spacing.xs)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px_to_rems(120.0))
                                    .truncate()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(alias.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(c.ink_4)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child("→"),
                            )
                            .when_some(remote_peer, |this, peer| {
                                this.child(render_remote_node_marker(&peer, cx))
                            })
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("models-adv-alias-target-{alias}")),
                                    target_model_text,
                                )
                                .full_text(target.clone())
                                .role(tokens.typography.mono)
                                .color(c.ink_2)
                                .flex_1(),
                            ),
                    )
                    .child(register_test_target(
                        div()
                            .id(SharedString::from(format!(
                                "models-adv-alias-remove-{alias}"
                            )))
                            .child(
                                ZpButton::new(SharedString::from(format!(
                                    "models-adv-alias-remove-btn-{alias}"
                                )))
                                .small()
                                .ghost()
                                .label("移除")
                                .on_click(move |_, _, cx| {
                                    view_for_del.update(cx, |this, cx| {
                                        this.remove_adv_alias(&alias_del, cx);
                                    });
                                }),
                            ),
                    ))
            })
            .collect();

        let view_for_add_alias = cx.entity().clone();
        let section_aliases =
            v_flex()
                .id("models-adv-aliases-section")
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .border_b_1()
                .border_color(c.line)
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .w_full()
                        .items_baseline()
                        .justify_between()
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.headline, &fonts)
                                .child("虚拟路由别名"),
                        )
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(format!("{} 条", self.adv_router_draft.aliases.len())),
                        ),
                )
                .when(alias_rows.is_empty(), |this| {
                    this.child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("尚未配置虚拟路由别名"),
                    )
                })
                .children(alias_rows)
                .child(
                    v_flex()
                        .w_full()
                        .pt(tokens.spacing.xs)
                        .gap(tokens.spacing.xs)
                        .child(
                            h_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(div().w(px_to_rems(132.0)).flex_shrink_0().child(
                                    ZpInput::new("models-adv-alias-key", &self.adv_alias_key_input),
                                ))
                                .child(div().flex_1().min_w_0().child(ZpInput::new(
                                    "models-adv-alias-target",
                                    &self.adv_alias_target_input,
                                ))),
                        )
                        .child(
                            h_flex().w_full().justify_end().child(register_test_target(
                                div().id("models-adv-alias-add-wrap").child(
                                    ZpButton::new("models-adv-alias-add")
                                        .small()
                                        .icon(IconName::Plus)
                                        .label("添加别名")
                                        .on_click(move |_, window, cx| {
                                            view_for_add_alias.update(cx, |this, cx| {
                                                this.add_adv_alias(window, cx);
                                            });
                                        }),
                                ),
                            )),
                        ),
                );

        // 分区 3：自定义路由策略开关（跨安全域备用 & 协议转换）+ 远程节点模型来源标记
        let route_policy_rows: Vec<_> = self
            .adv_router_draft
            .routes
            .iter()
            .enumerate()
            .map(|(ix, route)| {
                let route_name = route.name.clone();
                let allow_cross_zone = route.allow_cross_zone_fallback;
                let allow_proto_trans = route.allow_protocol_translation;
                let remote_split = split_remote_node_model(&route_name, &known_peers, None);
                let peer_from_cand = route
                    .candidates
                    .iter()
                    .find(|c| c.target.as_deref() == Some("peer"))
                    .and_then(|c| c.peer_id.clone());
                let remote_peer = remote_split.map(|(p, _)| p.to_string()).or(peer_from_cand);
                let display_route = match remote_split {
                    Some((_, m)) => m.to_string(),
                    None => route_name.clone(),
                };

                let view_for_cz = cx.entity().clone();
                let view_for_cz_cb = cx.entity().clone();
                let view_for_pt = cx.entity().clone();
                let view_for_pt_cb = cx.entity().clone();

                v_flex()
                    .id(SharedString::from(format!(
                        "models-adv-route-row-{route_name}"
                    )))
                    .w_full()
                    .py(tokens.spacing.sm)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .when_some(remote_peer, |this, peer| {
                                this.child(render_remote_node_marker(&peer, cx))
                            })
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!(
                                        "models-adv-route-name-{route_name}"
                                    )),
                                    display_route,
                                )
                                .full_text(route_name.clone())
                                .role(tokens.typography.mono)
                                .color(c.ink)
                                .flex_1(),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(tokens.spacing.lg)
                            .child(register_test_target(
                                h_flex()
                                    .id(SharedString::from(format!(
                                        "models-adv-cross-zone-{route_name}"
                                    )))
                                    .items_center()
                                    .gap(tokens.spacing.xs)
                                    .on_click(move |_, _, cx| {
                                        view_for_cz.update(cx, |this, cx| {
                                            if let Some(r) =
                                                this.adv_router_draft.routes.get_mut(ix)
                                            {
                                                r.allow_cross_zone_fallback =
                                                    !r.allow_cross_zone_fallback;
                                                cx.notify();
                                            }
                                        });
                                    })
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "models-adv-cross-zone-cb-wrap-{ix}"
                                            )))
                                            .on_click(|_, _, cx| cx.stop_propagation())
                                            .child(
                                                ZpCheckbox::new(
                                                    SharedString::from(format!(
                                                        "models-adv-cross-zone-cb-{ix}"
                                                    )),
                                                    allow_cross_zone,
                                                )
                                                .accessibility_label("跨安全域备用")
                                                .on_toggle(move |_, _, cx| {
                                                    view_for_cz_cb.update(cx, |this, cx| {
                                                        if let Some(r) =
                                                            this.adv_router_draft.routes.get_mut(ix)
                                                        {
                                                            r.allow_cross_zone_fallback =
                                                                !r.allow_cross_zone_fallback;
                                                            cx.notify();
                                                        }
                                                    });
                                                }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .whitespace_nowrap()
                                            .text_color(c.ink_2)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child("跨安全域备用"),
                                    ),
                            ))
                            .child(register_test_target(
                                h_flex()
                                    .id(SharedString::from(format!(
                                        "models-adv-proto-trans-{route_name}"
                                    )))
                                    .items_center()
                                    .gap(tokens.spacing.xs)
                                    .on_click(move |_, _, cx| {
                                        view_for_pt.update(cx, |this, cx| {
                                            if let Some(r) =
                                                this.adv_router_draft.routes.get_mut(ix)
                                            {
                                                r.allow_protocol_translation =
                                                    !r.allow_protocol_translation;
                                                cx.notify();
                                            }
                                        });
                                    })
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "models-adv-proto-trans-cb-wrap-{ix}"
                                            )))
                                            .on_click(|_, _, cx| cx.stop_propagation())
                                            .child(
                                                ZpCheckbox::new(
                                                    SharedString::from(format!(
                                                        "models-adv-proto-trans-cb-{ix}"
                                                    )),
                                                    allow_proto_trans,
                                                )
                                                .accessibility_label("允许协议转换")
                                                .on_toggle(move |_, _, cx| {
                                                    view_for_pt_cb.update(cx, |this, cx| {
                                                        if let Some(r) =
                                                            this.adv_router_draft.routes.get_mut(ix)
                                                        {
                                                            r.allow_protocol_translation =
                                                                !r.allow_protocol_translation;
                                                            cx.notify();
                                                        }
                                                    });
                                                }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .whitespace_nowrap()
                                            .text_color(c.ink_2)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child("允许协议转换"),
                                    ),
                            )),
                    )
            })
            .collect();

        let section_routes = v_flex()
            .id("models-adv-routes-policy-section")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.xs)
            .child(
                h_flex()
                    .w_full()
                    .items_baseline()
                    .justify_between()
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.headline, &fonts)
                            .child("路由安全域与协议转换"),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(proto_summary),
                    ),
            )
            .when(route_policy_rows.is_empty(), |this| {
                this.child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("暂无模型路由组"),
                )
            })
            .children(route_policy_rows);

        // 分区 4：全局最大上下文 Token 上限（ModelPolicyDto.global_max_context_tokens）
        let cap_presets: [(&str, &str); 4] = [
            ("128K", "128000"),
            ("200K", "200000"),
            ("512K", "524288"),
            ("不限", ""),
        ];
        let preset_buttons: Vec<_> = cap_presets
            .into_iter()
            .map(|(label, raw_val)| {
                let view_for_preset = cx.entity().clone();
                let next_val = raw_val.to_string();
                register_test_target(
                    div()
                        .id(SharedString::from(format!("models-adv-cap-preset-{label}")))
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "models-adv-cap-preset-btn-{label}"
                            )))
                            .small()
                            .ghost()
                            .label(label)
                            .on_click(move |_, window, cx| {
                                view_for_preset.update(cx, |this, cx| {
                                    this.adv_max_context_input.update(cx, |input, cx| {
                                        input.set_value(next_val.clone(), window, cx);
                                    });
                                    this.adv_error = None;
                                    cx.notify();
                                });
                            }),
                        ),
                )
            })
            .collect();

        let section_context_cap = v_flex()
            .id("models-adv-context-cap-section")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child("全局最大上下文上限"),
            )
            .child(ZpInput::new(
                "models-adv-max-context-input",
                &self.adv_max_context_input,
            ))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .children(preset_buttons),
            )
            .when_some(self.adv_error.clone(), |this, err| {
                this.child(
                    div()
                        .id("models-adv-error")
                        .w_full()
                        .px(tokens.spacing.md)
                        .py(tokens.spacing.sm)
                        .rounded(tokens.radius.md)
                        .bg(c.err_soft)
                        .border_1()
                        .border_color(c.err_line)
                        .text_color(c.err_fg)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(err),
                )
            });

        let view_for_cancel = cx.entity().clone();
        let view_for_save = cx.entity().clone();
        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("同步保存路由表与全局上下文上限"),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(register_test_target(
                        div().id("models-adv-cancel-wrap").child(
                            ZpButton::new("models-adv-cancel")
                                .small()
                                .ghost()
                                .label("取消")
                                .on_click(move |_, window, cx| {
                                    view_for_cancel.update(cx, |this, cx| {
                                        this.close_drawer_direct(window, cx);
                                    });
                                }),
                        ),
                    ))
                    .child(register_test_target(
                        div().id("models-adv-save-wrap").child(
                            ZpButton::new("models-adv-save")
                                .small()
                                .primary()
                                .label("保存设置")
                                .on_click(move |_, window, cx| {
                                    view_for_save.update(cx, |this, cx| {
                                        this.submit_advanced_routing(window, cx);
                                    });
                                }),
                        ),
                    )),
            );

        let drawer = DetailDrawer::new("models-advanced-routing-drawer", "高级路由")
            .subtitle("虚拟别名、全局默认路由与上下文策略")
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .child(section_default)
            .child(section_context_cap)
            .child(section_aliases)
            .child(section_routes)
            .footer(footer);

        register_test_target(
            div()
                .id("models-advanced-drawer-host")
                .absolute()
                .top_0()
                .right_0()
                .bottom_0()
                .child(drawer),
        )
    }
}

impl Focusable for ModelsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ModelsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.step_animations_for_frame(window, cx);

        // 双入口上下文总线（Loop A/B）：承接来自工作台跳转的聚焦请求与 `⌘K` 粘贴直通载荷
        let should_focus_intake = self
            .store
            .update(cx, |s, cx| s.take_focus_intake_for(NavTab::Models, cx));
        if should_focus_intake {
            let intake_fh = self.intake_input.read(cx).focus_handle(cx);
            window.focus(&intake_fh, cx);
        }
        let queued_paste = {
            let model = self.store.read(cx).model();
            model.active_tab == NavTab::Models && model.queued_paste_payload().is_some()
        }
        .then(|| {
            self.store
                .update(cx, |s, cx| s.take_queued_paste_payload(cx))
        })
        .flatten();
        if let Some(payload) = queued_paste {
            self.intake_input
                .update(cx, |input, cx| input.set_value(payload, window, cx));
            self.submit_intake(window, cx);
        }

        let filter_focused = self
            .filter_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        if filter_focused {
            self.search_was_focused = true;
        } else if self.search_was_focused {
            self.search_was_focused = false;
            if self.search_expanded && self.filter_input.read(cx).value().trim().is_empty() {
                self.search_expanded = false;
            }
        }

        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let m = tokens.motion;

        let (open_pool, custom_draft_open, adv_is_open) = {
            let model = self.store.read(cx).model();
            (
                model.models_drawer_pool.clone(),
                model.custom_provider_drawer().cloned(),
                model.is_advanced_routing_drawer_open(),
            )
        };
        if let Some(ref pool_id) = open_pool {
            self.last_open_drawer_pool = Some(pool_id.clone());
        }
        if let Some(ref draft) = custom_draft_open {
            self.last_custom_provider_draft = Some(draft.clone());
        }
        if adv_is_open && !self.adv_initialized {
            self.sync_advanced_routing_draft(window, cx);
        } else if !adv_is_open && self.adv_initialized {
            self.adv_initialized = false;
        }

        // 基于 base::Presence 驱动三个互斥 468px 抽屉的进出场动画（零后台定时任务）
        let drawer_is_open = open_pool.is_some();
        let presence_dur = if drawer_is_open {
            m.drawer_enter
        } else {
            m.drawer_exit
        };
        let drawer_presence =
            Presence::new(("models-detail-drawer", "presence-gate"), drawer_is_open)
                .transition(Transition::new(presence_dur).easing(m.gpui_ease_drawer()))
                .sample(window, cx);
        let drawer_render = if drawer_is_open {
            open_pool.map(|pool_id| (pool_id, false))
        } else if drawer_presence.should_render() {
            self.last_open_drawer_pool
                .clone()
                .map(|pool_id| (pool_id, true))
        } else {
            None
        };

        let custom_is_open = custom_draft_open.is_some();
        let custom_dur = if custom_is_open {
            m.drawer_enter
        } else {
            m.drawer_exit
        };
        let custom_presence = Presence::new(
            ("models-custom-provider-drawer", "presence-gate"),
            custom_is_open,
        )
        .transition(Transition::new(custom_dur).easing(m.gpui_ease_drawer()))
        .sample(window, cx);
        let custom_render = if custom_is_open {
            custom_draft_open.map(|d| (d, false))
        } else if custom_presence.should_render() {
            self.last_custom_provider_draft.clone().map(|d| (d, true))
        } else {
            None
        };

        let adv_dur = if adv_is_open {
            m.drawer_enter
        } else {
            m.drawer_exit
        };
        let adv_presence = Presence::new(
            ("models-advanced-routing-drawer", "presence-gate"),
            adv_is_open,
        )
        .transition(Transition::new(adv_dur).easing(m.gpui_ease_drawer()))
        .sample(window, cx);
        let adv_render = if adv_is_open {
            Some(false)
        } else if adv_presence.should_render() {
            Some(true)
        } else {
            None
        };

        v_flex()
            .id("models-page")
            .key_context(MODELS_KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(c.bench)
            .text_color(c.ink)
            .on_action(cx.listener(|this, _: &SelectPrevPool, _, cx| {
                this.move_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNextPool, _, cx| {
                this.move_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSelectedPoolDrawer, _, cx| {
                this.open_selected_drawer(cx);
            }))
            .on_action(cx.listener(|this, _: &CloseModelsDrawer, window, cx| {
                this.handle_escape(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusModelsSearch, window, cx| {
                this.expand_search(window, cx);
            }))
            .child(self.render_page_head(window, cx))
            .child(self.render_intake_bar(cx))
            // 下方内容区：100% 单一供应商密钥池列表（ADR-0016）+ 右侧 468px 悬浮抽屉 + 非挤压浮动反馈胶囊
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(c.bench)
                    .child(self.render_pool_list(window, cx))
                    .when_some(drawer_render, |this, (pool_id, closing)| {
                        this.when_some(
                            self.render_detail_drawer(&pool_id, closing, window, cx),
                            |this, drawer| this.child(drawer),
                        )
                    })
                    .when_some(custom_render, |this, (draft, closing)| {
                        this.child(self.render_custom_provider_drawer(&draft, closing, window, cx))
                    })
                    .when_some(adv_render, |this, closing| {
                        this.child(self.render_advanced_routing_drawer(closing, window, cx))
                    })
                    .when_some(self.render_intake_feedback_overlay(cx), |this, overlay| {
                        this.child(overlay)
                    }),
            )
    }
}

// ============================================================================
// 单元测试与 #[gpui_kit::test] 无头渲染及交互测试
// ============================================================================

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, px, size};

    use super::*;
    use crate::demo::{DemoDataset, DemoMode, WORST_CASE_LONG_MODEL_ID};
    use crate::theme::{apply_theme, register_fonts};
    use crate::tokens::ThemeMode;
    use crate::ui::shell::NavTab;
    use crate::ui::state::DangerClickOutcome;

    #[test]
    fn aggregate_key_counts_rate_limit_and_protocol_summary_cover_all_datasets() {
        let mut normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
        // 平静基线：默认零 429 限流、8/9 密钥可用
        assert_eq!(aggregate_key_counts(&normal), (8, 9));
        assert!(!has_any_rate_limited_key(&normal));
        assert_eq!(normal.active_pools().len(), 3);
        assert_eq!(normal.keypools().len(), 4);
        assert_eq!(
            protocol_engine_summary(normal.protocol_status()).as_ref(),
            "内置 4 协议"
        );
        assert!(
            aggregate_first_token_latency_ms(&normal, &BTreeMap::new(), &BTreeSet::new()).is_some()
        );

        // 按需触发演示 429 限流模拟后再恢复，验证冷静基线与限流态双向切换
        assert!(normal.toggle_demo_429_simulation());
        assert_eq!(aggregate_key_counts(&normal), (7, 9));
        assert!(has_any_rate_limited_key(&normal));
        assert!(normal.toggle_demo_429_simulation());
        assert_eq!(aggregate_key_counts(&normal), (8, 9));
        assert!(!has_any_rate_limited_key(&normal));

        // WorstCase 极限压测数据集仍完整覆盖限流与退化状态
        let worst = DesktopModel::from_demo(DemoMode::WorstCase, NavTab::Models);
        assert!(has_any_rate_limited_key(&worst));

        let mut external_proto = normal.protocol_status().clone();
        external_proto.active_plugin = Some("protocol-acme-custom".to_string());
        assert_eq!(
            protocol_engine_summary(&external_proto).as_ref(),
            "外部插件 protocol-acme-custom"
        );
        assert!(!protocol_engine_summary(&external_proto).contains('·'));

        let empty = DesktopModel::from_demo_dataset(DemoDataset::empty(), NavTab::Models);
        assert_eq!(aggregate_key_counts(&empty), (0, 0));
        assert!(!has_any_rate_limited_key(&empty));
        assert_eq!(
            protocol_engine_summary(empty.protocol_status()).as_ref(),
            "内置 4 协议"
        );

        let single = DesktopModel::from_demo_dataset(DemoDataset::single_item(), NavTab::Models);
        assert_eq!(aggregate_key_counts(&single), (1, 1));
    }

    #[test]
    fn derive_pool_quota_handles_normal_low_overlimit_and_unsupported() {
        let normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);

        // 平静基线：ZenMux 5 小时窗口剩余 66%、本月窗口剩余 58%，均为健康充裕态（>= 45%）
        let zenmux = normal
            .find_pool("zenmux-builder")
            .expect("normal 数据集应含 zenmux-builder");
        match derive_pool_quota(&normal, zenmux) {
            PoolQuotaDisplay::Ok {
                remaining_pct,
                is_low,
                is_over_limit,
                readout,
                ..
            } => {
                assert!(remaining_pct >= QUOTA_WARN_REMAINING_PCT);
                assert!((remaining_pct - 58.0).abs() < 0.1);
                assert!(!is_low);
                assert!(!is_over_limit);
                assert_eq!(readout, "58%");
                assert!(!readout.contains('·'));
            }
            other => panic!("期望 zenmux-builder 健康充裕配额 Ok，实际得到：{other:?}"),
        }

        // 低配额边界（< 45%）仍正确标为 is_low
        let mut low_ds = DemoDataset::for_mode(DemoMode::Normal);
        if let Some(entry) = low_ds
            .provider_quotas
            .entries
            .iter_mut()
            .find(|e| e.provider_id == "zenmux-builder")
            && let Some(quota) = entry.quota.as_mut()
            && let Some(win) = quota.windows.first_mut()
        {
            win.usage_percent = Some(68.0);
        }
        let low_model = DesktopModel::from_demo_dataset(low_ds, NavTab::Models);
        let low_zenmux = low_model
            .find_pool("zenmux-builder")
            .expect("low 数据集应含 zenmux-builder");
        match derive_pool_quota(&low_model, low_zenmux) {
            PoolQuotaDisplay::Ok {
                remaining_pct,
                is_low,
                is_over_limit,
                readout,
                ..
            } => {
                assert!((remaining_pct - 32.0).abs() < 0.1);
                assert!(is_low);
                assert!(!is_over_limit);
                assert_eq!(readout, "32%");
            }
            other => panic!("期望低配额场景 Ok，实际得到：{other:?}"),
        }

        let openai = normal
            .find_pool("openai")
            .expect("normal 数据集应含 openai");
        match derive_pool_quota(&normal, openai) {
            PoolQuotaDisplay::Ok {
                remaining_pct,
                is_low,
                balance_display,
                ..
            } => {
                assert!(remaining_pct > 70.0);
                assert!(!is_low);
                assert_eq!(balance_display.as_deref(), Some("$78.40"));
            }
            other => panic!("期望 openai 正常配额 Ok，实际得到：{other:?}"),
        }

        let anthropic = normal
            .find_pool("anthropic")
            .expect("normal 数据集应含 anthropic");
        assert!(matches!(
            derive_pool_quota(&normal, anthropic),
            PoolQuotaDisplay::Unsupported(_)
        ));
        assert_eq!(pool_host(&normal, anthropic), "api.anthropic.com");
        assert_eq!(
            pool_protocol_label(&normal, anthropic),
            "Anthropic Messages"
        );

        let worst = DesktopModel::from_demo(DemoMode::WorstCase, NavTab::Models);
        let enterprise = worst
            .find_pool("enterprise-primary")
            .expect("worst_case 应含 enterprise-primary");
        match derive_pool_quota(&worst, enterprise) {
            PoolQuotaDisplay::Ok {
                remaining_pct,
                is_low,
                is_over_limit,
                readout,
                ..
            } => {
                assert_eq!(remaining_pct, 0.0);
                assert!(is_low);
                assert!(is_over_limit);
                assert_eq!(readout, "已用 142%（超限）");
            }
            other => panic!("期望 enterprise-primary 超限 Ok，实际得到：{other:?}"),
        }

        let empty_pool = worst
            .find_pool("unconfigured-empty-pool")
            .expect("worst_case 应含 unconfigured-empty-pool");
        assert!(matches!(
            derive_pool_quota(&worst, empty_pool),
            PoolQuotaDisplay::Unconfigured(_)
        ));
    }

    #[test]
    fn pool_row_column_budget_fits_960px_and_1400px_without_overflow() {
        let narrow = PoolRowColumnBudget::for_viewport(960.0);
        assert!(
            narrow.total_row_width_px() <= 960.0,
            "960px 最小窗口总行宽应 <= 960px，实际为 {}",
            narrow.total_row_width_px()
        );
        assert_eq!(narrow.quota_col_px, 148.0);
        assert_eq!(narrow.vernier_ticks, QUOTA_VERNIER_COMPACT_TICKS);
        assert!(narrow.compact_models_count);

        let wide = PoolRowColumnBudget::for_viewport(1400.0);
        assert!(wide.total_row_width_px() <= 1400.0);
        assert_eq!(wide.vernier_ticks, QUOTA_VERNIER_TICKS);
        assert!(!wide.compact_models_count);

        // 验证去噪模型预览与窄列计数降级
        let normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
        let anthropic = normal.find_pool("anthropic").expect("anthropic 池应存在");
        let (wide_preview, wide_tip) = pool_models_preview_for_budget(&normal, anthropic, false);
        assert_eq!(wide_preview, "opus-4-6  sonnet-4-6");
        assert_eq!(
            wide_tip.as_deref(),
            Some("claude-opus-4-6, claude-sonnet-4-6")
        );

        let (narrow_preview, narrow_tip) = pool_models_preview_for_budget(&normal, anthropic, true);
        assert_eq!(narrow_preview, "2 模型");
        assert_eq!(
            narrow_tip.as_deref(),
            Some("claude-opus-4-6, claude-sonnet-4-6")
        );

        // 验证紧凑延迟与大请求数格式化永不截断
        assert_eq!(format_latency_compact(340), "340ms");
        assert_eq!(format_latency_compact(12_500), "12.5s");
        assert_eq!(format_request_count(9_999_999), "10.0M 次");
    }

    #[test]
    fn filter_pools_routed_only_agent_chips_routes_and_intake_parser_work() {
        let normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);

        // 筛选模型 ID（大小写不敏感）
        let by_model = filter_pools(&normal, "GPT-5.4");
        assert_eq!(by_model.len(), 1);
        assert_eq!(by_model[0].pool, "openai");

        // 筛选 host
        let by_host = filter_pools(&normal, "api.anthropic.com");
        assert_eq!(by_host.len(), 1);
        assert_eq!(by_host[0].pool, "anthropic");

        // 筛选策略中文名
        let by_strategy = filter_pools(&normal, "均衡轮询");
        assert_eq!(by_strategy.len(), 1);
        assert_eq!(by_strategy[0].pool, "openai");

        // 无匹配返回空列表
        assert!(filter_pools(&normal, "non-existent-provider-xyz").is_empty());

        // Routed-only AgentStrip：仅包含真正路由至此池的已接管 Agent，且全部带单色 SVG icon_path
        let anthropic_chips = pool_routed_agent_chips(&normal, "anthropic");
        assert!(!anthropic_chips.is_empty());
        assert!(!anthropic_chips.iter().any(|c| c.id.as_ref() == "dsh"));
        assert!(
            anthropic_chips
                .iter()
                .all(|c| c.state == AgentChipState::Assigned && c.icon_path.is_some())
        );

        // 未使用的 minimax-cn 返回空列表（行内渲染纯文本「未使用」）
        assert!(!normal.is_pool_used("minimax-cn"));
        assert!(pool_routed_agent_chips(&normal, "minimax-cn").is_empty());

        // 路由到这里：至少包含模型与备用信息
        let anthropic_routes = pool_routed_routes(&normal, "anthropic");
        assert!(!anthropic_routes.is_empty());
        let impact = build_remove_provider_impact(&anthropic_routes);
        assert!(!impact.is_empty());

        // 44px 页面内输入条解析（脱敏且识别供应商）
        let parsed = parse_intake_input("ANTHROPIC_API_KEY=sk-ant-api03-secretvalue9f2a")
            .expect("应成功解析 .env 片段");
        assert_eq!(parsed.provider_hint.as_deref(), Some("anthropic"));
        assert!(!parsed.masked_key.contains("secretvalue"));
        assert!(parsed.masked_key.ends_with("9f2a"));

        assert!(parse_intake_input("   ").is_none());

        // 事件褪色曲线校验
        let motion = MotionTokens::new();
        let light = crate::tokens::ColorTokens::light();
        let at_start = blend_event_lit_color(light.ink_2, light.live_fg, 1.0, &motion, false);
        let at_end = blend_event_lit_color(light.ink_2, light.live_fg, 0.0, &motion, false);
        let reduced = blend_event_lit_color(light.ink_2, light.live_fg, 0.8, &motion, true);
        assert_eq!(at_start, light.live_fg);
        assert_eq!(at_end, light.ink_2);
        assert_eq!(reduced, light.ink_2);
    }

    #[gpui_kit::test]
    async fn models_view_renders_normal_worst_case_empty_and_960x640(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_models_keys(cx);
        });

        // 1. 960x640 最小窗口 + Normal 数据集 + 浅/深双主题 + 抽屉打开
        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Models, cx));
        let store_clone = store.clone();
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open 960x640 normal models window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            // 抽屉关闭时不应存在误高亮的默认选中行（F3 / P1-1）
            assert!(!view.read(cx).is_drawer_open(cx));
            assert_eq!(view.read(cx).selected_pool(), None);
            assert!(window.try_find("models-intake-submit-wrap").is_some());
            assert!(window.try_find("models-global-strategy").is_some());
            assert!(window.try_find("models-row-anthropic").is_some());
            assert!(window.try_find("models-row-zenmux-builder").is_some());
            assert!(window.try_find("models-row-minimax-cn").is_some());
            // 960px 最小窗口下每行宽度严格不溢出 960px 且统一 56px 行高
            let row_bounds = window.find("models-row-anthropic").bounds();
            assert!(row_bounds.size.width <= px(960.0));
            assert!((f32::from(row_bounds.size.height) - 56.0).abs() < 1.0);

            // 每池 VernierSpring 已按真实配额初始化
            assert!(view.read(cx).quota_spring("zenmux-builder").is_some());
            assert!(view.read(cx).quota_spring("openai").is_some());

            // 切深色主题并打开抽屉，验证 960x640 下无 panic 且抽屉正确渲染
            apply_theme(ThemeMode::Dark, cx);
            store.update(cx, |s, cx| s.open_pool_in_models("zenmux-builder", cx));
            window.render_frame(cx);
            assert!(view.read(cx).is_drawer_open(cx));
            let drawer = window.find("models-drawer-host");
            assert!(drawer.visible());
            assert!(drawer.bounds().size.width >= px(360.0));
            assert!(drawer.bounds().size.width <= px(468.0));
            assert!(window.try_find("models-drawer-probe-wrap").is_some());
            assert!(
                window
                    .try_find("models-drawer-remove-provider-wrap")
                    .is_some()
            );
        })
        .expect("update 960x640 normal window");

        // 2. WorstCase 极限压测数据集（16 把 Key 截断为 8 + +8、120+ 字符模型 ID、142% 超限配额、空池）
        let worst_store =
            cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Models, cx));
        let worst_clone = worst_store.clone();
        let (worst_handle, _worst_view) = cx
            .update(|cx| {
                apply_theme(ThemeMode::Light, cx);
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| ModelsView::new(worst_clone, window, cx)),
                )
            })
            .await
            .expect("open 960x640 worst-case models window");

        cx.update_window(worst_handle, |_, window, cx| {
            worst_store.update(cx, |s, cx| s.open_pool_in_models("enterprise-primary", cx));
            window.render_frame(cx);
            assert!(window.try_find("models-drawer-host").is_some());
            // 多协议 + 超限 WorstCase 下顶部三列 meta_strip 绝不折行推低正文
            let meta_bounds = window.find("models-drawer-meta-strip").bounds();
            assert!(
                meta_bounds.size.height < px(76.0),
                "meta_strip 不应折行，实际高度 {:?}",
                meta_bounds.size.height
            );
            assert!(
                worst_store
                    .read(cx)
                    .model()
                    .provider_models()
                    .providers
                    .iter()
                    .any(|p| p.models.iter().any(|m| m.id == WORST_CASE_LONG_MODEL_ID))
            );
            // 切换到空密钥池抽屉也能干净渲染
            worst_store.update(cx, |s, cx| {
                s.open_pool_in_models("unconfigured-empty-pool", cx)
            });
            window.render_frame(cx);
            assert!(window.try_find("models-drawer-host").is_some());
        })
        .expect("update worst-case window");

        // 3. 空数据集（0 个密钥池）
        let empty_store =
            cx.new(|cx| DesktopStore::from_demo_dataset(DemoDataset::empty(), NavTab::Models, cx));
        let empty_clone = empty_store.clone();
        let (empty_handle, _) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| ModelsView::new(empty_clone, window, cx)),
                )
            })
            .await
            .expect("open empty dataset models window");

        cx.update_window(empty_handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("models-empty-refresh-wrap").is_some());
        })
        .expect("update empty dataset window");

        // 4. 虚拟化压力验证（60 个供应商行在 960x640 uniform_list 中只挂载可见窗口子集，不溢出且无 panic）
        let mut large_ds = DemoDataset::for_mode(DemoMode::Normal);
        for i in 0..60usize {
            large_ds.keypools.push(PoolStatus {
                plugin: "provider-std".into(),
                pool: format!("virtual-pool-{i:03}"),
                strategy: "failover".into(),
                keys: vec![PoolKeyStatus {
                    id: 1,
                    label: format!("Key {i}"),
                    masked: format!("sk-v••••{i:04}"),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                }],
            });
        }
        let large_store =
            cx.new(|cx| DesktopStore::from_demo_dataset(large_ds, NavTab::Models, cx));
        let large_clone = large_store.clone();
        let (large_handle, large_view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| ModelsView::new(large_clone, window, cx)),
                )
            })
            .await
            .expect("open large virtualized models window");

        cx.update_window(large_handle, |_, window, cx| {
            window.render_frame(cx);
            // 首屏前几行可见，尾部第 59 行被 uniform_list 延迟虚拟化未挂载
            assert!(window.try_find("models-row-anthropic").is_some());
            assert!(window.try_find("models-row-virtual-pool-059").is_none());
            // 滚到底部后仅挂载底部可见行，首行被回收卸载
            large_view.update(cx, |v, cx| {
                v.pool_list_scroll_handle
                    .scroll_to_item(63, ScrollStrategy::Bottom);
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("models-row-virtual-pool-059").is_some());
            assert!(window.try_find("models-row-anthropic").is_none());
        })
        .expect("update large virtualized window");
    }

    #[gpui_kit::test]
    async fn drawer_open_switch_keyboard_and_blank_area_dismiss_work(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_models_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Models, cx));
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
                    move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open models interaction window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            // 初始抽屉关闭，无误高亮默认选中行
            assert!(!view.read(cx).is_drawer_open(cx));
            assert_eq!(view.read(cx).selected_pool(), None);

            // 1. 聚焦后按 ↓：先选中首行 anthropic，再按 ↓ 移至 zenmux-builder，不主动打开抽屉
            let fh = view.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
            window.press("down", cx);
            assert_eq!(view.read(cx).selected_pool(), Some("anthropic"));
            assert!(!view.read(cx).is_drawer_open(cx));
            window.press("down", cx);
            assert_eq!(view.read(cx).selected_pool(), Some("zenmux-builder"));
            assert!(!view.read(cx).is_drawer_open(cx));

            // 2. 按 Enter 打开当前选中行（zenmux-builder）抽屉
            window.press("enter", cx);
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some("zenmux-builder")
            );
            assert!(window.try_find("models-drawer-host").is_some());

            // 3. 抽屉打开状态下按 ↓：原地切换抽屉内容为 openai
            window.press("down", cx);
            assert_eq!(view.read(cx).selected_pool(), Some("openai"));
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some("openai")
            );

            // 4. 点击另一行（左侧列表仍可点击，无遮罩）：原地切换到 anthropic
            window.click_at(
                "models-row-anthropic",
                gpui_kit::point(px(80.0), px(28.0)),
                cx,
            );
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some("anthropic")
            );

            // 5. 再次点击同一行（anthropic）：关闭抽屉
            window.click_at(
                "models-row-anthropic",
                gpui_kit::point(px(80.0), px(28.0)),
                cx,
            );
            assert!(!view.read(cx).is_drawer_open(cx));

            // 6. 打开后点击列表空白处关闭抽屉
            window.click_at("models-row-openai", gpui_kit::point(px(80.0), px(28.0)), cx);
            assert!(view.read(cx).is_drawer_open(cx));
            window.click_at(
                "models-list-blank-area",
                gpui_kit::point(px(80.0), px(20.0)),
                cx,
            );
            assert!(!view.read(cx).is_drawer_open(cx));

            // 7. 打开后按 Esc 关闭抽屉并将焦点归还列表；Presence 退场完成后自动卸载抽屉节点
            window.click_at(
                "models-row-anthropic",
                gpui_kit::point(px(80.0), px(28.0)),
                cx,
            );
            assert!(view.read(cx).is_drawer_open(cx));
            window.press("escape", cx);
            assert!(!view.read(cx).is_drawer_open(cx));
            assert!(view.read(cx).focus_handle(cx).is_focused(window));
            cx.background_executor()
                .advance_clock(Duration::from_millis(250));
            window.render_frame(cx);
            assert!(window.try_find("models-drawer-host").is_none());
        })
        .expect("run drawer navigation interactions");
    }

    #[gpui_kit::test]
    async fn strategy_toggle_key_reorder_danger_remove_intake_probe_and_filter_clear(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_models_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Models, cx));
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
                    move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open models actions window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            // 1. 44px 页面内输入条提交 Anthropic 密钥 -> 真实入池写入并打开 anthropic 抽屉，且浮动提示胶囊不挤压输入框
            let intake_w_before = window.find("models-intake-input").bounds().size.width;
            view.update(cx, |v, cx| {
                v.intake_input.update(cx, |input, cx| {
                    input.set_value("sk-ant-api03-demokey1234", window, cx);
                });
            });
            window.render_frame(cx);
            window.click("models-intake-submit-wrap", cx);
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some("anthropic")
            );
            {
                let pool = store
                    .read(cx)
                    .model()
                    .find_pool("anthropic")
                    .expect("anthropic 池应存在");
                assert_eq!(pool.keys.len(), 4, "输入条提交应真实写入第 4 把密钥");
                assert!(pool.keys[3].masked.ends_with("1234"));
            }
            assert!(view.read(cx).intake_feedback.is_some());
            assert!(window.try_find("models-intake-feedback-pill").is_some());
            let intake_w_after = window.find("models-intake-input").bounds().size.width;
            assert_eq!(
                intake_w_before, intake_w_after,
                "提交输入后反馈浮层不得挤压输入框宽度（The Fixed Position Rule）"
            );
            // 点击浮动提示胶囊可主动关闭且不关闭抽屉
            window.click("models-intake-feedback-pill", cx);
            assert!(view.read(cx).intake_feedback.is_none());
            assert!(view.read(cx).is_drawer_open(cx));

            // 等待抽屉 240ms 滑入动画停稳，保证右侧操作按钮完整落入窗口视口
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);

            // 验证演示模式 Anthropic 抽屉内置「模拟限流」幽灵按钮可按需切换 429 与恢复
            assert!(!store.read(cx).model().is_demo_429_simulated());
            window.click("models-drawer-demo-429-wrap", cx);
            assert!(store.read(cx).model().is_demo_429_simulated());
            window.click("models-drawer-demo-429-wrap", cx);
            assert!(!store.read(cx).model().is_demo_429_simulated());

            // 验证 failover 初始计量竖条：[Active, Standby, Disabled, Standby]
            {
                let model = store.read(cx).model();
                let pool = model.find_pool("anthropic").expect("anthropic 池应存在");
                assert_eq!(
                    model.pool_meter_segments(pool),
                    vec![
                        KeySegmentState::Active,
                        KeySegmentState::Standby,
                        KeySegmentState::Disabled,
                        KeySegmentState::Standby,
                    ]
                );
            }

            // 2. 点击「上移」将 Key #2 持久化移到第 1 位（真实更新 pool.keys 优先级而非视图覆盖）
            window.click("models-key-up-2", cx);
            {
                let model = store.read(cx).model();
                let pool = model.find_pool("anthropic").expect("anthropic 池应存在");
                let ordered_ids: Vec<u64> = pool.keys.iter().map(|k| k.id).collect();
                assert_eq!(ordered_ids, vec![2, 1, 3, 4]);
                assert_eq!(pool.keys[0].priority, 0);
                assert_eq!(pool.keys[1].priority, 1);
            }

            // 3. 点击抽屉「测试连通」触发 1.4s live 亮起强度
            window.click("models-drawer-probe-wrap", cx);
            assert!(view.read(cx).watched_lit_intensity("probe:anthropic", cx) > 0.5);

            // 4. 切换路由策略为均衡轮询（round_robin）-> 计量竖条立刻变为 [Active, Active, Disabled, Active]
            store.update(cx, |s, cx| {
                s.set_pool_strategy("provider-std", "anthropic", "round_robin", cx);
            });
            window.render_frame(cx);
            {
                let model = store.read(cx).model();
                let pool = model.find_pool("anthropic").expect("anthropic 池应存在");
                assert_eq!(pool.strategy, "round_robin");
                assert_eq!(
                    model.pool_meter_segments(pool),
                    vec![
                        KeySegmentState::Active,
                        KeySegmentState::Active,
                        KeySegmentState::Disabled,
                        KeySegmentState::Active,
                    ]
                );
            }

            // 5. 诚实移除无后端字段支撑的内存假「停用/启用」按钮
            assert!(
                window.try_find("models-key-toggle-2").is_none(),
                "无后端 API 支撑的停用/启用按钮必须彻底移除"
            );

            // 6. 不可逆删除密钥两段点击确认（Topmost First：第一次点击武装，按 Esc 解除而不关抽屉）
            let action = DangerAction::RemovePoolKey {
                plugin: "provider-std".to_string(),
                pool: "anthropic".to_string(),
                key_id: 3,
            };
            window.click("models-key-remove-3", cx);
            assert!(store.read(cx).model().is_danger_armed(&action));
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .find_pool("anthropic")
                    .expect("anthropic 池应存在")
                    .keys
                    .len(),
                4
            );

            // 按 Esc 仅解除危险二次确认，抽屉保持打开
            let fh = view.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
            window.press("escape", cx);
            assert!(!store.read(cx).model().is_danger_armed(&action));
            assert!(view.read(cx).is_drawer_open(cx));

            // 再次连续点击两次完成移除
            window.click("models-key-remove-3", cx);
            assert!(store.read(cx).model().is_danger_armed(&action));
            window.click("models-key-remove-3", cx);
            assert!(!store.read(cx).model().is_danger_armed(&action));
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .find_pool("anthropic")
                    .expect("anthropic 池应存在")
                    .keys
                    .len(),
                3
            );

            // 验证 store.trigger_danger_action 返回值语义
            let dummy = DangerAction::RemovePoolKey {
                plugin: "provider-std".to_string(),
                pool: "anthropic".to_string(),
                key_id: 999,
            };
            let armed = store.update(cx, |s, cx| s.trigger_danger_action(dummy.clone(), cx));
            assert_eq!(armed, DangerClickOutcome::Armed(dummy.clone()));
            let confirmed = store.update(cx, |s, cx| s.trigger_danger_action(dummy.clone(), cx));
            assert_eq!(confirmed, DangerClickOutcome::Confirmed(dummy));

            // 7. 抽屉底部「移除供应商」两段确认 + Esc 优先解除武装
            window.click("models-drawer-remove-provider-wrap", cx);
            assert_eq!(
                view.read(cx).armed_remove_provider.as_deref(),
                Some("anthropic")
            );
            window.focus(&fh, cx);
            window.press("escape", cx);
            assert_eq!(view.read(cx).armed_remove_provider, None);
            assert!(view.read(cx).is_drawer_open(cx));

            // 8. 模型可见性过滤点击切换（复用共享 ZpCheckbox，真实点击关闭 claude-sonnet-4-6）
            window.click("models-visibility-row-anthropic:claude-sonnet-4-6", cx);
            {
                let entry = store
                    .read(cx)
                    .model()
                    .provider_models()
                    .providers
                    .iter()
                    .find(|p| p.provider_id == "anthropic")
                    .expect("anthropic 模型目录应存在");
                assert_eq!(entry.enabled_count, 1);
            }

            // 9. 刷新配额触发 1.4s live 亮起标记与平滑褪色强度
            window.click("models-drawer-refresh-quotas-wrap", cx);
            {
                let model = store.read(cx).model();
                let now = model.now_ms();
                assert!(model.is_event_lit("quotas", now));
                assert!(model.is_event_lit("quota:zenmux-builder", now));
            }
            assert!(view.read(cx).watched_lit_intensity("quotas", cx) > 0.5);

            // 10. 筛选空状态与「清除筛选」按钮
            view.update(cx, |v, cx| {
                v.filter_input
                    .update(cx, |input, cx| input.set_value("no-match-999", window, cx));
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("models-clear-filter-wrap").is_some());
            assert!(window.try_find("models-row-anthropic").is_none());

            window.click("models-clear-filter-wrap", cx);
            assert_eq!(view.read(cx).filter_query(cx).as_ref(), "");
            assert!(window.try_find("models-row-anthropic").is_some());

            // 11. 全局策略切换更新全部供应商，且二次确认「移除供应商」在离线演示中移除行并关抽屉
            view.update(cx, |v, cx| v.apply_global_strategy("round_robin", cx));
            assert_eq!(
                derive_global_strategy(store.read(cx).model(), &BTreeSet::new()),
                "round_robin"
            );

            store.update(cx, |s, cx| s.open_pool_in_models("minimax-cn", cx));
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);
            window.click("models-drawer-remove-provider-wrap", cx);
            assert_eq!(
                view.read(cx).armed_remove_provider.as_deref(),
                Some("minimax-cn")
            );
            window.click("models-drawer-remove-provider-wrap", cx);
            assert!(!view.read(cx).is_drawer_open(cx));
            assert!(window.try_find("models-row-minimax-cn").is_none());

            // 12. VernierSpring 正常模式过冲收敛 + reduced_motion 直接吸附
            view.update(cx, |v, cx| {
                cx.set_reduce_motion(false);
                if let Some(spring) = v.quota_springs.get_mut("openai") {
                    spring.set_target(30.0, false);
                    assert!(!spring.is_settled());
                    spring.step(0.60, false);
                    assert!(spring.is_settled());
                    assert_eq!(spring.position(), 30.0);
                }
                cx.set_reduce_motion(true);
                if let Some(spring) = v.quota_springs.get_mut("openai") {
                    spring.set_target(80.0, true);
                    assert!(spring.is_settled());
                    assert_eq!(spring.position(), 80.0);
                }
            });
        })
        .expect("run models actions integration test");
    }

    #[gpui_kit::test]
    async fn page_head_collapsible_search_toggles_via_icon_slash_esc_and_blur(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_models_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Models, cx));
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
                    move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open models search test window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            // 1. 默认静息态：仅显示无边框放大镜图标按钮，不渲染带边框筛选框；记录策略分段坐标
            assert!(!view.read(cx).is_search_expanded(cx));
            assert!(window.try_find("models-search-toggle").is_some());
            assert!(window.try_find("models-filter-input").is_none());
            let strategy_x_collapsed = window.find("models-global-strategy").bounds().origin.x;

            // 2. 点击放大镜图标 -> 0ms 展开并自动聚焦筛选输入框，策略分段坐标偏移严格为 0.0px
            window.click("models-search-toggle", cx);
            window.render_frame(cx);
            assert!(view.read(cx).is_search_expanded(cx));
            assert!(window.try_find("models-filter-input").is_some());
            assert!(window.try_find("models-search-toggle").is_none());
            let strategy_x_expanded = window.find("models-global-strategy").bounds().origin.x;
            assert!(
                (f32::from(strategy_x_expanded) - f32::from(strategy_x_collapsed)).abs() < 0.5,
                "展开搜索框不得推挤右侧策略分段控件: before={strategy_x_collapsed:?}, after={strategy_x_expanded:?}"
            );
            assert!(
                view.read(cx)
                    .filter_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window),
                "点击搜索图标后应自动聚焦 models-filter-input"
            );

            // 3. 按 Esc -> 收起回静息图标并归还焦点给列表视图，策略分段仍零位移
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(!view.read(cx).is_search_expanded(cx));
            assert!(window.try_find("models-search-toggle").is_some());
            assert!(window.try_find("models-filter-input").is_none());
            let strategy_x_restored = window.find("models-global-strategy").bounds().origin.x;
            assert!(
                (f32::from(strategy_x_restored) - f32::from(strategy_x_collapsed)).abs() < 0.5,
                "收起搜索框不得引起策略分段回弹位移"
            );
            assert!(view.read(cx).focus_handle(cx).is_focused(window));

            // 4. 按 `/` 快捷键 -> 展开并自动聚焦筛选框
            window.press("/", cx);
            window.render_frame(cx);
            assert!(view.read(cx).is_search_expanded(cx));
            assert!(window.try_find("models-filter-input").is_some());
            assert!(
                view.read(cx)
                    .filter_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window),
                "按 `/` 后应自动聚焦 models-filter-input"
            );

            // 5. 输入为空时失焦 -> 自动折叠回静息放大镜图标
            let root_fh = view.read(cx).focus_handle(cx);
            window.focus(&root_fh, cx);
            window.render_frame(cx);
            assert!(
                !view.read(cx).is_search_expanded(cx),
                "空搜索框失焦后应自动折叠回安静放大镜图标"
            );
            assert!(window.try_find("models-search-toggle").is_some());

            // 6. 聚焦页面内输入条时按 `/` 不得劫持焦点（允许正常输入 URL/路径）
            let intake_fh = view.read(cx).intake_input.read(cx).focus_handle(cx);
            window.focus(&intake_fh, cx);
            window.render_frame(cx);
            window.press("/", cx);
            window.render_frame(cx);
            assert!(
                !view.read(cx).is_search_expanded(cx),
                "在 intake_input 中按 `/` 不得劫持展开页头筛选框"
            );

            // 7. 非空筛选词失焦时保持展开，清空后自动折叠回图标
            window.focus(&root_fh, cx);
            window.press("/", cx);
            view.update(cx, |v, cx| {
                v.filter_input
                    .update(cx, |input, cx| input.set_value("anthropic", window, cx));
            });
            window.focus(&root_fh, cx);
            window.render_frame(cx);
            assert!(view.read(cx).is_search_expanded(cx));
            assert!(window.try_find("models-filter-input").is_some());

            view.update(cx, |v, cx| v.clear_filter(window, cx));
            window.render_frame(cx);
            assert!(!view.read(cx).is_search_expanded(cx));
            assert!(window.try_find("models-search-toggle").is_some());
        })
        .expect("run collapsible search test");
    }

    #[test]
    fn parse_context_cap_input_handles_empty_plain_k_m_and_invalid_values() {
        assert_eq!(parse_context_cap_input(""), Ok(None));
        assert_eq!(parse_context_cap_input("   "), Ok(None));
        assert_eq!(parse_context_cap_input("524288"), Ok(Some(524_288)));
        assert_eq!(parse_context_cap_input("200K"), Ok(Some(200_000)));
        assert_eq!(parse_context_cap_input("1m"), Ok(Some(1_000_000)));
        assert!(parse_context_cap_input("0").is_err());
        assert!(parse_context_cap_input("-100").is_err());
        assert!(parse_context_cap_input("abc").is_err());
    }

    #[gpui_kit::test]
    async fn oauth_custom_provider_crud_key_rotate_and_advanced_routing_drawer_work(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_models_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Models, cx));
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
                    move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open batch 3 models test window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            // 1. OAuth 设备码授权流（Normal 夹具中的 github-copilot 在主列表可见）
            assert!(window.try_find("models-row-github-copilot").is_some());
            window.click_at(
                "models-row-github-copilot",
                gpui_kit::point(px(80.0), px(28.0)),
                cx,
            );
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);
            assert!(window.try_find("models-oauth-start-wrap").is_some());

            // 点击「浏览器授权登录」-> 展示等宽 user_code、一键复制与验证链接
            window.click("models-oauth-start-wrap", cx);
            window.render_frame(cx);
            assert!(window.try_find("models-oauth-user-code").is_some());
            assert!(window.try_find("models-oauth-copy-code-wrap").is_some());
            assert!(window.try_find("models-oauth-open-link-wrap").is_some());
            window.click("models-oauth-copy-code-wrap", cx);
            assert!(view.read(cx).oauth_copied_feedback);

            // 点击「完成授权入池」-> 授权成功并写入 github-copilot KeyPool
            window.click("models-oauth-finish-wrap", cx);
            window.render_frame(cx);
            assert_eq!(
                store.read(cx).model().oauth_flow().map(|f| f.stage),
                Some(OAuthFlowStage::Succeeded)
            );
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .find_pool("github-copilot")
                    .map(|p| p.keys.len()),
                Some(1)
            );

            // Topmost First Esc：先关闭 OAuth 状态，再按一次才关闭详情抽屉
            let fh = view.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
            window.press("escape", cx);
            assert!(store.read(cx).model().oauth_flow().is_none());
            assert!(view.read(cx).is_drawer_open(cx));
            window.press("escape", cx);
            assert!(!view.read(cx).is_drawer_open(cx));

            // 2. 自定义 provider-std 供应商 CRUD：从页头按钮打开 468px 抽屉 -> 新增（带首把 Key）-> 编辑 -> 二次确认删除
            window.click("models-add-custom-provider-wrap", cx);
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);
            let custom_drawer = window.find("models-custom-drawer-host");
            assert!(custom_drawer.visible());
            assert!(custom_drawer.bounds().size.width > px(460.0));

            view.update(cx, |v, cx| {
                v.custom_label_input
                    .update(cx, |i, cx| i.set_value("OpenRouter 网关", window, cx));
                v.custom_id_input
                    .update(cx, |i, cx| i.set_value("openrouter-custom", window, cx));
                v.custom_protocol_draft = "anthropic".to_string();
                v.custom_url_input.update(cx, |i, cx| {
                    i.set_value("https://openrouter.example.com/api/v1", window, cx)
                });
                v.custom_key_input.update(cx, |i, cx| {
                    i.set_value("sk-or-v1-secretkey4321", window, cx)
                });
            });
            window.render_frame(cx);
            window.click("models-custom-save-wrap", cx);
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);

            assert!(
                store
                    .read(cx)
                    .model()
                    .is_custom_provider_std_pool("openrouter-custom")
            );
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .find_pool("openrouter-custom")
                    .map(|p| p.keys.len()),
                Some(1)
            );
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some("openrouter-custom")
            );

            // 点击「编辑配置」修改展示名并二次确认删除
            window.click("models-drawer-edit-custom-wrap", cx);
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);
            assert!(window.try_find("models-custom-delete-wrap").is_some());
            view.update(cx, |v, cx| {
                v.custom_label_input
                    .update(cx, |i, cx| i.set_value("OpenRouter 更新名", window, cx));
            });
            window.click("models-custom-save-wrap", cx);
            window.render_frame(cx);
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .find_provider_std_instance("openrouter-custom")
                    .map(|i| i.label),
                Some("OpenRouter 更新名".to_string())
            );

            // 在详情抽屉底部两段确认删除自定义供应商（DeleteProviderStdInstance）
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);
            window.click("models-drawer-remove-provider-wrap", cx);
            window.click("models-drawer-remove-provider-wrap", cx);
            window.render_frame(cx);
            assert!(
                !store
                    .read(cx)
                    .model()
                    .is_custom_provider_std_pool("openrouter-custom")
            );

            // 3. 单把密钥行内「编辑备注」与「轮换密钥」（验证 429 冷却重置为 healthy）+「刷新模型目录」
            store.update(cx, |s, cx| {
                s.toggle_demo_429_simulation(cx);
                s.open_pool_in_models("anthropic", cx);
            });
            window.render_frame(cx);
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .find_pool("anthropic")
                    .expect("anthropic")
                    .keys[0]
                    .health,
                "cooldown"
            );

            // 编辑备注
            window.click("models-key-edit-label-1", cx);
            window.render_frame(cx);
            assert!(view.read(cx).key_inline_editor.is_some());
            view.update(cx, |v, cx| {
                v.key_editor_input
                    .update(cx, |i, cx| i.set_value("主力生产账号", window, cx));
            });
            window.click("models-key-editor-save-wrap", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).key_inline_editor, None);
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .find_pool("anthropic")
                    .expect("anthropic")
                    .keys[0]
                    .label,
                "主力生产账号"
            );

            // 轮换密钥 -> 自动重置 429 冷却为 healthy
            window.click("models-key-rotate-1", cx);
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                v.key_editor_input.update(cx, |i, cx| {
                    i.set_value("sk-ant-api03-freshrotated8w2p", window, cx)
                });
            });
            window.click("models-key-editor-save-wrap", cx);
            window.render_frame(cx);
            {
                let pool = store
                    .read(cx)
                    .model()
                    .find_pool("anthropic")
                    .expect("anthropic");
                assert_eq!(pool.keys[0].health, "healthy");
                assert_eq!(pool.keys[0].cooldown_secs, None);
                assert!(pool.keys[0].masked.ends_with("8w2p"));
            }

            // 刷新模型目录按钮可触发
            window.click("models-drawer-refresh-models-wrap", cx);
            assert!(view.read(cx).watched_lit_intensity("models", cx) > 0.5);

            // 4. 低频 468px「高级路由」抽屉：别名增删、全局默认路由、跨安全域与协议转换开关、全局上下文上限保存与 Esc 关闭
            window.click("models-open-advanced-routing-wrap", cx);
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);
            let adv_drawer = window.find("models-advanced-drawer-host");
            assert!(adv_drawer.visible());
            assert!(adv_drawer.bounds().size.width > px(460.0));
            // 远程节点模型 hk-gpu/deepseek-r1 在高级路由抽屉中展示
            assert!(
                window
                    .try_find("models-adv-default-pick-hk-gpu/deepseek-r1")
                    .is_some()
            );

            // 添加指向远程节点模型的虚拟别名 + 移除旧别名 default
            view.update(cx, |v, cx| {
                v.adv_alias_key_input
                    .update(cx, |i, cx| i.set_value("reasoning", window, cx));
                v.adv_alias_target_input
                    .update(cx, |i, cx| i.set_value("hk-gpu/deepseek-r1", window, cx));
            });
            window.click("models-adv-alias-add-wrap", cx);
            window.click("models-adv-alias-remove-default", cx);
            window.click("models-adv-default-pick-hk-gpu/deepseek-r1", cx);
            window.click("models-adv-cross-zone-claude-opus-4-6", cx);
            window.click("models-adv-proto-trans-claude-opus-4-6", cx);
            window.click("models-adv-cap-preset-200K", cx);
            window.render_frame(cx);

            // 保存设置 -> 同步写入 RouterConfigDto 与 ModelPolicyDto 并关闭抽屉
            window.click("models-adv-save-wrap", cx);
            window.render_frame(cx);
            assert!(!store.read(cx).model().is_advanced_routing_drawer_open());
            {
                let model = store.read(cx).model();
                assert_eq!(
                    model.router_config().default_route.as_deref(),
                    Some("hk-gpu/deepseek-r1")
                );
                assert_eq!(
                    model
                        .router_config()
                        .aliases
                        .get("reasoning")
                        .map(String::as_str),
                    Some("hk-gpu/deepseek-r1")
                );
                assert!(!model.router_config().aliases.contains_key("default"));
                let opus_route = model
                    .router_config()
                    .routes
                    .iter()
                    .find(|r| r.name == "claude-opus-4-6")
                    .expect("claude-opus-4-6 route");
                assert!(opus_route.allow_cross_zone_fallback);
                assert!(!opus_route.allow_protocol_translation);
                assert_eq!(
                    model.model_policy().global_max_context_tokens,
                    Some(200_000)
                );
            }

            // 重新打开「高级路由」抽屉并用 Esc 顶层关闭
            window.click("models-open-advanced-routing-wrap", cx);
            window.render_frame(cx);
            assert!(store.read(cx).model().is_advanced_routing_drawer_open());
            window.focus(&fh, cx);
            window.press("escape", cx);
            assert!(!store.read(cx).model().is_advanced_routing_drawer_open());
            assert!(view.read(cx).focus_handle(cx).is_focused(window));
        })
        .expect("run batch 3 models integration test");
    }

    #[gpui_kit::test]
    async fn worst_case_long_provider_and_model_names_render_cleanly_in_new_drawers_at_960x640(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Dark, cx);
            bind_models_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Models, cx));
        let store_clone = store.clone();
        let (handle, _) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open 960x640 worst-case batch 3 window");

        cx.update_window(handle, |_, window, cx| {
            // 1. WorstCase 中 enterprise-primary 支持 OAuth + 120+ 字符超长模型名 + 16 把密钥
            store.update(cx, |s, cx| s.open_pool_in_models("enterprise-primary", cx));
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);
            assert!(window.try_find("models-oauth-start-wrap").is_some());
            window.click("models-oauth-start-wrap", cx);
            window.render_frame(cx);
            assert!(window.try_find("models-oauth-user-code").is_some());

            // 2. WorstCase 中 960x640 下打开「高级路由」抽屉（含 120+ 字符超长路由名）无 panic 且保持 468px 宽
            window.click("models-open-advanced-routing-wrap", cx);
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);
            let adv_drawer = window.find("models-advanced-drawer-host");
            assert!(adv_drawer.visible());
            assert!(adv_drawer.bounds().size.width >= px(360.0));
            assert!(adv_drawer.bounds().size.width <= px(468.0));
        })
        .expect("run worst-case batch 3 drawers test");
    }

    #[gpui_kit::test]
    async fn stage2_live_intake_add_key_unmatched_prefill_inline_form_and_priority_persistence(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use crate::hub::Request as HubRequest;
        use crate::session::{Command, Update};
        use tokio::sync::mpsc::unbounded_channel;
        use zenpie_api::UpdatePoolKeyRequest;

        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_models_keys(cx);
        });

        let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
        let (upd_tx, upd_rx) = unbounded_channel::<Update>();
        let store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Models, cmd_tx, upd_rx, cx));

        upd_tx
            .send(Update::KeyPools(vec![
                PoolStatus {
                    plugin: "provider-std".into(),
                    pool: "anthropic".into(),
                    strategy: "failover".into(),
                    keys: vec![
                        PoolKeyStatus {
                            id: 1,
                            label: "Primary".into(),
                            masked: "sk-a••••1111".into(),
                            health: "healthy".into(),
                            cooldown_secs: None,
                            weight: 1,
                            priority: 0,
                        },
                        PoolKeyStatus {
                            id: 2,
                            label: "Backup".into(),
                            masked: "sk-a••••2222".into(),
                            health: "healthy".into(),
                            cooldown_secs: None,
                            weight: 1,
                            priority: 1,
                        },
                    ],
                },
                PoolStatus {
                    plugin: "provider-std".into(),
                    pool: "openai".into(),
                    strategy: "failover".into(),
                    keys: Vec::new(),
                },
            ]))
            .expect("send live keypools");
        cx.run_until_parked();

        let store_clone = store.clone();
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open live models window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            // 1. Live 模式输入条命中已知前缀 -> 真实派发 HubRequest::AddPoolKey 到 zenpied
            view.update(cx, |v, cx| {
                v.intake_input.update(cx, |input, cx| {
                    input.set_value("sk-ant-api03-livekey8899", window, cx);
                });
            });
            window.render_frame(cx);
            window.click("models-intake-submit-wrap", cx);
            assert!(matches!(
                cmd_rx.try_recv().expect("AddPoolKey cmd"),
                Command::HubRequest { ref request, .. }
                    if matches!(
                        **request,
                        HubRequest::AddPoolKey {
                            ref plugin,
                            ref pool,
                            ref req,
                        } if plugin == "provider-std"
                            && pool == "anthropic"
                            && req.secret == "sk-ant-api03-livekey8899"
                    )
            ));
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some("anthropic")
            );

            // 等待抽屉进场停稳，验证 Live 优先级上移真实派发 UpdatePoolKey { priority: Some(..), .. }
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);
            window.click("models-key-up-2", cx);
            let mut saw_prio_zero = false;
            let mut saw_prio_one = false;
            while let Ok(cmd) = cmd_rx.try_recv() {
                if let Command::HubRequest { request, .. } = cmd
                    && let HubRequest::UpdatePoolKey {
                        key_id,
                        req:
                            UpdatePoolKeyRequest {
                                priority: Some(p), ..
                            },
                        ..
                    } = *request
                {
                    if key_id == 2 && p == 0 {
                        saw_prio_zero = true;
                    }
                    if key_id == 1 && p == 1 {
                        saw_prio_one = true;
                    }
                }
            }
            assert!(
                saw_prio_zero && saw_prio_one,
                "上移应持久化交换两把密钥的 priority"
            );

            // 2. 抽屉内点击 `+ 添加密钥` 展开行内表单并写入密钥
            window.click("models-drawer-add-key-toggle-wrap", cx);
            window.render_frame(cx);
            assert!(view.read(cx).add_key_open);
            view.update(cx, |v, cx| {
                v.add_key_secret_input.update(cx, |input, cx| {
                    input.set_value("sk-ant-inline-3344", window, cx);
                });
                v.add_key_label_input.update(cx, |input, cx| {
                    input.set_value("行内新增 Key", window, cx);
                });
            });
            window.render_frame(cx);
            window.click("models-add-key-submit-wrap", cx);
            assert!(matches!(
                cmd_rx.try_recv().expect("inline AddPoolKey cmd"),
                Command::HubRequest { ref request, .. }
                    if matches!(
                        **request,
                        HubRequest::AddPoolKey { ref pool, ref req, .. }
                            if pool == "anthropic"
                                && req.label == "行内新增 Key"
                                && req.secret == "sk-ant-inline-3344"
                    )
            ));
            assert!(!view.read(cx).add_key_open);

            // 3. 未命中已知前缀的密钥 -> 绝不丢失明文，自动预填至抽屉表单并允许切换目标供应商后提交
            view.update(cx, |v, cx| {
                v.intake_input.update(cx, |input, cx| {
                    input.set_value("opaque-custom-secret-7788", window, cx);
                });
            });
            window.render_frame(cx);
            window.click("models-intake-submit-wrap", cx);
            window.render_frame(cx);
            assert!(view.read(cx).add_key_open);
            assert!(view.read(cx).add_key_from_unmatched_intake);
            assert_eq!(
                view.read(cx).add_key_secret_input.read(cx).value().as_ref(),
                "opaque-custom-secret-7788"
            );
            window.click("models-add-key-pick-openai", cx);
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).add_key_secret_input.read(cx).value().as_ref(),
                "opaque-custom-secret-7788",
                "切换目标供应商不得丢失已粘贴明文"
            );
            window.click("models-add-key-submit-wrap", cx);
            assert!(matches!(
                cmd_rx.try_recv().expect("unmatched picked AddPoolKey cmd"),
                Command::HubRequest { ref request, .. }
                    if matches!(
                        **request,
                        HubRequest::AddPoolKey { ref pool, ref req, .. }
                            if pool == "openai" && req.secret == "opaque-custom-secret-7788"
                    )
            ));
        })
        .expect("run live intake/inline/priority test");
    }

    #[gpui_kit::test]
    async fn stage2_dual_entry_loop_a_b_diff_cta_virtualization_and_keyboard_a11y(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use zenpie_api::{ProviderModelItem, ProviderModelsEntry};

        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_models_keys(cx);
        });

        let mut ds = DemoDataset::for_mode(DemoMode::Normal);
        // 为 anthropic 注入 200 个模型以校验抽屉「模型可见性」uniform_list 虚拟化
        if let Some(entry) = ds
            .provider_models
            .providers
            .iter_mut()
            .find(|p| p.provider_id == "anthropic")
        {
            for i in 0..200usize {
                entry.models.push(ProviderModelItem {
                    id: format!("claude-virtual-model-{i:03}"),
                    name: format!("Claude Virtual {i:03}"),
                    owned_by: Some("anthropic".into()),
                    protocols: vec!["anthropic".into()],
                    enabled: i % 2 == 0,
                    ..ProviderModelItem::default()
                });
            }
            entry.enabled_count = entry.models.iter().filter(|m| m.enabled).count();
        } else {
            ds.provider_models
                .providers
                .push(ProviderModelsEntry::default());
        }

        let store = cx.new(|cx| DesktopStore::from_demo_dataset(ds, NavTab::Models, cx));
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
                    move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open stage2 dual-entry window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            // 记录 pending == 0 时策略分段的 X 坐标，确保待写入按钮显隐 0.0px 偏移
            let strategy_x_before = window.find("models-global-strategy").bounds().origin.x;
            assert!(
                window
                    .try_find("models-page-head-preview-diff-wrap")
                    .is_none()
            );

            // 1. Loop A：从工作台带来源 Agent (claude) 跳入模型页 -> 自动聚焦 44px 输入条
            store.update(cx, |s, cx| {
                s.jump_to_intake_for_agent("claude", NavTab::Models, cx);
            });
            window.render_frame(cx);
            assert!(
                view.read(cx)
                    .intake_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window),
                "jump_to_intake_for_agent 应自动聚焦模型页 44px 输入条"
            );

            // 粘贴 MiniMax 密钥 -> 真实入池并自动绑定至来源 Agent (claude)，清空 intake_origin_agent，页头亮起「待写入 1 处 · 预览 Diff」
            view.update(cx, |v, cx| {
                v.intake_input.update(cx, |input, cx| {
                    input.set_value("mm-cn-autokey5566", window, cx);
                });
            });
            window.render_frame(cx);
            window.click("models-intake-submit-wrap", cx);
            window.render_frame(cx);

            assert_eq!(store.read(cx).model().intake_origin_agent(), None);
            assert_eq!(store.read(cx).model().total_pending_write_count(), 1);
            assert!(
                window
                    .try_find("models-page-head-preview-diff-wrap")
                    .is_some()
            );

            // 验证页头待写入 Diff 按钮出现时右侧策略分段 0.0px 偏移
            let strategy_x_after = window.find("models-global-strategy").bounds().origin.x;
            assert_eq!(
                strategy_x_before, strategy_x_after,
                "待写入 Diff 按钮显隐不得引发页头控件水平偏移"
            );

            // 验证可交互 AgentStrip 芯片已将 minimax-cn 上的 claude 标记为 PendingWrite
            let minimax_chips = pool_interactive_agent_chips(store.read(cx).model(), "minimax-cn");
            assert!(
                minimax_chips
                    .iter()
                    .any(|c| c.id.as_ref() == "claude" && c.state == AgentChipState::PendingWrite)
            );
            assert!(!minimax_chips.iter().any(|c| c.id.as_ref() == "dsh"));

            // 点击页头「待写入 1 处 · 预览 Diff」一步打开 SyncDiffModal
            window.click("models-page-head-preview-diff-wrap", cx);
            window.render_frame(cx);
            assert!(store.read(cx).model().sync_diff_modal.is_some());
            store.update(cx, |s, cx| s.close_sync_diff_modal(cx));

            // 2. Loop B：`⌘K` 粘贴直通载荷在 ModelsView::render 中自动填入并提交入池
            let ant_keys_before = store
                .read(cx)
                .model()
                .find_pool("anthropic")
                .expect("anthropic")
                .keys
                .len();
            store.update(cx, |s, cx| {
                s.queue_paste_payload("sk-ant-api03-cmdkpaste4455".into(), NavTab::Models, cx);
            });
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().queued_paste_payload(), None);
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .find_pool("anthropic")
                    .expect("anthropic")
                    .keys
                    .len(),
                ant_keys_before + 1
            );

            // 3. 200+ 模型可见性 uniform_list 虚拟化验证：首屏行挂载，尾部第 199 项未挂载
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);
            assert!(
                window
                    .try_find("models-visibility-row-anthropic:claude-sonnet-4-6")
                    .is_some()
            );
            assert!(
                window
                    .try_find("models-visibility-row-anthropic:claude-virtual-model-199")
                    .is_none(),
                "200+ 模型可见性列表经 uniform_list 虚拟化后首屏不应挂载第 199 项"
            );

            // 键盘无障碍验证：通过真实 Tab 键序抵达可见性行并按 Space 切换启用态
            let enabled_before = store
                .read(cx)
                .model()
                .provider_models()
                .providers
                .iter()
                .find(|p| p.provider_id == "anthropic")
                .and_then(|e| e.models.iter().find(|m| m.id == "claude-sonnet-4-6"))
                .expect("claude-sonnet-4-6")
                .enabled;
            let root_fh = view.read(cx).focus_handle(cx);
            window.focus(&root_fh, cx);
            let mut reached_vis_row = false;
            for _ in 0..80 {
                window.press("tab", cx);
                if window
                    .find("models-visibility-row-anthropic:claude-sonnet-4-6")
                    .focused()
                    == Some(true)
                {
                    reached_vis_row = true;
                    break;
                }
            }
            assert!(
                reached_vis_row,
                "模型可见性行必须位于真实键盘 Tab 链上（tab_stop(true)）"
            );
            window.press("space", cx);
            let enabled_after = store
                .read(cx)
                .model()
                .provider_models()
                .providers
                .iter()
                .find(|p| p.provider_id == "anthropic")
                .and_then(|e| e.models.iter().find(|m| m.id == "claude-sonnet-4-6"))
                .expect("claude-sonnet-4-6")
                .enabled;
            assert_ne!(enabled_before, enabled_after, "Space 键应切换模型可见性");

            // 4. 高级路由目标芯片键盘无障碍：从默认路由输入框按 Tab 抵达芯片，按 Enter 填入全局默认路由
            window.click("models-open-advanced-routing-wrap", cx);
            cx.background_executor()
                .advance_clock(Duration::from_millis(300));
            window.render_frame(cx);
            let target_model = store
                .read(cx)
                .model()
                .available_route_targets()
                .into_iter()
                .next()
                .expect("至少存在一个可选路由目标");
            view.update(cx, |v, cx| {
                v.adv_default_route_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            });
            let default_input_fh = view
                .read(cx)
                .adv_default_route_input
                .read(cx)
                .focus_handle(cx);
            window.focus(&default_input_fh, cx);
            let chip_id = SharedString::from(format!("models-adv-default-pick-{target_model}"));
            let mut reached_chip = false;
            for _ in 0..10 {
                window.press("tab", cx);
                if window.find(chip_id.clone()).focused() == Some(true) {
                    reached_chip = true;
                    break;
                }
            }
            assert!(
                reached_chip,
                "高级路由目标芯片必须位于真实键盘 Tab 链上（tab_stop(true)）"
            );
            window.press("enter", cx);
            assert_eq!(
                view.read(cx)
                    .adv_default_route_input
                    .read(cx)
                    .value()
                    .as_ref(),
                target_model.as_str()
            );
        })
        .expect("run stage2 dual-entry, virtualization & a11y test");
    }
}
