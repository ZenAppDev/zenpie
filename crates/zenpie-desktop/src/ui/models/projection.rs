//! 模型页纯领域投影、过滤与共享 UI 原语辅助函数。

use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::component::{Icon, IconName, h_flex};
use gpui_kit::{
    App, BoxShadow, Hsla, IntoElement, ParentElement as _, Pixels, SharedString, Styled, div, px,
};
use zenpie_api::{PoolKeyStatus, PoolStatus, ProtocolStatus, ProviderModelsEntry};

use crate::icons::agent_icon_path;
use crate::orrery::math::{AgentTakeoverMode, NodeStatus};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    AgentChip, AgentChipState, KeySegmentState, StatusTone, strip_model_display_noise,
};
use crate::ui::state::{DesktopModel, agent_short_label};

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

pub(super) fn register_test_target<E: gpui_kit::TestSupportExt + IntoElement>(
    el: E,
) -> gpui_kit::AnyElement {
    el.test_support().into_any_element()
}

#[inline]
pub(super) fn inset_focus_shadow(color: Hsla, width: Pixels) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.0), px(0.0), color)
            .blur_radius(px(0.0))
            .spread_radius(width)
            .inset(),
    ]
}

/// 渲染远程节点来源标识：严格遵守单色服务器图标 + 等宽节点名（不着色、不加彩底）。
pub(super) fn render_remote_node_marker(peer_id: &str, cx: &App) -> impl IntoElement + use<> {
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

/// 统计全部密钥池的 `(可用健康密钥数, 总密钥数)`。
pub fn aggregate_key_counts(model: &DesktopModel) -> (usize, usize) {
    aggregate_key_counts_excluding(model, &BTreeSet::new())
}

pub(super) fn aggregate_key_counts_excluding(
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

pub(super) fn has_any_rate_limited_key_excluding(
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

fn format_cooldown_compact(secs: u64) -> String {
    if secs >= 3600 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h{m}m")
        }
    } else if secs >= 60 {
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 {
            format!("{m}m")
        } else {
            format!("{m}m{s}s")
        }
    } else {
        format!("{secs}s")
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
                Some(secs) => format!("429 限流 {}", format_cooldown_compact(secs)),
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

/// 查找密钥池对应的供应商模型目录条目。
pub(super) fn find_pool_models_entry<'a>(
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
pub(super) fn ordered_keys_and_segments(
    model: &DesktopModel,
    pool: &PoolStatus,
) -> Vec<(PoolKeyStatus, KeySegmentState)> {
    let base_segments = model.pool_meter_segments(pool);
    let mut pairs: Vec<(PoolKeyStatus, KeySegmentState)> =
        pool.keys.iter().cloned().zip(base_segments).collect();
    pairs.sort_by_key(|(k, _)| (k.priority, k.id));
    pairs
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
        .filter(|pool| pool_matches_query(model, pool, &model.pool_label(&pool.pool), &query))
        .collect()
}

/// 按筛选关键词过滤完整可见供应商列表（含真实密钥池、自定义 `provider-std` 实例与 OAuth 供应商）。
pub(super) fn filter_visible_pools(model: &DesktopModel, raw_query: &str) -> Vec<PoolStatus> {
    let all = model.visible_model_pools();
    let query = raw_query.trim().to_lowercase();
    if query.is_empty() {
        return all;
    }

    all.into_iter()
        .filter(|pool| {
            pool_matches_query(
                model,
                pool,
                &model.resolve_pool_display_name(&pool.pool),
                &query,
            )
        })
        .collect()
}

fn pool_matches_query(
    model: &DesktopModel,
    pool: &PoolStatus,
    display_label: &str,
    query: &str,
) -> bool {
    let label = display_label.to_lowercase();
    let host = pool_host(model, pool).to_lowercase();
    let strategy_zh = strategy_label(&pool.strategy).to_lowercase();
    if pool.pool.to_lowercase().contains(query)
        || label.contains(query)
        || host.contains(query)
        || pool.plugin.to_lowercase().contains(query)
        || pool.strategy.to_lowercase().contains(query)
        || strategy_zh.contains(query)
    {
        return true;
    }
    if pool
        .keys
        .iter()
        .any(|k| k.label.to_lowercase().contains(query) || k.masked.to_lowercase().contains(query))
    {
        return true;
    }
    if let Some(entry) = find_pool_models_entry(model, pool)
        && entry
            .models
            .iter()
            .any(|m| m.id.to_lowercase().contains(query) || m.name.to_lowercase().contains(query))
    {
        return true;
    }
    false
}
