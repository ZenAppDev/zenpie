//! 工作台纯数据派生、筛选、模式映射与小型视觉辅助函数。

use gpui_kit::{AnyElement, BoxShadow, IntoElement, TestSupportExt};
use zenpie_api::{LoadMode, ModelPolicyDto, PoolStatus};

use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::demo::DemoAgent;
use crate::matrix::{Capability, MatrixRow, SEARCH_TOOLS};
use crate::orrery::math::NodeStatus;
use crate::ui::components::compact_latency_ms;
use crate::ui::state::DesktopModel;

/// 远程节点在模型选择器快筛轨中的前缀标识。
pub(super) const REMOTE_PROVIDER_PREFIX: &str = "peer:";

/// 备用模型默认自动档位文案（同名模型自动跨供应商故障转移）。
pub(super) const AUTO_BACKUP_MODEL_LABEL: &str = "自动（同名跨供应商）";

/// 上下文上限快捷档位：`(分段 id, 展示文案, token 上限)`。
pub(super) const CONTEXT_CAP_PRESETS: [(&str, &str, Option<u64>); 5] = [
    ("inherit", "跟随全局", None),
    ("128000", "128K", Some(128_000)),
    ("200000", "200K", Some(200_000)),
    ("400000", "400K", Some(400_000)),
    ("1000000", "1M", Some(1_000_000)),
];

/// 思考强度档位：`(分段 id, 展示文案, 策略值)`。
pub(super) const REASONING_EFFORT_PRESETS: [(&str, &str, Option<&str>); 5] = [
    ("default", "默认", None),
    ("low", "低", Some("low")),
    ("medium", "中", Some("medium")),
    ("high", "高", Some("high")),
    ("xhigh", "极高", Some("xhigh")),
];

