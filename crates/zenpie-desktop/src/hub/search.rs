use crate::client::AdminClient;
use serde_json::{Map, Value, json};
use zenpie_api::{SearchConfigDto, SearchSourceDto};

/// Built-in WebSearch engine catalog metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SearchKindSpec {
    pub(crate) kind: &'static str,
    pub(crate) display_name: &'static str,
    pub(crate) default_base_url: &'static str,
    pub(crate) supports_extract: bool,
    pub(crate) allows_anonymous: bool,
    /// Whether users commonly add multiple independent instances of this engine (e.g. self-hosted SearXNG).
    pub(crate) multi_instance: bool,
}

/// Authoritative list of WebSearch engine kinds supported by built-in `mcp-hub`.
pub(crate) const SEARCH_KIND_SPECS: [SearchKindSpec; 5] = [
    SearchKindSpec {
        kind: "anysearch",
        display_name: "AnySearch",
        default_base_url: "https://api.anysearch.com",
        supports_extract: true,
        allows_anonymous: true,
        multi_instance: false,
    },
    SearchKindSpec {
        kind: "tavily",
        display_name: "Tavily",
        default_base_url: "https://api.tavily.com",
        supports_extract: true,
        allows_anonymous: false,
        multi_instance: false,
    },
    SearchKindSpec {
        kind: "exa",
        display_name: "Exa",
        default_base_url: "https://api.exa.ai",
        supports_extract: true,
        allows_anonymous: false,
        multi_instance: false,
    },
    SearchKindSpec {
        kind: "brave",
        display_name: "Brave Search",
        default_base_url: "https://api.search.brave.com",
        supports_extract: false,
        allows_anonymous: false,
        multi_instance: false,
    },
    SearchKindSpec {
        kind: "searxng",
        display_name: "SearXNG",
        default_base_url: "",
        supports_extract: false,
        allows_anonymous: true,
        multi_instance: true,
    },
];

pub(crate) fn search_kind_spec(kind: &str) -> Option<&'static SearchKindSpec> {
    SEARCH_KIND_SPECS
        .iter()
        .find(|spec| spec.kind.eq_ignore_ascii_case(kind.trim()))
}

/// `mcp-hub` 联网搜索源的可编辑草稿模型（映射至 `settings.search.sources[]`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchSourceDraft {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) base_url: String,
    pub(crate) pool: Option<String>,
    pub(crate) enabled: bool,
}

impl SearchSourceDraft {
    pub(crate) fn allows_anonymous(&self) -> bool {
        search_kind_spec(&self.kind).is_some_and(|s| s.allows_anonymous)
    }

    pub(crate) fn effective_pool(&self) -> Option<&str> {
        self.pool
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }

    /// KeyPool name to display & bind keys against: preserves explicit `None` only for engines that
    /// support anonymous access (`anysearch` / `searxng`), falling back to `self.id` for key-required
    /// engines so cards never falsely report anonymous mode or hide the Add Key action.
    pub(crate) fn required_or_effective_pool(&self) -> Option<&str> {
        self.effective_pool().or_else(|| {
            (!self.allows_anonymous())
                .then_some(self.id.trim())
                .filter(|s| !s.is_empty())
        })
    }
}

/// 默认联网搜索源基础地址。
pub(crate) fn default_search_base_url(kind: &str) -> &'static str {
    search_kind_spec(kind).map_or("", |s| s.default_base_url)
}

/// Default KeyPool name for a newly selected search engine kind & ID.
pub(crate) fn default_search_pool_for(kind: &str, id: &str) -> String {
    if kind.eq_ignore_ascii_case("searxng") {
        String::new()
    } else {
        id.trim().to_string()
    }
}

/// 从 `tools-web-search` 插件设置读出搜索源：顶层 `sources` 优先，兼容旧的 `search.sources`。
pub(crate) fn search_config_from_settings(settings: &Value) -> SearchConfigDto {
    SearchConfigDto {
        sources: settings
            .get("sources")
            .or_else(|| settings.pointer("/search/sources"))
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
    }
}

/// 将搜索源草稿写进 `tools-web-search` 插件设置顶层 `sources`，保留其它字段并去掉旧的 `search` 嵌套。
pub(crate) fn apply_search_sources_to_settings(
    settings: &Value,
    sources: &[SearchSourceDraft],
) -> Value {
    let mut next = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let arr: Vec<Value> = sources
        .iter()
        .map(|src| {
            let mut obj = Map::new();
            obj.insert("id".into(), json!(src.id.trim()));
            obj.insert("kind".into(), json!(src.kind.trim()));
            let base = src.base_url.trim();
            if !base.is_empty() && base != default_search_base_url(&src.kind) {
                obj.insert("base_url".into(), json!(base));
            }
            match src.effective_pool() {
                Some(p) => {
                    obj.insert("pool".into(), json!(p));
                }
                None => {
                    obj.insert("pool".into(), Value::Null);
                }
            }
            if !src.enabled {
                obj.insert("enabled".into(), json!(false));
            }
            Value::Object(obj)
        })
        .collect();
    if let Some(obj) = next.as_object_mut() {
        obj.remove("search");
        obj.insert("sources".into(), Value::Array(arr));
    }
    next
}

