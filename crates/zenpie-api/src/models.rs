use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ModelWebSearchCapability, default_true};

/// Canonical reasoning effort ladder ordered from lowest to highest intensity.
pub const EFFORT_ORDER: &[&str] = &[
    "off", "none", "minimal", "low", "medium", "high", "xhigh", "max",
];

/// Whether `raw` is a valid canonical reasoning effort level (case-insensitive).
pub fn is_canonical_effort(raw: &str) -> bool {
    let norm = raw.trim().to_ascii_lowercase();
    EFFORT_ORDER.contains(&norm.as_str())
}

/// Rank of a canonical reasoning effort level in [`EFFORT_ORDER`] (lowercase exact match).
pub fn effort_rank(level: &str) -> Option<usize> {
    EFFORT_ORDER.iter().position(|&e| e == level)
}

/// Normalize, deduplicate, and sort a reasoning effort list according to [`EFFORT_ORDER`].
/// Strips empty values and `"default"` (which represents unset/provider default).
pub fn normalize_effort_list(raw: &[String]) -> Vec<String> {
    let mut canonical: Vec<(usize, String)> = Vec::new();
    let mut seen = BTreeSet::new();
    for item in raw {
        let norm = item.trim().to_ascii_lowercase();
        if norm.is_empty() || norm == "default" {
            continue;
        }
        if let Some(rank) = effort_rank(&norm)
            && seen.insert(norm.clone())
        {
            canonical.push((rank, norm));
        }
    }
    canonical.sort_by_key(|(rank, _)| *rank);
    canonical.into_iter().map(|(_, s)| s).collect()
}

/// Clamp `desired` effort onto the closest level supported in `supported`.
/// On ties, prefers the higher level (the user asked for at least that much thinking);
/// `off`/`none` are only picked for a request that is itself `off`/`none`.
pub fn clamp_effort(desired: &str, supported: &[String]) -> Option<String> {
    if supported.is_empty() {
        return None;
    }
    let norm = desired.trim().to_ascii_lowercase();
    if norm.is_empty() || norm == "default" {
        return None;
    }
    if let Some(matched) = supported
        .iter()
        .find(|s| s.trim().eq_ignore_ascii_case(&norm))
    {
        return Some(matched.trim().to_string());
    }
    if norm == "off"
        && let Some(matched) = supported
            .iter()
            .find(|s| s.trim().eq_ignore_ascii_case("none"))
    {
        return Some(matched.trim().to_string());
    }
    if norm == "none"
        && let Some(matched) = supported
            .iter()
            .find(|s| s.trim().eq_ignore_ascii_case("off"))
    {
        return Some(matched.trim().to_string());
    }
    let want_rank = effort_rank(&norm)?;
    let wants_off = matches!(norm.as_str(), "off" | "none");
    let mut best: Option<(usize, usize, &str)> = None;
    for candidate in supported {
        let trimmed = candidate.trim();
        let cand_lower = trimmed.to_ascii_lowercase();
        if !wants_off && matches!(cand_lower.as_str(), "off" | "none") {
            continue;
        }
        let Some(rank) = effort_rank(&cand_lower) else {
            continue;
        };
        let dist = want_rank.abs_diff(rank);
        match best {
            None => best = Some((dist, rank, trimmed)),
            Some((best_dist, best_rank, _))
                if dist < best_dist || (dist == best_dist && rank > best_rank) =>
            {
                best = Some((dist, rank, trimmed));
            }
            _ => {}
        }
    }
    best.map(|(_, _, s)| s.to_string())
}

/// 单个供应商配额查询状态（`GET /api/v1/providers/quota`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProviderQuotaStatus {
    /// 已成功拉取配额或余额快照。
    Ok,
    /// 尚未配置查询所需的 API Key、管理 Key 或 OAuth 凭据。
    Unconfigured,
    /// 该供应商不支持配额查询。
    #[default]
    Unsupported,
    /// 上游查询失败、凭据无效或超时（单供应商隔离，不影响其它条目）。
    Error,
}

