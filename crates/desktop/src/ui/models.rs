//! ZenPie 桌面端模型与密钥池页面（`ModelsView`）。
//!
//! 严格遵循 `DESIGN.md` 规范：
//! - **86px `PageHead`**：全页唯一一处 `24px` Geist Pixel Square 分子读数（如 `13`，任一密钥 429 限流时转 `warn`）+
//!   `11px ink-3` 分母与单位（`/ 16 可用密钥`）、2 组键值（`首字延迟`、`在用供应商`）与右侧无边框全局路由策略
//!   `SegmentedUnderline`（`故障转移` / `均衡轮询`）+ 紧凑 `FilterInput`；
//! - **44px 无边框页面内输入条**（`ZpInputVariant::Inline`）：承接粘贴 API Key、`curl` 或 `.env` 片段并触发接入反馈；
//! - **铺满全宽的 6 列 `56px` `ListRow` 列表**（绝不做左右分栏主从视图）：
//!   1. `17px` 单色品牌 SVG + 名称与 `mono` Host 副标题；
//!   2. 固定宽度大号 `8×16px` `MeterSegments`（最多渲染 8 格，超 8 把 Key 显示 `+N` 角标，零列偏移）+ AA 摘要；
//!   3. 只读无边框单色 SVG `AgentStrip`（仅渲染路由到此池的 Agent，未使用时以 `ink-3` 文字显示“未使用”）；
//!   4. 20 格居中对称 `VernierScaleView`（由各池独立 `VernierSpring` 驱动，`reduced_motion` 下直接吸附）+ 配额读数；
//!   5. 右对齐延迟读数（测活 / 刷新后经 `event_lit_intensity` 在 1.4s 内平滑褪色）；
//!   6. 启用模型预览（完整清单见悬停提示）与悬停微弱箭头；
//! - **`468px` 右侧动画 `DetailDrawer`（无遮罩，列表保持可点击、点另一行原地 160ms 切换、关闭 180ms 滑出）**：
//!   - 顶部横向三列 `cp-meta`（`协议 | 首字延迟 + 测活 | 剩余配额 + 刷新`），零状态重复；
//!   - 全宽边到边发丝线分区，标题统一 `15px Headline ink`：`密钥列表`（`40px` 单行密集行 + 悬停显隐 `上移` / `停用` / 固定宽两段确认 `移除`）、
//!     `路由到这里`（模型、备援池与单色 Agent SVG）、`模型可见性`（复用共享 `ZpCheckbox`）；
//!   - 底部内凹 `bench` 底栏：钥匙串安全说明（武装时切换为实时影响提示）+ 幽灵两段确认 `移除供应商`。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::{Duration, Instant};

use gpui_kit::component::input::InputState;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, AsyncApp, Context, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Task, Window, actions, div, px, svg,
};
use zenpie_api::{
    PoolKeyStatus, PoolStatus, ProtocolStatus, ProviderModelFetchStatus, ProviderModelsEntry,
    ProviderQuotaEntry, ProviderQuotaStatus, ProviderQuotaWindow,
};

use crate::icons::{agent_icon_path, provider_icon_path};
use crate::orrery::math::{AgentTakeoverMode, NodeStatus};
use crate::orrery::spring::VernierSpring;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::{MotionTokens, px_to_rems};
use crate::ui::components::{
    AgentChip, AgentChipState, AgentStrip, DetailDrawer, FilterInput, KeySegmentState, ListRow,
    MeterSegments, PageHead, PageHeadKv, SegmentItem, SegmentedUnderline, StatusTone,
    VernierScaleView, VernierTone, ZpButton, ZpCheckbox, ZpInput,
};
use crate::ui::state::{
    DangerAction, DesktopModel, DesktopStore, EVENT_LIT_DURATION_MS, QUOTA_WARN_REMAINING_PCT,
    agent_short_label,
};

const MODELS_KEY_CONTEXT: &str = "ZenPieModels";

/// 列表行大号计量竖条单行最大段数，防止 16 把 Key 极限场景挤偏右侧列。
const MAX_VISIBLE_METER_SEGMENTS: usize = 8;

/// 列表行 Agent 条单行最大图标数，超出时追加 `+N` 避免挤偏右侧配额列。
const MAX_VISIBLE_AGENT_ICONS: usize = 4;

/// 游标刻度尺标准刻度数（与 `DESIGN.md` 与 HTML Demo 对齐）。
const QUOTA_VERNIER_TICKS: usize = 20;

/// 移除供应商二次确认自动解除时长（毫秒）。
const REMOVE_PROVIDER_ARM_TIMEOUT_MS: u64 = 4_000;

/// 动画轮询步进间隔（约 60fps，仅在弹簧运动或 1.4s 褪色期间运行，静止自动停止）。
const ANIMATION_TICK_MS: u64 = 16;

actions!(
    zenpie_models,
    [
        SelectPrevPool,
        SelectNextPool,
        OpenSelectedPoolDrawer,
        CloseModelsDrawer,
    ]
);