/// Convert [`SearchSourceDraft`] entries to the built-in MCP Hub [`SearchConfigDto`].
pub(crate) fn search_sources_to_dto(sources: &[SearchSourceDraft]) -> SearchConfigDto {
    SearchConfigDto {
        sources: sources
            .iter()
            .filter(|src| !src.id.trim().is_empty())
            .map(|src| {
                let kind = src.kind.trim().to_ascii_lowercase();
                let base = src.base_url.trim();
                let base_url = (!base.is_empty() && base != default_search_base_url(&kind))
                    .then(|| base.to_string());
                SearchSourceDto {
                    id: src.id.trim().to_string(),
                    kind,
                    base_url,
                    pool: src.effective_pool().map(ToString::to_string),
                    enabled: src.enabled,
                }
            })
            .collect(),
    }
}

/// Extract custom (non-default) search source hostnames requiring runtime `granted_hosts` approval.
pub(crate) fn custom_search_hosts(sources: &[SearchSourceDraft]) -> Vec<String> {
    let mut hosts = Vec::new();
    for src in sources {
        let base = src.base_url.trim();
        if !base.is_empty()
            && base != default_search_base_url(&src.kind)
            && let Some(host) = host_from_url(base)
            && !hosts.iter().any(|h: &String| h.eq_ignore_ascii_case(&host))
        {
            hosts.push(host);
        }
    }
    hosts
}

/// Extract custom (non-default) hostnames from a [`SearchConfigDto`] for `granted_hosts` approval.
pub(crate) fn custom_search_dto_hosts(cfg: &SearchConfigDto) -> Vec<String> {
    let mut hosts = Vec::new();
    for src in &cfg.sources {
        let Some(base) = src.base_url.as_deref().map(str::trim) else {
            continue;
        };
        let kind = if src.kind.trim().is_empty() {
            src.id.trim().to_ascii_lowercase()
        } else {
            src.kind.trim().to_ascii_lowercase()
        };
        if !base.is_empty()
            && base != default_search_base_url(&kind)
            && let Some(host) = host_from_url(base)
            && !hosts.iter().any(|h: &String| h.eq_ignore_ascii_case(&host))
        {
            hosts.push(host);
        }
    }
    hosts
}

/// 从 URL 提取小写主机名（供自动更新 `granted_hosts` 白名单）。
pub(crate) fn host_from_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let host = if let Some(v6) = host_port.strip_prefix('[') {
        v6.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    let host = host.trim().to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// 向 `provider-std` `default` 设置新增或更新自定义上游实例，返回 `(新设置, 需授权的主机名)`。
pub(crate) fn upsert_provider_std_instance(
    settings: &Value,
    id: &str,
    label: &str,
    protocol: &str,
    base_url: &str,
) -> Result<(Value, Option<String>), String> {
    let id = id.trim().to_ascii_lowercase();
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("实例 ID 不能为空且仅允许小写字母、数字与 `-` / `_`".into());
    }
    let base_url = base_url.trim();
    let host = host_from_url(base_url)
        .ok_or_else(|| "Base URL 必须以 https:// 或 http:// 开头".to_string())?;
    let label = if label.trim().is_empty() {
        id.clone()
    } else {
        label.trim().to_string()
    };
    let protocol = match protocol.trim().to_ascii_lowercase().as_str() {
        "anthropic" => "anthropic",
        "gemini" => "gemini",
        _ => "openai",
    };

    let mut next = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let entry = json!({
        "id": id,
        "label": label,
        "protocol": protocol,
        "base_url": base_url,
    });
    let instances = next
        .as_object_mut()
        .expect("object")
        .entry("instances")
        .or_insert_with(|| json!([]));
    if !instances.is_array() {
        *instances = json!([]);
    }
    if let Some(arr) = instances.as_array_mut() {
        if let Some(slot) = arr
            .iter_mut()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(id.as_str()))
        {
            *slot = entry;
        } else {
            arr.push(entry);
        }
    }
    Ok((next, Some(host)))
}

/// 从 `provider-std` `default` 设置移除一个自定义实例。
pub(crate) fn remove_provider_std_instance(settings: &Value, id: &str) -> Value {
    let mut next = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    if let Some(arr) = next.get_mut("instances").and_then(Value::as_array_mut) {
        arr.retain(|item| item.get("id").and_then(Value::as_str) != Some(id));
    }
    next
}

pub(crate) async fn ensure_hosts_granted(
    admin: &AdminClient,
    plugin_id: &str,
    new_hosts: &[String],
) -> Result<(), String> {
    if new_hosts.is_empty() {
        return Ok(());
    }
    let mut hosts = admin.granted_hosts(plugin_id).await.unwrap_or_default();
    let mut changed = false;
    for h in new_hosts {
        if !hosts
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(h))
        {
            hosts.push(h.clone());
            changed = true;
        }
    }
    if changed {
        admin
            .put_granted_hosts(plugin_id, &hosts)
            .await
            .map_err(|e| format!("授予出站域名白名单失败：{e}"))?;
    }
    Ok(())
}