/// 订阅 / 滚动配额周期窗口（如 5 小时、7 天、本月）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaWindow {
    /// 窗口名称。
    #[serde(default)]
    pub name: String,
    /// 已用量（未知时为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
    /// 总额度上限（未知时为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    /// 使用率百分比（`0.0..=100.0`，超限时可高于 100）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_percent: Option<f64>,
    /// 下次重置时间（ISO-8601）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    /// 周期内剩余可重置次数（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_resets: Option<u64>,
    /// 单窗口专属单位（可选；缺省时继承外层 `ProviderQuotaSnapshot.unit`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// 是否为附属次要窗口（如视频/图像独立配额，可选）。
    #[serde(default)]
    pub aside: bool,
}

/// 归一化后的供应商配额与余额快照（03-plugin-abi.md 的「槽位与跨插件调用」一节）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaSnapshot {
    /// 计费方案或 provider 标识（兼容 `plan` 与 `provider_id`）。
    #[serde(
        default,
        alias = "provider_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub plan: Option<String>,
    /// 展示名（如 `"ZenMux Builder Plan"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 订阅等级 / 套餐名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// 额度单位（如 `"Flows"`、`"Prompts"`、`"Tokens"`、`"Credits"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// 上游账户状态原值（如 `"healthy"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_status: Option<String>,
    /// 账户是否健康（省略时由界面按健康展示）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub healthy: Option<bool>,
    /// 账户或额度告警提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// 订阅到期时间（ISO-8601）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// 货币代码（如 `"usd"`、`"CNY"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// 数值余额（允许负值表示透支）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<f64>,
    /// 格式化余额展示文本（如 `"$12.3456"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    /// 充值余额（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_up: Option<f64>,
    /// 赠送余额（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bonus: Option<f64>,
    /// 订阅 / 滚动配额窗口列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<ProviderQuotaWindow>,
    /// 供应商返回的原始 JSON（无损保留额外扩展字段）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<Value>,
}

/// 单个供应商的配额查询条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaEntry {
    /// 插件 id（如 `"provider-zenmux"`）。
    pub plugin_id: String,
    /// provider id（如 `"zenmux-builder"`）。
    pub provider_id: String,
    /// 展示名称。
    #[serde(default)]
    pub label: String,
    /// 关联的 KeyPool 提示（使用独立管理池时用于界面引导；省略时默认同 `provider_id`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_pool: Option<String>,
    /// 查询状态。
    #[serde(default)]
    pub status: ProviderQuotaStatus,
    /// `status == Ok` 时的归一化快照。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<ProviderQuotaSnapshot>,
    /// `Unconfigured` / `Unsupported` / `Error` 时的已脱敏提示或错误说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 本次查询耗时（毫秒）。
    #[serde(default)]
    pub latency_ms: u64,
}

/// `GET /api/v1/providers/quota` 聚合响应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaResponse {
    /// 快照生成时间（Unix 秒）。
    #[serde(default)]
    pub fetched_at: u64,
    /// 各活跃 provider 的配额条目（按 `(plugin_id, provider_id)` 排序）。
    #[serde(default)]
    pub entries: Vec<ProviderQuotaEntry>,
}

/// 单个供应商模型目录拉取状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProviderModelFetchStatus {
    /// 最近一次拉取成功。
    #[default]
    Ok,
    /// 尚未配置任何凭据（自动刷新跳过）。
    Unconfigured,
    /// 插件不支持 `provider.models`。
    Unsupported,
    /// 最近一次拉取失败（保留旧缓存并标为 stale）。
    Error,
}

/// 归一化模型上下文与输出上限。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderModelLimit {
    /// 上下文窗口上限（token）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    /// 单次最大输出（token）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
}

fn default_selection_mode_all() -> String {
    "all".to_string()
}

/// 归一化后的单条供应商模型元数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelItem {
    /// 模型 ID（推理请求与路由主键）。
    pub id: String,
    /// 展示名（缺省回退为 `id`）。
    #[serde(default)]
    pub name: String,
    /// 归属方 / 厂商标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    /// 该模型支持的对外协议（`openai` / `anthropic` / `gemini`）。
    #[serde(default)]
    pub protocols: Vec<String>,
    /// 上下文与输出上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<ProviderModelLimit>,
    /// 能力描述（如推理、工具调用、多模态输入）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Value>,
    /// 推荐推理接口标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_api: Option<String>,
    /// 支持的推理接口列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_apis: Vec<String>,
    /// 该模型是否在当前供应商可见性规则下启用（默认 `true`）。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 有序的思考强度档位列表（按插件真源或推理模型协议兜底解析；非推理模型恒为空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    /// 插件或模型声明的默认思考强度（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    /// 模型原生联网搜索能力及厂商差异（由供应商插件或目录补全提供）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search: Option<ModelWebSearchCapability>,
}

