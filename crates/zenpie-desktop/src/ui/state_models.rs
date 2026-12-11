//! 模型页视图专属状态扩展（`DesktopModel` / `DesktopStore`）。
//!
//! 负责 OAuth 设备码登录流程、自定义 `provider-std` 上游实例 CRUD、密钥标签编辑与轮换、
//! 远程节点模型来源识别，以及 468px 低频「高级路由」抽屉状态；与 `state.rs` 主体解耦。

use std::collections::BTreeSet;

use serde_json::Value;
use zenpie_api::PoolKeyStatus;

use crate::orrery::math::NodeStatus;

mod model_keys;
mod model_providers;
mod store;
#[cfg(test)]
mod tests;

/// `provider-std` 自定义 OpenAI / Anthropic / Gemini 兼容上游实例元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderStdInstanceInfo {
    /// 实例唯一标识（同时作为默认 KeyPool 名，仅允许小写字母、数字与 `-`/`_`）。
    pub id: String,
    /// 界面展示名称。
    pub label: String,
    /// 上游协议（`"openai"` | `"anthropic"` | `"gemini"`）。
    pub protocol: String,
    /// 上游 API 基础地址（`https://...` 或 `http://...`）。
    pub base_url: String,
}

/// 保存自定义 `provider-std` 实例后的后端派发计划。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomProviderSavePlan {
    /// 规范化实例 ID。
    pub id: String,
    /// 展示名称。
    pub label: String,
    /// 规范化协议（`"openai"` | `"anthropic"` | `"gemini"`）。
    pub protocol: String,
    /// 上游 Base URL。
    pub base_url: String,
    /// 可选首把 API Key（非空时在创建实例后同步调用 `AddPoolKey` 加密入池）。
    pub initial_api_key: Option<String>,
}

/// 从 `provider-std` `default` 设置 JSON 中解析全部自定义实例。
pub fn parse_provider_std_instances(settings: &Value) -> Vec<ProviderStdInstanceInfo> {
    settings
        .get("instances")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let id = item.get("id")?.as_str()?.trim().to_ascii_lowercase();
                    if id.is_empty() {
                        return None;
                    }
                    let label = item
                        .get("label")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&id)
                        .to_string();
                    let protocol = normalize_std_protocol(
                        item.get("protocol")
                            .and_then(Value::as_str)
                            .unwrap_or("openai"),
                    )
                    .to_string();
                    let base_url = item
                        .get("base_url")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_string();
                    Some(ProviderStdInstanceInfo {
                        id,
                        label,
                        protocol,
                        base_url,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 规范化 `provider-std` 上游协议名称（仅允许 `openai` / `anthropic` / `gemini`）。
pub fn normalize_std_protocol(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" => "anthropic",
        "gemini" => "gemini",
        _ => "openai",
    }
}

/// 将 `provider-std` 协议名映射为规范推理协议标识。
fn canonical_protocol_for_std(protocol: &str) -> &'static str {
    match normalize_std_protocol(protocol) {
        "anthropic" => "anthropic",
        "gemini" => "gemini",
        _ => "openai_chat",
    }
}

/// 对密钥明文生成安全的脱敏摘要（绝不向视图或状态暴露明文）。
pub fn mask_pool_secret(secret: &str) -> String {
    let trimmed = secret.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        "••••".to_string()
    } else {
        let prefix: String = chars[..4].iter().collect();
        let suffix: String = chars[chars.len() - 4..].iter().collect();
        format!("{prefix}••••{suffix}")
    }
}

/// 判断给定鉴权方式标识是否属于 OAuth / 设备码 / 订阅登录流。
pub fn is_oauth_auth_method(method: &str) -> bool {
    let lower = method.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "api_key" || lower == "apikey" {
        return false;
    }
    lower.contains("oauth") || lower.contains("device") || lower == "subscription"
}

/// 识别远程节点暴露的模型（`<peer_id>/<model>`），返回 `Some((peer_id, model_name))`。
///
/// 仅在 `owned_by` 带 `peer:` 前缀或 `/` 前缀命中已知远程节点集合时判定为远程节点模型，
/// 避免把普通带命名空间的云厂商模型（如 `openai/gpt-5.4`）误标为远程节点。
pub fn split_remote_node_model<'a>(
    model_id: &'a str,
    known_peer_ids: &BTreeSet<String>,
    owned_by: Option<&str>,
) -> Option<(&'a str, &'a str)> {
    let trimmed = model_id.trim();
    let (prefix, rest) = trimmed.split_once('/')?;
    if prefix.is_empty() || rest.is_empty() {
        return None;
    }
    if let Some(owner) = owned_by.map(str::trim)
        && let Some(peer) = owner.strip_prefix("peer:")
        && peer.eq_ignore_ascii_case(prefix)
    {
        return Some((prefix, rest));
    }
    if known_peer_ids
        .iter()
        .any(|peer| peer.eq_ignore_ascii_case(prefix))
    {
        return Some((prefix, rest));
    }
    None
}

fn pool_key_health_node_status(key: &PoolKeyStatus) -> NodeStatus {
    let health = key.health.trim().to_ascii_lowercase();
    if matches!(
        health.as_str(),
        "error" | "invalid" | "auth_error" | "unauthorized" | "revoked"
    ) {
        return NodeStatus::Err;
    }
    if matches!(health.as_str(), "rate_limited" | "cooldown" | "degraded")
        || key.cooldown_secs.is_some_and(|s| s > 0)
    {
        return NodeStatus::Warn;
    }
    NodeStatus::Neutral
}