/// 注册模型页键盘导航快捷键（`↑` / `↓` / `Enter` / `Esc`）。
pub fn bind_models_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevPool, Some(MODELS_KEY_CONTEXT)),
        KeyBinding::new("down", SelectNextPool, Some(MODELS_KEY_CONTEXT)),
        KeyBinding::new("enter", OpenSelectedPoolDrawer, Some(MODELS_KEY_CONTEXT)),
        KeyBinding::new("escape", CloseModelsDrawer, Some(MODELS_KEY_CONTEXT)),
    ]);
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
        /// 列表行紧凑数值读数（如 `"68%"`、`"41%"`、`"剩余 0% (超限 142%)"`）。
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
    /// 尚未配置配额查询凭据。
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
    /// 备援供应商展示名（无备援时为 `None`）。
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

    if let Some(url) = cap.and_then(|c| c.default_base_url.as_deref()) {
        let stripped = url
            .trim()
            .strip_prefix("https://")
            .or_else(|| url.trim().strip_prefix("http://"))
            .unwrap_or(url.trim())
            .trim_end_matches('/');
        if !stripped.is_empty() {
            return stripped.to_string();
        }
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

    // 2. 启用密钥的平均测活延迟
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

/// 为列表行第 6 列生成紧凑模型预览与完整悬停提示（零 `·` 拼接）。
pub fn pool_models_preview(model: &DesktopModel, pool: &PoolStatus) -> (String, Option<String>) {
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
    let mut parts: Vec<String> = list
        .iter()
        .take(3)
        .map(|id| short_model_token(id))
        .collect();
    if list.len() > 3 {
        parts.push(format!("+{}", list.len() - 3));
    }
    (parts.join("  "), Some(full_tooltip))
}

fn short_model_token(model_id: &str) -> String {
    let trimmed = model_id.trim();
    if let Some(rest) = trimmed.strip_prefix("claude-") {
        rest.to_string()
    } else {
        trimmed.to_string()
    }
}

/// 派生抽屉「路由到这里」分区的模型、备援供应商及使用中的 Agent 列表。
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

        // 优先取当前池之后的下一个备援候选，否则取其他候选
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
                Some(fb) => format!("{agent_name} 将改用备援 {fb}"),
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

/// 按本地「上移」顺序覆盖投影单池的密钥与对应计量竖条段状态。
fn ordered_keys_and_segments(
    model: &DesktopModel,
    pool: &PoolStatus,
    order_override: Option<&[u64]>,
) -> Vec<(PoolKeyStatus, KeySegmentState)> {
    let base_segments = model.pool_meter_segments(pool);
    let base_pairs: BTreeMap<u64, (PoolKeyStatus, KeySegmentState)> = pool
        .keys
        .iter()
        .cloned()
        .zip(base_segments)
        .map(|(k, s)| (k.id, (k, s)))
        .collect();

    let mut ordered_ids: Vec<u64> = Vec::with_capacity(pool.keys.len());
    if let Some(ov) = order_override {
        for &id in ov {
            if base_pairs.contains_key(&id) && !ordered_ids.contains(&id) {
                ordered_ids.push(id);
            }
        }
    }
    for k in &pool.keys {
        if !ordered_ids.contains(&k.id) {
            ordered_ids.push(k.id);
        }
    }

    let is_failover = pool.strategy.eq_ignore_ascii_case("failover");
    let has_override = order_override.is_some();

    let first_healthy_id = if is_failover && has_override {
        ordered_ids.iter().copied().find(|id| {
            base_pairs.get(id).is_some_and(|(_, seg)| {
                matches!(seg, KeySegmentState::Active | KeySegmentState::Standby)
            })
        })
    } else {
        None
    };

    ordered_ids
        .into_iter()
        .filter_map(|id| {
            let (key, orig_seg) = base_pairs.get(&id)?.clone();
            let seg = if is_failover
                && has_override
                && matches!(orig_seg, KeySegmentState::Active | KeySegmentState::Standby)
            {
                if first_healthy_id == Some(id) {
                    KeySegmentState::Active
                } else {
                    KeySegmentState::Standby
                }
            } else {
                orig_seg
            };
            Some((key, seg))
        })
        .collect()
}

/// 解析 44px 页面内输入条粘贴的 API Key、`curl` 命令或 `.env` 片段（脱敏返回，绝不回显明文）。
pub fn parse_intake_input(raw: &str) -> Option<IntakeParseResult> {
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
    } else if lower_tok.starts_with("sk-")
        || upper.contains("OPENAI")
        || trimmed.contains("api.openai.com")
    {
        Some("openai".to_string())
    } else {
        None
    };

    Some(IntakeParseResult {
        provider_hint,
        masked_key: mask_secret_preview(&token),
    })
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
                .unwrap_or_else(|| "未配置配额凭据".to_string()),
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
                    format!("剩余 0% (超限 {:.0}%)", used_pct)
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

/// ZenPie 桌面端模型与密钥池页面视图。
///
/// 观察 [`DesktopStore`]，持有筛选框与页面内输入条 [`InputState`]、各池独立的 [`VernierSpring`] 物理指针、
/// 1.4s `event_lit_intensity` 平滑褪色时钟与抽屉 180ms 退场态；业务状态归属 [`DesktopStore`]。
pub struct ModelsView {
    store: Entity<DesktopStore>,
    focus_handle: FocusHandle,
    filter_input: Entity<InputState>,
    intake_input: Entity<InputState>,
    /// 页面内输入条提交后的短暂反馈消息。
    intake_feedback: Option<(String, StatusTone)>,
    /// 键盘 `↑`/`↓` 聚焦行标识（仅在抽屉打开或用户显式键盘导航时高亮，杜绝关闭态误高亮）。
    selected_pool: Option<String>,
    keyboard_nav_active: bool,
    /// 记录上一帧打开的抽屉池，以便关闭时驱动 180ms `DetailDrawer::closing(true)` 滑出动画。
    last_open_drawer_pool: Option<String>,
    closing_drawer_pool: Option<String>,
    drawer_close_task: Option<Task<()>>,
    /// 各密钥池配额游标刻度尺的二阶阻尼振子指针（范围 `0.0..=100.0`）。
    quota_springs: BTreeMap<String, VernierSpring>,
    /// 测活覆盖延迟（毫秒）。
    probed_latencies: BTreeMap<String, u64>,
    /// 本地密钥优先级上移顺序覆盖（按 `pool_id -> Vec<key_id>`）。
    key_order_overrides: BTreeMap<String, Vec<u64>>,
    /// 抽屉底部「移除供应商」二次确认武装态（按 `Esc` 优先解除）。
    armed_remove_provider: Option<String>,
    remove_provider_arm_task: Option<Task<()>>,
    /// 离线演示模式下确认移除的供应商集合。
    removed_pools: BTreeSet<String>,
    /// 演示模式下的真实壁钟起点映射（驱动 `model.event_lit_intensity` 在 `--demo` 下同样 1.4s 平滑褪色）。
    demo_lit_wall_starts: BTreeMap<String, Instant>,
    /// 本地瞬时事件亮起时钟（例如抽屉内「测活」反馈）。
    local_lit_starts: BTreeMap<String, Instant>,
    last_observed_toast_id: Option<u64>,
    /// 统一 60fps 动画循环任务（弹簧运动或 1.4s 褪色结束自动停止，0% 空闲 CPU）。
    animation_task: Option<Task<()>>,
    last_animation_tick: Option<Instant>,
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
    /// 创建模型与密钥池页面视图，并订阅 [`DesktopStore`] 与筛选输入变化。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选供应商或模型"));
        let intake_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("粘贴 API Key、curl 命令或 .env 配置")
        });

        let (initial_drawer, initial_springs, initial_toast_id) = {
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

        Self {
            store,
            focus_handle,
            filter_input,
            intake_input,
            intake_feedback: None,
            selected_pool: initial_drawer.clone(),
            keyboard_nav_active: false,
            last_open_drawer_pool: initial_drawer,
            closing_drawer_pool: None,
            drawer_close_task: None,
            quota_springs: initial_springs,
            probed_latencies: BTreeMap::new(),
            key_order_overrides: BTreeMap::new(),
            armed_remove_provider: None,
            remove_provider_arm_task: None,
            removed_pools: BTreeSet::new(),
            demo_lit_wall_starts: BTreeMap::new(),
            local_lit_starts: BTreeMap::new(),
            last_observed_toast_id: initial_toast_id,
            animation_task: None,
            last_animation_tick: None,
            _subscriptions: vec![store_sub, filter_sub],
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

    /// 读取指定密钥池当前的 `VernierSpring` 物理指针（供测试校验弹簧收敛与 `reduced_motion` 吸附）。
    pub fn quota_spring(&self, pool_id: &str) -> Option<&VernierSpring> {
        self.quota_springs.get(pool_id)
    }

    /// 清空筛选框并将焦点归还列表。
    pub fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.ensure_valid_selection(cx);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// 提交 44px 页面内输入条（粘贴 API Key / `curl` / `.env`）。
    pub fn submit_intake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.intake_input.read(cx).value();
        let Some(parsed) = parse_intake_input(raw.as_ref()) else {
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

        let matched_pool = {
            let model = self.store.read(cx).model();
            parsed.provider_hint.as_deref().and_then(|hint| {
                model
                    .keypools()
                    .iter()
                    .find(|p| !self.removed_pools.contains(&p.pool) && p.pool == hint)
                    .map(|p| (p.pool.clone(), model.pool_label(&p.pool)))
            })
        };

        if let Some((pool_id, label)) = matched_pool {
            self.intake_feedback = Some((
                format!("已识别 {label} 密钥 {}，已打开详情", parsed.masked_key),
                StatusTone::Live,
            ));
            self.trigger_local_lit("intake", cx);
            self.selected_pool = Some(pool_id.clone());
            self.closing_drawer_pool = None;
            self.drawer_close_task = None;
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(&pool_id, cx));
        } else {
            self.intake_feedback = Some((
                format!("已解析密钥 {}，可从供应商详情接入", parsed.masked_key),
                StatusTone::Live,
            ));
            self.trigger_local_lit("intake", cx);
        }
        cx.notify();
    }

    /// 单击某个密钥池行：点同一行关闭抽屉，点另一行原地切换抽屉内容。
    pub fn click_pool_row(&mut self, pool_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let already_open =
            self.store.read(cx).model().models_drawer_pool.as_deref() == Some(pool_id);
        self.clear_remove_provider_arm();
        if already_open {
            self.keyboard_nav_active = false;
            self.store.update(cx, |s, cx| s.close_models_drawer(cx));
        } else {
            self.selected_pool = Some(pool_id.to_string());
            self.keyboard_nav_active = false;
            self.closing_drawer_pool = None;
            self.drawer_close_task = None;
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(pool_id, cx));
        }
        cx.notify();
    }

    /// 方向键 `↑`/`↓` 移动选择；若抽屉已打开则原地切换抽屉内容（Interaction Convention #3）。
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> Option<String> {
        let visible_ids: Vec<String> = {
            let query = self.filter_input.read(cx).value();
            let model = self.store.read(cx).model();
            filter_pools(model, query.as_ref())
                .into_iter()
                .filter(|p| !self.removed_pools.contains(&p.pool))
                .map(|p| p.pool.clone())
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
        self.clear_remove_provider_arm();
        let drawer_open = self.store.read(cx).model().models_drawer_pool.is_some();
        if drawer_open {
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(&next_pool, cx));
        }
        cx.notify();
        Some(next_pool)
    }

    /// 回车键打开当前选中密钥池的详情抽屉。
    pub fn open_selected_drawer(&mut self, cx: &mut Context<Self>) {
        let target = {
            let query = self.filter_input.read(cx).value();
            let model = self.store.read(cx).model();
            let visible: Vec<&PoolStatus> = filter_pools(model, query.as_ref())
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
            self.closing_drawer_pool = None;
            self.drawer_close_task = None;
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(&pool_id, cx));
            cx.notify();
        }
    }

    /// 响应 `Esc`：遵循 `The Topmost First Rule` 先解除二次确认，再关闭抽屉并归还焦点。
    pub fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 1. 优先解除抽屉底部「移除供应商」二次确认武装态，不关闭抽屉
        if self.armed_remove_provider.is_some() {
            self.clear_remove_provider_arm();
            cx.notify();
            return;
        }
        let was_open = self.is_drawer_open(cx);
        let handled = self.store.update(cx, |s, cx| s.handle_escape(cx));
        if handled && was_open && !self.is_drawer_open(cx) {
            self.keyboard_nav_active = false;
            window.focus(&self.focus_handle, cx);
        }
        if handled {
            cx.notify();
        }
    }

    /// 直接关闭详情抽屉（点击关闭按钮或列表空白处）并将焦点归还列表。
    pub fn close_drawer_direct(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_remove_provider_arm();
        if self.is_drawer_open(cx) {
            self.keyboard_nav_active = false;
            self.store.update(cx, |s, cx| s.close_models_drawer(cx));
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// 抽屉内「上移」单把密钥优先级（立即同步抽屉与列表行计量竖条顺序）。
    fn move_key_up(&mut self, pool_id: &str, key_id: u64, cx: &mut Context<Self>) {
        let base_ids: Vec<u64> = {
            let model = self.store.read(cx).model();
            let Some(pool) = model.find_pool(pool_id) else {
                return;
            };
            pool.keys.iter().map(|k| k.id).collect()
        };
        let entry = self
            .key_order_overrides
            .entry(pool_id.to_string())
            .or_insert_with(|| base_ids.clone());
        // 与当前真实密钥集对齐
        entry.retain(|id| base_ids.contains(id));
        for id in base_ids {
            if !entry.contains(&id) {
                entry.push(id);
            }
        }
        if let Some(pos) = entry.iter().position(|&id| id == key_id)
            && pos > 0
        {
            entry.swap(pos, pos - 1);
            self.trigger_local_lit(&format!("keyorder:{pool_id}"), cx);
            cx.notify();
        }
    }

    /// 抽屉 `cp-meta`「测活」动作：刷新延迟并以 1.4s `live_fg` 平滑亮起。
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
            let (is_demo, plugin, key_ids) = {
                let model = self.store.read(cx).model();
                match model.find_pool(pool_id) {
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

        // 1. 抽屉开关状态与 180ms 退场滑出
        if drawer_pool != self.last_open_drawer_pool {
            if let Some(prev) = self.last_open_drawer_pool.clone()
                && drawer_pool.is_none()
            {
                self.clear_remove_provider_arm();
                if reduced_motion {
                    self.closing_drawer_pool = None;
                    self.drawer_close_task = None;
                } else {
                    self.closing_drawer_pool = Some(prev);
                    let exit_dur = zp_tokens(cx).motion.drawer_exit;
                    self.drawer_close_task =
                        Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                            cx.background_executor().timer(exit_dur).await;
                            let _ = this.update(cx, |view, cx| {
                                view.closing_drawer_pool = None;
                                view.drawer_close_task = None;
                                cx.notify();
                            });
                        }));
                }
            } else if drawer_pool.is_some() {
                self.closing_drawer_pool = None;
                self.drawer_close_task = None;
                self.clear_remove_provider_arm();
            }
            self.last_open_drawer_pool = drawer_pool.clone();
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
        if is_demo {
            for key in lit_keys {
                if toast_bumped || !self.demo_lit_wall_starts.contains_key(&key) {
                    self.demo_lit_wall_starts.insert(key, now);
                }
            }
        }

        self.ensure_animation_loop(cx);
    }

    fn trigger_local_lit(&mut self, key: &str, cx: &mut Context<Self>) {
        if !cx.reduce_motion() {
            self.local_lit_starts
                .insert(key.to_string(), Instant::now());
            self.ensure_animation_loop(cx);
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
        self.ensure_animation_loop(cx);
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

    fn ensure_animation_loop(&mut self, cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            for spring in self.quota_springs.values_mut() {
                if !spring.is_settled() {
                    let target = spring.target();
                    spring.snap_to(target);
                }
            }
            self.local_lit_starts.clear();
            self.animation_task = None;
            self.last_animation_tick = None;
            return;
        }

        if !self.needs_animation_tick(cx) {
            self.animation_task = None;
            self.last_animation_tick = None;
            return;
        }

        if self.animation_task.is_some() {
            return;
        }

        self.last_animation_tick = Some(Instant::now());
        self.animation_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(ANIMATION_TICK_MS))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| view.advance_animations(cx))
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn advance_animations(&mut self, cx: &mut Context<Self>) -> bool {
        let reduced_motion = cx.reduce_motion();
        let now = Instant::now();
        let dt_secs = self
            .last_animation_tick
            .map_or(ANIMATION_TICK_MS as f64 / 1000.0, |prev| {
                now.saturating_duration_since(prev).as_secs_f64()
            });
        self.last_animation_tick = Some(now);

        for spring in self.quota_springs.values_mut() {
            if !spring.is_settled() {
                spring.step(dt_secs, reduced_motion);
            }
        }

        self.local_lit_starts
            .retain(|_, started| (started.elapsed().as_millis() as u64) < EVENT_LIT_DURATION_MS);

        let keep_going = self.needs_animation_tick(cx);
        if !keep_going {
            self.animation_task = None;
            self.last_animation_tick = None;
        }
        cx.notify();
        keep_going
    }

    fn ensure_valid_selection(&mut self, cx: &App) {
        let Some(sel) = self.selected_pool.as_deref() else {
            return;
        };
        let query = self.filter_input.read(cx).value();
        let model = self.store.read(cx).model();
        let still_valid = filter_pools(model, query.as_ref())
            .into_iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .any(|p| p.pool == sel);
        if !still_valid {
            self.selected_pool = None;
            self.keyboard_nav_active = false;
        }
    }

    // ---------------------------------------------------------------- 1. PageHead (86px)

    fn render_page_head(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.store.read(cx).model();
        let (healthy_keys, total_keys) = aggregate_key_counts_excluding(model, &self.removed_pools);
        let any_rate_limited = has_any_rate_limited_key_excluding(model, &self.removed_pools);
        let active_pools = model
            .active_pools()
            .into_iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .count();
        let total_pools = model
            .keypools()
            .iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .count();
        let latency_text = match aggregate_first_token_latency_ms(
            model,
            &self.probed_latencies,
            &self.removed_pools,
        ) {
            Some(ms) => format!("{ms} ms"),
            None => "—".to_string(),
        };
        let active_strategy = derive_global_strategy(model, &self.removed_pools);

        let readout_tone = if total_keys > 0 && healthy_keys == 0 {
            StatusTone::Err
        } else if any_rate_limited {
            StatusTone::Warn
        } else {
            StatusTone::Neutral
        };

        let view_handle = cx.entity().clone();

        PageHead::new(healthy_keys.to_string())
            .readout_denominator(total_keys.to_string())
            .readout_unit("可用密钥")
            .readout_tone(readout_tone)
            .kv(PageHeadKv::new("首字延迟", latency_text))
            .kv(PageHeadKv::new(
                "在用供应商",
                format!("{active_pools} / {total_pools}"),
            ))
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
            .control(div().w(px_to_rems(172.0)).child(FilterInput::filter(
                "models-filter-input",
                &self.filter_input,
            )))
    }

    // ---------------------------------------------------------------- 2. 44px Borderless Inline Intake Bar

    fn render_intake_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let reduced_motion = cx.reduce_motion();
        let intake_lit = self.watched_lit_intensity("intake", cx);

        let feedback_el = self.intake_feedback.as_ref().map(|(msg, tone)| {
            let color = match tone {
                StatusTone::Live => blend_event_lit_color(
                    c.ink_3,
                    c.live_fg,
                    intake_lit,
                    &tokens.motion,
                    reduced_motion,
                ),
                StatusTone::Warn => c.warn_fg,
                StatusTone::Err => c.err_fg,
                StatusTone::Neutral => c.ink_3,
            };
            div()
                .flex_shrink_0()
                .max_w(px_to_rems(280.0))
                .truncate()
                .text_color(color)
                .zp_text(tokens.typography.label, &fonts)
                .child(msg.clone())
        });

        h_flex()
            .id("models-intake-bar")
            .w_full()
            .h(tokens.height.topbar)
            .flex_shrink_0()
            .bg(c.slab)
            .items_stretch()
            // 左侧 8px 补齐 + ZpInput::inline 内部 16px = 严格对齐 24px 页边距
            .child(
                div()
                    .w(tokens.spacing.sm)
                    .flex_shrink_0()
                    .bg(c.slab)
                    .border_b_1()
                    .border_color(c.line),
            )
            .child(div().flex_1().min_w_0().child(
                ZpInput::inline("models-intake-input", &self.intake_input).prefix_icon(None),
            ))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .h_full()
                    .pr(tokens.spacing.xl)
                    .bg(c.slab)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .when_some(feedback_el, |this, el| this.child(el))
                    .child(register_test_target(
                        div().id("models-intake-submit-wrap").child(
                            ZpButton::new("models-intake-submit")
                                .primary()
                                .small()
                                .label("接入密钥")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_intake(window, cx);
                                })),
                        ),
                    )),
            )
    }

    // ---------------------------------------------------------------- 3. Full-width 6-column 56px ListRow List

    fn render_pool_list(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let query = self.filter_input.read(cx).value();
        let model = self.store.read(cx).model();
        let total_pools = model
            .keypools()
            .iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .count();
        let filtered: Vec<PoolStatus> = filter_pools(model, query.as_ref())
            .into_iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .cloned()
            .collect();
        let drawer_pool = model.models_drawer_pool.clone();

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
                            SharedString::from("当前尚未配置任何供应商密钥池")
                        } else {
                            SharedString::from(format!("没有匹配“{trimmed}”的密钥池或模型"))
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

        // 计算所有行共享的第 6 列宽度，保证 960px 总行宽严格 <= 960px 零重叠，1400px 铺满无大片留白
        let viewport_w_px: f32 = window.viewport_size().width.into();
        let models_col_px = (viewport_w_px - 896.0).clamp(52.0, 440.0);

        let mut rows = Vec::with_capacity(filtered.len());
        for pool in &filtered {
            rows.push(self.render_pool_row(pool, drawer_pool.as_deref(), models_col_px, cx));
        }

        v_flex()
            .id("models-list-scroll")
            .size_full()
            .bg(c.bench)
            .overflow_y_scrollbar()
            .children(rows)
            // 列表下方空白区：点击关闭抽屉（不干扰任意行的点击事件）
            .child(register_test_target(
                div()
                    .id("models-list-blank-area")
                    .flex_1()
                    .min_h(tokens.spacing.xxl)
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
        models_col_px: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let reduced_motion = cx.reduce_motion();
        let model = self.store.read(cx).model();

        let pool_id = pool.pool.clone();
        let label = model.pool_label(&pool.pool);
        let host = pool_host(model, pool);
        let is_used = model.is_pool_used(&pool.pool);

        // 修复 F3 / P1-1：仅当抽屉在此行打开或用户显式键盘 ↑/↓ 导航至此行时才高亮
        let is_selected = drawer_pool == Some(pool.pool.as_str())
            || (drawer_pool.is_none()
                && self.keyboard_nav_active
                && self.selected_pool.as_deref() == Some(pool.pool.as_str()));

        // Column 2：固定宽度大号 8×16px MeterSegments（无超量最多 8 段；超量 >8 把 Key 时最多渲染 6 段 + +N，确保「限流」不被截断）
        let ordered = ordered_keys_and_segments(
            model,
            pool,
            self.key_order_overrides.get(&pool.pool).map(Vec::as_slice),
        );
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
        let has_rate_limit = all_segments
            .iter()
            .any(|s| matches!(s, KeySegmentState::RateLimited));
        let has_error = all_segments
            .iter()
            .any(|s| matches!(s, KeySegmentState::Error));
        let meter_summary = if has_rate_limit {
            format!("{avail}/{total} 限流")
        } else if has_error {
            format!("{avail}/{total} 异常")
        } else {
            format!("{avail}/{total}")
        };
        let meter_summary_color = if has_error {
            c.err_fg
        } else if has_rate_limit {
            c.warn_fg
        } else {
            c.ink_2
        };

        let meter_col = h_flex()
            .w(px_to_rems(168.0))
            .flex_shrink_0()
            .overflow_hidden()
            .items_center()
            .gap(tokens.spacing.xs)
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
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.mono, &fonts)
                        .zp_tabular_nums()
                        .child(format!("+{overflow_keys}")),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .whitespace_nowrap()
                    .text_color(meter_summary_color)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(meter_summary),
            );

        // Column 3：只读无框单色 SVG AgentStrip（仅渲染路由到此池的 Agent，未使用时显示纯文本「未使用」）
        let routed_chips = pool_routed_agent_chips(model, &pool.pool);
        let overflow_agents = routed_chips.len().saturating_sub(MAX_VISIBLE_AGENT_ICONS);
        let visible_chips: Vec<AgentChip> = routed_chips
            .into_iter()
            .take(MAX_VISIBLE_AGENT_ICONS)
            .collect();

        let agents_col = h_flex()
            .w(px_to_rems(108.0))
            .flex_shrink_0()
            .overflow_hidden()
            .items_center()
            .gap(tokens.spacing.xs)
            .map(|this| {
                if visible_chips.is_empty() {
                    this.child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("未使用"),
                    )
                } else {
                    this.child(AgentStrip::new(
                        SharedString::from(format!("models-agents-{pool_id}")),
                        visible_chips,
                    ))
                    .when(overflow_agents > 0, |this| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(format!("+{overflow_agents}")),
                        )
                    })
                }
            });

        // Column 4：20 格居中对称 VernierScaleView（由每池独立 VernierSpring 驱动）+ 1.4s 平滑褪色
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
                    SharedString::from(format!("剩余 0% (超限 {:.0}%)", used_pct))
                } else if let Some(bal) = balance_display {
                    SharedString::from(format!("剩余 {:.0}%  余额 {bal}", remaining_pct))
                } else {
                    SharedString::from(format!("剩余配额 {:.0}%", remaining_pct))
                };

                h_flex()
                    .id(SharedString::from(format!("models-quota-col-{pool_id}")))
                    .w(px_to_rems(180.0))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .tooltip(move |window, cx| Tooltip::new(quota_tip.clone()).build(window, cx))
                    .child(
                        VernierScaleView::new(
                            SharedString::from(format!("models-vernier-{pool_id}")),
                            animated_norm,
                        )
                        .tick_count(QUOTA_VERNIER_TICKS)
                        .major_every(5)
                        .tone(if is_low {
                            VernierTone::Warn
                        } else {
                            VernierTone::Quota
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .whitespace_nowrap()
                            .text_color(readout_color)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(animated_readout),
                    )
                    .into_any_element()
            }
            PoolQuotaDisplay::Unsupported(_) => div()
                .w(px_to_rems(180.0))
                .flex_shrink_0()
                .truncate()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("无配额接口")
                .into_any_element(),
            PoolQuotaDisplay::Unconfigured(_) => div()
                .w(px_to_rems(180.0))
                .flex_shrink_0()
                .truncate()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("未配置配额")
                .into_any_element(),
            PoolQuotaDisplay::Error(_) => div()
                .w(px_to_rems(180.0))
                .flex_shrink_0()
                .truncate()
                .text_color(c.err_fg)
                .zp_text(tokens.typography.label, &fonts)
                .child("查询失败")
                .into_any_element(),
            PoolQuotaDisplay::Missing => div()
                .w(px_to_rems(180.0))
                .flex_shrink_0()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("—")
                .into_any_element(),
        };

        let middle = h_flex()
            .flex_shrink_0()
            .overflow_hidden()
            .items_center()
            .gap(tokens.spacing.md)
            .child(meter_col)
            .child(agents_col)
            .child(quota_col);

        // Column 5 & 6（行尾）：延迟读数（1.4s 平滑褪色，紧凑 `{ms}ms` 不换行）+ 简洁模型预览 + 悬停微弱箭头（零常驻“详情”文字）
        let latency_ms =
            pool_latency_ms(model, pool, self.probed_latencies.get(&pool.pool).copied());
        let latency_text = match latency_ms {
            Some(ms) => format!("{ms}ms"),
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

        let (models_preview, models_tip) = pool_models_preview(model, pool);
        let models_preview_text = if models_preview.is_empty() {
            "—".to_string()
        } else {
            models_preview
        };

        let trailing = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(tokens.spacing.md)
            .child(
                div()
                    .w(px_to_rems(60.0))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_right()
                    .text_color(latency_color)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(latency_text),
            )
            .child(
                div()
                    .id(SharedString::from(format!("models-preview-{pool_id}")))
                    .w(px_to_rems(models_col_px))
                    .flex_shrink_0()
                    .truncate()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .when_some(models_tip, |this, tip| {
                        let tip_str = SharedString::from(tip);
                        this.tooltip(move |window, cx| {
                            Tooltip::new(tip_str.clone()).build(window, cx)
                        })
                    })
                    .child(models_preview_text),
            )
            .child(
                div()
                    .w(px_to_rems(16.0))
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

        register_test_target(div().id(row_test_id).w_full().child(list_row))
    }

    // ---------------------------------------------------------------- 4. 468px Right DetailDrawer

    fn render_detail_drawer(
        &self,
        pool_id: &str,
        closing: bool,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let model = self.store.read(cx).model();
        let pool = model.find_pool(pool_id)?.clone();
        let title = model.pool_label(&pool.pool);
        let host = pool_host(model, &pool);
        let routes = pool_routed_routes(model, &pool.pool);

        let meta_strip = self.render_drawer_meta_strip(&pool, cx);
        let section_keys = self.render_drawer_keys_section(&pool, cx);
        let section_routes = self.render_drawer_routes_section(&routes, cx);
        let section_models = self.render_drawer_models_section(&pool, cx);
        let footer = self.render_drawer_footer(&pool, &routes, cx);

        let drawer = DetailDrawer::new("models-detail-drawer", title)
            .icon_path(provider_icon_path(&pool.pool))
            .subtitle(host)
            .content_key(pool.pool.clone())
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .child(meta_strip)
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

    /// 抽屉顶部横向 3 列 `cp-meta`（协议 | 首字延迟 + 测活 | 剩余配额 + 刷新），零重复状态块。
    fn render_drawer_meta_strip(
        &self,
        pool: &PoolStatus,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let reduced_motion = cx.reduce_motion();
        let model = self.store.read(cx).model();

        let protocol_text = pool_protocol_label(model, pool);
        let latency_ms =
            pool_latency_ms(model, pool, self.probed_latencies.get(&pool.pool).copied());
        let latency_text = match latency_ms {
            Some(ms) => format!("{ms} ms"),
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
                h_flex()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .child(
                        VernierScaleView::new(
                            SharedString::from(format!("models-drawer-vernier-{}", pool.pool)),
                            anim_norm,
                        )
                        .tick_count(QUOTA_VERNIER_TICKS)
                        .major_every(5)
                        .tone(if is_low {
                            VernierTone::Warn
                        } else {
                            VernierTone::Quota
                        }),
                    )
                    .child(
                        div()
                            .text_color(val_color)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(anim_readout),
                    )
                    .into_any_element()
            }
            PoolQuotaDisplay::Unsupported(_) => div()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.control, &fonts)
                .child("无配额接口")
                .into_any_element(),
            PoolQuotaDisplay::Unconfigured(_) => div()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.control, &fonts)
                .child("未配置")
                .into_any_element(),
            PoolQuotaDisplay::Error(_) => div()
                .text_color(c.err_fg)
                .zp_text(tokens.typography.control, &fonts)
                .child("查询失败")
                .into_any_element(),
            PoolQuotaDisplay::Missing => div()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.control, &fonts)
                .child("—")
                .into_any_element(),
        };

        h_flex()
            .w_full()
            .flex_wrap()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .border_b_1()
            .border_color(c.line)
            .items_end()
            .justify_between()
            .gap_x(tokens.spacing.md)
            .gap_y(tokens.spacing.sm)
            // 1. 协议
            .child(
                v_flex()
                    .min_w_0()
                    .gap(tokens.spacing.xxs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("协议"),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.name, &fonts)
                            .child(protocol_text),
                    ),
            )
            // 2. 首字延迟 + 测活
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
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                div()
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
                                        .label("测活")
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
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(quota_value_el)
                            .child(register_test_target(
                                div().id("models-drawer-refresh-quotas-wrap").child(
                                    ZpButton::new("models-drawer-refresh-quotas")
                                        .small()
                                        .ghost()
                                        .fixed_width(px(44.0))
                                        .disabled(quotas_loading)
                                        .label(if quotas_loading {
                                            "刷新中"
                                        } else {
                                            "刷新"
                                        })
                                        .on_click(move |_, _, cx| {
                                            store_for_quotas
                                                .update(cx, |s, cx| s.refresh_provider_quotas(cx));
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
            )
    }

    /// 抽屉分区 1：密钥列表（`15px Headline ink` 标题 + 单行 `40px` 密集行 + 悬停显隐操作，零常驻红按钮）。
    fn render_drawer_keys_section(
        &self,
        pool: &PoolStatus,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let is_failover = !pool.strategy.eq_ignore_ascii_case("round_robin");
        let ordered = ordered_keys_and_segments(
            model,
            pool,
            self.key_order_overrides.get(&pool.pool).map(Vec::as_slice),
        );
        let row_hover_bg = c.hover_on(c.slab);

        let mut key_rows = Vec::with_capacity(ordered.len());
        for (idx, (key, seg_state)) in ordered.into_iter().enumerate() {
            let meta = model.key_meta(&pool.plugin, &pool.pool, key.id);
            let is_disabled = meta.is_some_and(|m| m.disabled);
            let requests = meta.map_or(0, |m| m.requests);
            let req_text = if requests > 0 {
                format!("{requests} 次")
            } else {
                "—".to_string()
            };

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
            let is_armed = model.is_danger_armed(&danger_action);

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
                meta.and_then(|m| m.last_error.clone())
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

            let store_for_toggle = self.store.clone();
            let toggle_plugin = pool.plugin.clone();
            let toggle_pool = pool.pool.clone();
            let toggle_key_id = key.id;

            let store_for_remove = self.store.clone();
            let remove_action = danger_action.clone();

            key_rows.push(
                h_flex()
                    .id(SharedString::from(format!("models-key-row-{key_uid}")))
                    .group(row_group.clone())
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
                    // 3. 脱敏密钥 + 行内 429 报错（截断附完整 Tooltip）
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(tokens.spacing.xxs)
                            .child(
                                div()
                                    .truncate()
                                    .text_color(key_text_color)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(masked_text),
                            )
                            .when_some(inline_error, |this, err| {
                                let err_tip = SharedString::from(err.clone());
                                this.child(
                                    div()
                                        .id(SharedString::from(format!("models-key-err-{key_uid}")))
                                        .w_full()
                                        .truncate()
                                        .text_color(error_color)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(err_tip.clone()).build(window, cx)
                                        })
                                        .child(err),
                                )
                            }),
                    )
                    // 4. 状态与今日请求数（悬停或武装时淡出，给固定位置的操作栏让位）
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.md)
                            .opacity(if is_armed { 0.0 } else { 1.0 })
                            .group_hover(row_group.clone(), |s| s.opacity(0.0))
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(cue_color)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(cue_text),
                            )
                            .child(
                                div()
                                    .w(px_to_rems(52.0))
                                    .flex_shrink_0()
                                    .text_right()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(req_text),
                            ),
                    )
                    // 5. 悬停显隐操作栏（武装态常显，按钮全部固定宽，零相邻位移、零常驻红按钮）
                    .child(
                        h_flex()
                            .absolute()
                            .right(tokens.spacing.xl)
                            .top_0()
                            .bottom_0()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .pl(tokens.spacing.sm)
                            .bg(if is_armed { c.slab } else { row_hover_bg })
                            .opacity(if is_armed { 1.0 } else { 0.0 })
                            .group_hover(row_group, |s| s.opacity(1.0))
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
                                            .fixed_width(px(40.0))
                                            .disabled(idx == 0)
                                            .label("上移")
                                            .on_click(move |_, _, cx| {
                                                view_for_up.update(cx, |this, cx| {
                                                    this.move_key_up(&up_pool, up_key_id, cx);
                                                });
                                            }),
                                        ),
                                ))
                            })
                            .child(register_test_target(
                                div()
                                    .id(SharedString::from(format!("models-key-toggle-{}", key.id)))
                                    .child(
                                        ZpButton::new(SharedString::from(format!(
                                            "models-key-toggle-btn-{key_uid}"
                                        )))
                                        .small()
                                        .ghost()
                                        .fixed_width(px(40.0))
                                        .label(if is_disabled { "启用" } else { "停用" })
                                        .on_click(
                                            move |_, _, cx| {
                                                store_for_toggle.update(cx, |s, cx| {
                                                    s.set_pool_key_disabled(
                                                        &toggle_plugin,
                                                        &toggle_pool,
                                                        toggle_key_id,
                                                        !is_disabled,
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
                                            crate::ui::components::ZpButtonVariant::Danger
                                        } else {
                                            crate::ui::components::ZpButtonVariant::Ghost
                                        })
                                        .confirm_pending(is_armed)
                                        .fixed_width(px(64.0))
                                        .label(if is_armed { "确认移除" } else { "移除" })
                                        .on_click(
                                            move |_, _, cx| {
                                                store_for_remove.update(cx, |s, cx| {
                                                    s.trigger_danger_action(
                                                        remove_action.clone(),
                                                        cx,
                                                    );
                                                });
                                            },
                                        ),
                                    ),
                            )),
                    ),
            );
        }

        let strategy_hint = if is_failover {
            "按顺序承接，限流时顺延"
        } else {
            "均衡轮询，顺序不影响"
        };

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
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(strategy_hint),
                            )
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("今日请求"),
                            ),
                    ),
            )
            .when(key_rows.is_empty(), |this| {
                this.child(
                    div()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.sm)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("该密钥池尚未配置 API Key"),
                )
            })
            .children(key_rows)
    }

    /// 抽屉分区 2：「路由到这里」（展示路由模型、备援供应商与单色 Agent SVG 图标）。
    fn render_drawer_routes_section(
        &self,
        routes: &[PoolRouteEntry],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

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
                    Some(fb) => format!("备援 {fb}"),
                    None => "无备援".to_string(),
                };
                let model_tip = SharedString::from(route.model_id.clone());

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
                                div()
                                    .id(SharedString::from(format!(
                                        "models-route-model-{}",
                                        route.model_id
                                    )))
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(if is_idle { c.ink_3 } else { c.ink })
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(model_tip.clone()).build(window, cx)
                                    })
                                    .child(route.model_id.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(fb_text),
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
                            .flex_wrap()
                            .items_center()
                            .gap(tokens.spacing.md)
                            .children(route.agents.iter().map(|(agent_id, agent_name)| {
                                h_flex()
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
                                        div()
                                            .text_color(c.ink_2)
                                            .zp_text(tokens.typography.control, &fonts)
                                            .child(agent_name.clone()),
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
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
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

        let mut model_rows = Vec::new();
        if let Some(ref e) = entry {
            for item in &e.models {
                let checked = item.enabled;
                let store_for_toggle = self.store.clone();
                let plugin_id = e.plugin_id.clone();
                let provider_id = e.provider_id.clone();
                let model_id = item.id.clone();
                let row_uid = SharedString::from(format!("{}:{}", provider_id, item.id));
                let display_name = if item.name.trim().is_empty() {
                    item.id.clone()
                } else {
                    item.name.clone()
                };
                let show_id_sub = display_name != item.id;
                let limit_summary = item
                    .limit
                    .as_ref()
                    .and_then(|l| l.context)
                    .map(format_token_limit);
                let name_tip = SharedString::from(display_name.clone());
                let id_tip = SharedString::from(item.id.clone());

                let checkbox = ZpCheckbox::new(
                    SharedString::from(format!("models-visibility-cb-{row_uid}")),
                    checked,
                )
                .focusable(false);

                model_rows.push(register_test_target(
                    div()
                        .id(SharedString::from(format!(
                            "models-visibility-row-{row_uid}"
                        )))
                        .w_full()
                        .min_h(tokens.height.command_item)
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.xs)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .hover(move |s| s.bg(c.hover))
                        .active(move |s| s.bg(c.pressed))
                        .on_click(move |_, _, cx| {
                            store_for_toggle.update(cx, |s, cx| {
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
                                .child(checkbox)
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(tokens.spacing.xxs)
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "models-vis-name-{row_uid}"
                                                )))
                                                .truncate()
                                                .text_color(if checked { c.ink } else { c.ink_3 })
                                                .zp_text(tokens.typography.name, &fonts)
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(name_tip.clone()).build(window, cx)
                                                })
                                                .child(display_name),
                                        )
                                        .when(show_id_sub, |this| {
                                            this.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "models-vis-id-{row_uid}"
                                                    )))
                                                    .truncate()
                                                    .text_color(c.ink_3)
                                                    .zp_text(tokens.typography.mono, &fonts)
                                                    .tooltip(move |window, cx| {
                                                        Tooltip::new(id_tip.clone())
                                                            .build(window, cx)
                                                    })
                                                    .child(item.id.clone()),
                                            )
                                        }),
                                ),
                        )
                        .when_some(limit_summary, |this, lim| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(lim),
                            )
                        }),
                ));
            }
        }

        let fetch_error = entry
            .as_ref()
            .filter(|e| e.status == ProviderModelFetchStatus::Error)
            .and_then(|e| e.error.clone());

        v_flex()
            .w_full()
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.xs)
            .child(
                h_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.xs)
                    .items_center()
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
                                    .text_color(count_color)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("{enabled_count}/{total_count}")),
                            ),
                    )
                    .child(
                        ZpButton::new("models-drawer-refresh-models")
                            .small()
                            .ghost()
                            .fixed_width(px(68.0))
                            .disabled(refreshing)
                            .label(if refreshing {
                                "刷新中…"
                            } else {
                                "刷新目录"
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
            .when(model_rows.is_empty(), |this| {
                this.child(
                    div()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.xs)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("当前供应商暂无已拉取的模型目录"),
                )
            })
            .children(model_rows)
    }

    /// 抽屉底部内凹 `bench` 底栏：钥匙串安全说明（武装时切换实时影响警告）+ 固定宽两段确认「移除供应商」。
    fn render_drawer_footer(
        &self,
        pool: &PoolStatus,
        routes: &[PoolRouteEntry],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let armed = self.armed_remove_provider.as_deref() == Some(pool.pool.as_str());
        let note_text = if armed {
            build_remove_provider_impact(routes)
        } else {
            "密钥保存在系统钥匙串，不写入配置文件".to_string()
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
                        .fixed_width(px(84.0))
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
}

impl Focusable for ModelsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ModelsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = zp_tokens(cx).colors;
        let open_pool = self.store.read(cx).model().models_drawer_pool.clone();
        let drawer_render = match (&open_pool, &self.closing_drawer_pool) {
            (Some(pool_id), _) => Some((pool_id.clone(), false)),
            (None, Some(closing_id)) => Some((closing_id.clone(), true)),
            (None, None) => None,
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
            .child(self.render_page_head(cx))
            .child(self.render_intake_bar(cx))
            // 下方内容区：铺满全宽 6 列列表 + 右侧 468px 悬浮详情抽屉（无遮罩，左侧保持可点击）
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
                            self.render_detail_drawer(&pool_id, closing, cx),
                            |this, drawer| this.child(drawer),
                        )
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
        let normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
        assert_eq!(aggregate_key_counts(&normal), (7, 9));
        assert!(has_any_rate_limited_key(&normal));
        assert_eq!(normal.active_pools().len(), 3);
        assert_eq!(normal.keypools().len(), 4);
        assert_eq!(
            protocol_engine_summary(normal.protocol_status()).as_ref(),
            "内置 4 协议"
        );
        assert!(
            aggregate_first_token_latency_ms(&normal, &BTreeMap::new(), &BTreeSet::new()).is_some()
        );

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
                assert!((remaining_pct - 32.0).abs() < 0.1);
                assert!(is_low);
                assert!(!is_over_limit);
                assert_eq!(readout, "32%");
                assert!(!readout.contains('·'));
            }
            other => panic!("期望 zenmux-builder 低配额 Ok，实际得到：{other:?}"),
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
                assert_eq!(readout, "剩余 0% (超限 142%)");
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

        // 路由到这里：至少包含模型与备援信息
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
            assert!(drawer.bounds().size.width > px(460.0));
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

            // 7. 打开后按 Esc 关闭抽屉并将焦点归还列表
            window.click_at(
                "models-row-anthropic",
                gpui_kit::point(px(80.0), px(28.0)),
                cx,
            );
            assert!(view.read(cx).is_drawer_open(cx));
            window.press("escape", cx);
            assert!(!view.read(cx).is_drawer_open(cx));
            assert!(view.read(cx).focus_handle(cx).is_focused(window));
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

            // 1. 44px 页面内输入条提交 Anthropic 密钥 -> 自动识别并打开 anthropic 抽屉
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
            assert!(view.read(cx).intake_feedback.is_some());

            // 验证 failover 初始计量竖条：[Active, Standby, Disabled]
            {
                let model = store.read(cx).model();
                let pool = model.find_pool("anthropic").expect("anthropic 池应存在");
                assert_eq!(
                    model.pool_meter_segments(pool),
                    vec![
                        KeySegmentState::Active,
                        KeySegmentState::Standby,
                        KeySegmentState::Disabled,
                    ]
                );
            }

            // 2. 点击「上移」将 Key #2 移到第 1 位
            window.click("models-key-up-2", cx);
            assert_eq!(
                view.read(cx)
                    .key_order_overrides
                    .get("anthropic")
                    .map(Vec::as_slice),
                Some(&[2, 1, 3][..])
            );

            // 3. 点击抽屉「测活」触发 1.4s live 亮起强度
            window.click("models-drawer-probe-wrap", cx);
            assert!(view.read(cx).watched_lit_intensity("probe:anthropic", cx) > 0.5);

            // 4. 切换路由策略为均衡轮询（round_robin）-> 计量竖条立刻变为 [Active, Active, Disabled]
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
                    ]
                );
            }

            // 5. 停用 Key #2 -> 计量竖条变为 [Active, Disabled, Disabled]，可用密钥数减少
            window.click("models-key-toggle-2", cx);
            {
                let model = store.read(cx).model();
                let pool = model.find_pool("anthropic").expect("anthropic 池应存在");
                assert_eq!(
                    model.pool_meter_segments(pool),
                    vec![
                        KeySegmentState::Active,
                        KeySegmentState::Disabled,
                        KeySegmentState::Disabled,
                    ]
                );
                assert_eq!(model.pool_available_key_counts(pool), (1, 3));
            }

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
                3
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
                2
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
}