impl Default for ProviderModelItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            owned_by: None,
            protocols: Vec::new(),
            limit: None,
            capabilities: None,
            preferred_api: None,
            supported_apis: Vec::new(),
            enabled: true,
            reasoning_efforts: Vec::new(),
            default_reasoning_effort: None,
            web_search: None,
        }
    }
}

impl ProviderModelItem {
    /// 归一化后的输出模态列表（如 `["text"]`、`["image"]`、`["video"]`），来源包括：
    /// `capabilities.output_modalities`、`capabilities.output` 与显式媒体 `supported_apis`/`protocols`。
    pub fn output_modalities(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut push = |raw: &str| {
            let norm = raw.trim().to_ascii_lowercase();
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        };
        if let Some(caps) = &self.capabilities {
            if let Some(arr) = caps.get("output_modalities").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        push(s);
                    }
                }
            }
            match caps.get("output") {
                Some(Value::Array(arr)) => {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            push(s);
                        }
                    }
                }
                Some(Value::Object(map)) => {
                    for (k, v) in map {
                        if v.as_bool() == Some(true) {
                            push(k);
                        }
                    }
                }
                _ => {}
            }
        }
        for api in self.supported_apis.iter().chain(self.protocols.iter()) {
            match api.trim().to_ascii_lowercase().as_str() {
                "images" | "image" => {
                    push("image");
                }
                "videos" | "video" => {
                    push("video");
                }
                _ => {}
            }
        }
        out
    }

    /// 模型是否声明支持指定输出模态（大小写不敏感，如 `"image"` / `"video"`）。
    pub fn supports_output_modality(&self, modality: &str) -> bool {
        let want = modality.trim().to_ascii_lowercase();
        !want.is_empty() && self.output_modalities().iter().any(|m| m == &want)
    }

    /// 模型是否支持任意媒体生成（纯媒体模型，或含 `"image"`/`"video"` 输出的多模态对话模型）。
    pub fn supports_media_generation(&self) -> bool {
        self.is_media_only_model()
            || self.supports_output_modality("image")
            || self.supports_output_modality("video")
    }

    /// 返回模型支持的媒体类型标签列表（从 `"image"`、`"video"` 中归一化提取）。
    pub fn media_kinds(&self) -> Vec<&'static str> {
        let mut kinds = Vec::new();
        for (kind, alias) in [("image", "images"), ("video", "videos")] {
            let match_tag = |s: &str| {
                let low = s.trim().to_ascii_lowercase();
                low == kind || low == alias || low.contains(kind)
            };
            if self.supports_output_modality(kind)
                || self.protocols.iter().any(|p| match_tag(p))
                || self.supported_apis.iter().any(|a| match_tag(a))
            {
                kinds.push(kind);
            }
        }
        kinds
    }

    /// 是否为非对话纯媒体模型（仅声明 `image`/`video` 输出且不含 `text`，或协议/接口全为 `images`/`videos`）。
    ///
    /// 这类模型应排除在自动对话路由生成之外，仅通过 `Slot::Tools`（如 `tools-media-gen`）反射的 MCP 工具调用。
    pub fn is_media_only_model(&self) -> bool {
        let mods = self.output_modalities();
        let has_media = mods.iter().any(|m| m == "image" || m == "video");
        let has_text = mods.iter().any(|m| m == "text");
        if has_media && !has_text {
            return true;
        }
        let is_media_tag = |s: &str| {
            matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "images" | "image" | "videos" | "video"
            )
        };
        if !self.protocols.is_empty() && self.protocols.iter().all(|p| is_media_tag(p)) {
            return true;
        }
        !self.supported_apis.is_empty() && self.supported_apis.iter().all(|a| is_media_tag(a))
    }
}