/// 按透明度缩放浮层投影，避免淡入/淡出过渡期投影穿透半透明底面形成暗块。
#[inline]
pub(super) fn scale_shadows(shadows: &[BoxShadow], strength: f32) -> Vec<BoxShadow> {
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

/// 仅在非退场态注册测试句柄（退场期零测试命中、零交互干扰）。
#[inline]
pub(super) fn maybe_test_target<E: TestSupportExt + IntoElement>(
    el: E,
    enabled: bool,
) -> AnyElement {
    if enabled {
        el.test_support().into_any_element()
    } else {
        el.into_any_element()
    }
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
    /// 全部能力（MCP + 联网搜索 + Skills + 规则）。
    #[default]
    All,
    /// 仅通用 MCP 服务（不含联网搜索）。
    Mcp,
    /// 仅联网搜索工具与搜索 MCP。
    Search,
    /// 仅本机 Skills。
    Skills,
    /// 全局规则（`AGENTS.md`）。
    Rules,
}

impl ToolCategoryFilter {
    /// 稳定分段标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mcp => "mcp",
            Self::Search => "search",
            Self::Skills => "skills",
            Self::Rules => "rules",
        }
    }

    /// 正式中文标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Mcp => "MCP",
            Self::Search => "联网搜索",
            Self::Skills => "Skills",
            Self::Rules => "规则",
        }
    }

    /// 从分段标识解析。
    pub fn from_id(id: &str) -> Self {
        match id {
            "mcp" => Self::Mcp,
            "search" => Self::Search,
            "skills" => Self::Skills,
            "rules" => Self::Rules,
            _ => Self::All,
        }
    }

    /// 校验矩阵行是否匹配当前分类（`All == Mcp + Search + Skills + Rules` 互斥完备）。
    pub fn matches_row(self, row: &MatrixRow) -> bool {
        match self {
            Self::All => true,
            Self::Mcp => row.capability == Capability::Mcp && !is_search_row(row),
            Self::Search => is_search_row(row),
            Self::Skills => row.capability == Capability::Skills,
            Self::Rules => false,
        }
    }

    /// 校验「全局指令（`AGENTS.md`）」是否匹配当前分类与搜索关键词。
    pub fn matches_global_rules(self, query: &str) -> bool {
        if !matches!(self, Self::All | Self::Rules) {
            return false;
        }
        let needle = query.trim().to_lowercase();
        needle.is_empty()
            || "global-rules".contains(&needle)
            || "agents.md".contains(&needle)
            || "全局指令".contains(&needle)
            || "全局规则".contains(&needle)
            || "规则".contains(&needle)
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

pub(super) fn filter_tool_row_indices(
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

/// 列出可供当前 Agent 选用的全部路由模型（保持路由器顺序，去重，跳过工作台自动维护的主备托管路由组）。
pub fn available_models_for_agent(model: &DesktopModel) -> Vec<String> {
    let mut models = Vec::new();
    let push_unique = |list: &mut Vec<String>, id: &str| {
        let trimmed = id.trim();
        if !trimmed.is_empty()
            && !DesktopModel::is_managed_agent_route_name(trimmed)
            && !list.iter().any(|existing| existing == trimmed)
        {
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
    for item in model.detailed_models() {
        push_unique(&mut models, &item.id);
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
    /// 归属主供应商 / 密钥池标识（远程节点模型形如 `"peer:<peer_id>"`）。
    pub provider_id: String,
    /// 供应商可读名称或远程节点名（用于关键词检索与提示）。
    pub provider_label: String,
    /// 若该模型来自远程节点（`<peer_id>/<model>`），记录单色展示用的远程节点名。
    pub remote_node: Option<String>,
    /// 真实测活 / 追踪首字延迟（毫秒，绝不臆造假延迟）。
    pub latency_ms: Option<u32>,
}

/// 模型选择器左侧供应商图标快筛轨条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPickerProviderItem {
    /// 供应商 / 密钥池标识（远程节点为 `"peer:<peer_id>"`）。
    pub id: String,
    /// 悬停展示名。
    pub label: String,
    /// 是否为远程节点（渲染单色服务器图标）。
    pub is_remote: bool,
}

pub(super) fn infer_provider_id_for_model(model: &DesktopModel, slug: &str) -> String {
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

/// 构建悬浮模型选择器全部候选模型（含供应商归属、远程节点标识与真实延迟）。
pub fn available_model_options(model: &DesktopModel) -> Vec<ModelPickerOption> {
    available_models_for_agent(model)
        .into_iter()
        .map(|slug| {
            let remote_node = model.remote_node_for_model(&slug);
            let (provider_id, provider_label) = match &remote_node {
                Some(peer_id) => (
                    format!("{REMOTE_PROVIDER_PREFIX}{peer_id}"),
                    peer_id.clone(),
                ),
                None => {
                    let pid = infer_provider_id_for_model(model, &slug);
                    let label = model.pool_label(&pid);
                    (pid, label)
                }
            };
            let latency_ms = model_picker_latency_ms(model, &slug, &provider_id);
            ModelPickerOption {
                slug,
                provider_id,
                provider_label,
                remote_node,
                latency_ms,
            }
        })
        .collect()
}

/// 派生悬浮模型选择器左侧 `42px` 供应商图标快筛轨列表（按密钥池顺序去重，附远程节点项）。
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
        let is_remote = id.starts_with(REMOTE_PROVIDER_PREFIX);
        let label = if let Some(peer_id) = id.strip_prefix(REMOTE_PROVIDER_PREFIX) {
            peer_id.to_string()
        } else {
            model.pool_label(id)
        };
        providers.push(ModelPickerProviderItem {
            id: id.to_string(),
            label,
            is_remote,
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

pub(super) fn active_pools_for_agent<'a>(
    model: &'a DesktopModel,
    agent: &DemoAgent,
) -> Vec<&'a PoolStatus> {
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

pub(super) fn agent_pool_health(model: &DesktopModel, agent: &DemoAgent) -> NodeStatus {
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

pub(super) fn build_updated_policy(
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

pub(super) fn short_rules_filename(path: &str) -> &str {
    path.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

/// 剥离远程节点前缀 `<peer_id>/` 仅保留简洁模型名（节点名由紧邻的单色服务器图标 + mono 节点名呈现）。
pub(super) fn strip_remote_node_prefix(slug: &str, remote_node: Option<&str>) -> String {
    if let Some(peer_id) = remote_node
        && let Some(rest) = slug.strip_prefix(&format!("{peer_id}/"))
        && !rest.trim().is_empty()
    {
        return rest.to_string();
    }
    slug.to_string()
}