/// 单个 `(plugin_id, provider_id)` 的模型目录缓存条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelsEntry {
    /// 插件 id（如 `"provider-std"`、`"provider-minimax"`）。
    pub plugin_id: String,
    /// 供应商 id（如 `"openai"`、`"minimax-cn"`）。
    pub provider_id: String,
    /// 展示名称。
    #[serde(default)]
    pub label: String,
    /// 凭据所在的 KeyPool 名称。
    #[serde(default)]
    pub pool: String,
    /// 供应商默认协议集合。
    #[serde(default)]
    pub protocols: Vec<String>,
    /// 最近一次拉取状态。
    #[serde(default)]
    pub status: ProviderModelFetchStatus,
    /// 已发现的模型列表（上游失败时保留最近一次成功结果）。
    #[serde(default)]
    pub models: Vec<ProviderModelItem>,
    /// 最近一次成功拉取的 Unix 秒时间戳（`0` 表示从未成功）。
    #[serde(default)]
    pub fetched_at: u64,
    /// 缓存是否已过 Fresh TTL 或处于失败降级态。
    #[serde(default)]
    pub stale: bool,
    /// 最近一次脱敏后的错误提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 最近一次拉取耗时（毫秒）。
    #[serde(default)]
    pub latency_ms: u64,
    /// 本次刷新较上次新增的模型 ID。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    /// 本次刷新较上次下线的模型 ID。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// 当前模型选择模式（`"all"` | `"allowlist"`）。
    #[serde(default = "default_selection_mode_all")]
    pub selection_mode: String,
    /// 当前已启用的模型数量。
    #[serde(default)]
    pub enabled_count: usize,
    /// 用户为该供应商配置的优先上游协议（省略表示自动原生优先）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_protocol: Option<String>,
}

impl Default for ProviderModelsEntry {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            provider_id: String::new(),
            label: String::new(),
            pool: String::new(),
            protocols: Vec::new(),
            status: ProviderModelFetchStatus::default(),
            models: Vec::new(),
            fetched_at: 0,
            stale: false,
            error: None,
            latency_ms: 0,
            added: Vec::new(),
            removed: Vec::new(),
            selection_mode: default_selection_mode_all(),
            enabled_count: 0,
            preferred_protocol: None,
        }
    }
}

/// `PUT /api/v1/providers/models/selection` 请求体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProviderModelsSelectionRequest {
    /// 目标插件 ID（如 `"provider-zenmux"`）。
    pub plugin_id: String,
    /// 目标供应商 ID（如 `"zenmux-builder"`）。
    pub provider_id: String,
    /// 选择模式：`"all"`（默认全开，仅排除 `disabled`）或 `"allowlist"`（仅启用 `enabled`）。
    #[serde(default = "default_selection_mode_all")]
    pub mode: String,
    /// 显式启用的模型 ID（`allowlist` 模式下生效）。
    #[serde(default)]
    pub enabled: Vec<String>,
    /// 显式停用的模型 ID（`all` 模式下生效）。
    #[serde(default)]
    pub disabled: Vec<String>,
}

impl Default for UpdateProviderModelsSelectionRequest {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            provider_id: String::new(),
            mode: default_selection_mode_all(),
            enabled: Vec::new(),
            disabled: Vec::new(),
        }
    }
}

/// 模型归属供应商元信息（附加于 `/v1/models` 条目 `providers[]`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModelProviderOrigin {
    /// 所属插件 ID（如 `"provider-std"`）。
    pub plugin: String,
    /// 供应商 ID（如 `"anthropic"`）。
    pub provider: String,
    /// 人类可读展示名（如 `"Anthropic"`）。
    #[serde(default)]
    pub label: String,
}

/// `/v1/models` 响应单条模型的富结构视图（兼容标准 OpenAI 字段与 ZenPie 增量扩展字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct InferenceModelItem {
    /// 路由模型 ID。
    pub id: String,
    /// OpenAI 兼容归属标识。
    #[serde(default)]
    pub owned_by: String,
    /// 所属安全域。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    /// 所属环境标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// 该模型支持的规范协议列表（如 `["openai_chat", "anthropic"]` 或 `["embeddings"]`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    /// 是否经跨协议转换可达。
    #[serde(default)]
    pub translated: bool,
    /// 背后承接的供应商来源列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ModelProviderOrigin>,
    /// 支持的思考强度档位列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    /// 默认思考强度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    /// 已应用全局/按 Agent 上下文上限裁剪后的模型窗口与输出上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<ProviderModelLimit>,
}

/// 全局与按 Agent 模型策略 DTO（`GET/PUT /api/v1/models/policy`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModelPolicyDto {
    /// 全局最大上下文窗口上限（token，如 `524288`）；`None` 表示不限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_max_context_tokens: Option<u64>,
    /// 按 Agent 覆盖的最大上下文窗口上限（`agent_id -> tokens`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_agent_max_context_tokens: BTreeMap<String, u64>,
    /// 按 Agent 配置的默认思考强度（`agent_id -> effort`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_agent_reasoning_effort: BTreeMap<String, String>,
}

/// 归一化 Agent 策略键（去空白、ASCII 小写、将空白与下划线折叠为 `-`，并在保留非空主体前提下剥离首尾 `agent-` / `-agent` 词缀）。
pub fn canonical_agent_policy_key(raw: &str) -> String {
    let mut slug = String::with_capacity(raw.len());
    let mut prev_hyphen = true;
    for ch in raw.trim().chars() {
        if ch.is_whitespace() || ch == '_' || ch == '-' {
            if !prev_hyphen {
                slug.push('-');
                prev_hyphen = true;
            }
        } else {
            slug.push(ch.to_ascii_lowercase());
            prev_hyphen = false;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    let mut stem = slug.as_str();
    loop {
        if let Some(rest) = stem.strip_prefix("agent-")
            && !rest.is_empty()
        {
            stem = rest;
            continue;
        }
        if let Some(rest) = stem.strip_suffix("-agent")
            && !rest.is_empty()
        {
            stem = rest;
            continue;
        }
        break;
    }
    stem.to_string()
}

fn lookup_by_agent<'a, V>(map: &'a BTreeMap<String, V>, agent: Option<&str>) -> Option<&'a V> {
    let raw = agent.map(str::trim).filter(|s| !s.is_empty())?;
    if let Some(v) = map.get(raw) {
        return Some(v);
    }
    let target = canonical_agent_policy_key(raw);
    if target.is_empty() {
        return None;
    }
    if let Some(v) = map.get(&target) {
        return Some(v);
    }
    map.iter()
        .find(|(k, _)| canonical_agent_policy_key(k) == target)
        .map(|(_, v)| v)
}

impl ModelPolicyDto {
    /// 解析针对指定 Agent 的有效上下文窗口上限（Agent 级覆盖优先于全局上限）。
    pub fn effective_context_cap(&self, agent: Option<&str>) -> Option<u64> {
        if let Some(&cap) = lookup_by_agent(&self.per_agent_max_context_tokens, agent)
            && cap > 0
        {
            return Some(cap);
        }
        self.global_max_context_tokens.filter(|&v| v > 0)
    }

    /// 将上下文上限应用到模型原生上下文窗口：`min(native, cap)`（绝不放大更小的模型，也不凭空伪造上限）。
    pub fn cap_context(&self, agent: Option<&str>, native: Option<u64>) -> Option<u64> {
        let native = native?;
        match self.effective_context_cap(agent) {
            Some(cap) => Some(native.min(cap)),
            None => Some(native),
        }
    }

    /// 查询指定 Agent 配置的默认思考强度。
    pub fn reasoning_effort_for_agent(&self, agent: Option<&str>) -> Option<&str> {
        lookup_by_agent(&self.per_agent_reasoning_effort, agent)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

/// `GET /api/v1/providers/models` 与 `POST /api/v1/providers/models/refresh` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderModelsResponse {
    /// 自动刷新 Fresh TTL（秒）。
    #[serde(default)]
    pub ttl_secs: u64,
    /// 最近一次成功刷新时间（Unix 秒）。
    #[serde(default)]
    pub updated_at: u64,
    /// 各供应商模型目录条目。
    #[serde(default)]
    pub providers: Vec<ProviderModelsEntry>,
    /// 本次刷新增量写入 `router-core` 的新路由 ID。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes_added: Vec<String>,
}

/// `POST /api/v1/providers/models/refresh` 请求体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshProviderModelsRequest {
    /// 仅刷新指定插件；为空时覆盖全部活跃 `provider` 插件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// 仅刷新指定 provider；为空时覆盖匹配插件下的全部已配置 provider。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// 是否将新发现模型仅增量追加到 `router-core` 路由（默认 `true`，绝不改动已有路由）。
    #[serde(default = "default_true")]
    pub sync_routes: bool,
}

impl Default for RefreshProviderModelsRequest {
    fn default() -> Self {
        Self {
            plugin_id: None,
            provider_id: None,
            sync_routes: true,
        }
    }
}
