//! WebSearch engine catalog, source drafts, validation, and URL host extraction for `mcp-hub`.

use serde_json::{Map, Value, json};

/// Built-in WebSearch engine catalog metadata (shared by `matrix.rs` and `key_sheet.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SearchKindSpec {
    pub(crate) kind: &'static str,
    pub(crate) display_name: &'static str,
    pub(crate) option_label: &'static str,
    pub(crate) default_base_url: &'static str,
    pub(crate) supports_extract: bool,
    pub(crate) allows_anonymous: bool,
    /// Whether users commonly add multiple independent instances of this engine (e.g. self-hosted SearXNG).
    pub(crate) multi_instance: bool,
}

/// Authoritative list of WebSearch engine kinds supported by the MCP Hub (`Slot::Mcp`).
pub(crate) const SEARCH_KIND_SPECS: [SearchKindSpec; 5] = [
    SearchKindSpec {
        kind: "anysearch",
        display_name: "AnySearch",
        option_label: "AnySearch（支持免密钥搜索与网页抓取）",
        default_base_url: "https://api.anysearch.com",
        supports_extract: true,
        allows_anonymous: true,
        multi_instance: false,
    },
    SearchKindSpec {
        kind: "tavily",
        display_name: "Tavily",
        option_label: "Tavily（支持搜索与网页抓取）",
        default_base_url: "https://api.tavily.com",
        supports_extract: true,
        allows_anonymous: false,
        multi_instance: false,
    },
    SearchKindSpec {
        kind: "exa",
        display_name: "Exa",
        option_label: "Exa（支持搜索与网页抓取）",
        default_base_url: "https://api.exa.ai",
        supports_extract: true,
        allows_anonymous: false,
        multi_instance: false,
    },
    SearchKindSpec {
        kind: "brave",
        display_name: "Brave Search",
        option_label: "Brave Search（仅搜索）",
        default_base_url: "https://api.search.brave.com",
        supports_extract: false,
        allows_anonymous: false,
        multi_instance: false,
    },
    SearchKindSpec {
        kind: "searxng",
        display_name: "SearXNG",
        option_label: "SearXNG（自建实例）",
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

/// Editable draft model for `mcp-hub` web search sources (`settings.search.sources[]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchSourceDraft {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) base_url: String,
    pub(crate) pool: Option<String>,
    pub(crate) enabled: bool,
    pub(crate) mix: Option<bool>,
}

impl SearchSourceDraft {
    pub(crate) fn supports_extract(&self) -> bool {
        search_kind_spec(&self.kind).is_some_and(|s| s.supports_extract)
    }

    pub(crate) fn allows_anonymous(&self) -> bool {
        search_kind_spec(&self.kind).is_some_and(|s| s.allows_anonymous)
    }

    pub(crate) fn effective_pool(&self) -> Option<&str> {
        self.pool
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }

    /// Key group identifier to display and bind keys against: preserves explicit `None` only for
    /// engines that support anonymous access (`anysearch` / `searxng`), falling back to `self.id`
    /// for key-required engines so cards never hide the Add Key action.
    pub(crate) fn required_or_effective_pool(&self) -> Option<&str> {
        self.effective_pool().or_else(|| {
            (!self.allows_anonymous())
                .then_some(self.id.trim())
                .filter(|s| !s.is_empty())
        })
    }
}

/// Default base URL for a built-in search source kind.
pub(crate) fn default_search_base_url(kind: &str) -> &'static str {
    search_kind_spec(kind).map_or("", |s| s.default_base_url)
}

/// Whether `kind` is already configured in `existing` (optionally ignoring `ignore_index` when editing).
pub(crate) fn is_search_kind_added(
    existing: &[SearchSourceDraft],
    kind: &str,
    ignore_index: Option<usize>,
) -> bool {
    existing.iter().enumerate().any(|(i, s)| {
        ignore_index != Some(i)
            && (s.kind.eq_ignore_ascii_case(kind) || s.id.eq_ignore_ascii_case(kind))
    })
}

/// Indices into [`SEARCH_KIND_SPECS`] that may be selected in Add (`edit_index = None`) or Edit mode.
///
/// Already-added single-instance cloud engines (`anysearch`, `tavily`, `exa`, `brave`) are excluded
/// in Add mode so users never see already-added engines presented as fresh defaults; multi-instance
/// engines (`searxng`) remain selectable with an auto-suffixed unique ID.
pub(crate) fn selectable_search_kinds(
    existing: &[SearchSourceDraft],
    edit_index: Option<usize>,
) -> Vec<usize> {
    let editing_kind = edit_index
        .and_then(|i| existing.get(i))
        .map(|s| s.kind.as_str());
    SEARCH_KIND_SPECS
        .iter()
        .enumerate()
        .filter_map(|(idx, spec)| {
            let is_current = editing_kind.is_some_and(|k| k.eq_ignore_ascii_case(spec.kind));
            if is_current
                || spec.multi_instance
                || !is_search_kind_added(existing, spec.kind, edit_index)
            {
                Some(idx)
            } else {
                None
            }
        })
        .collect()
}

/// Display names of single-instance built-in engines that are already present in `existing`.
pub(crate) fn already_added_single_instance_names(
    existing: &[SearchSourceDraft],
    ignore_index: Option<usize>,
) -> Vec<&'static str> {
    SEARCH_KIND_SPECS
        .iter()
        .filter(|spec| {
            !spec.multi_instance && is_search_kind_added(existing, spec.kind, ignore_index)
        })
        .map(|spec| spec.display_name)
        .collect()
}

/// Choose the initial `SEARCH_KIND_SPECS` index when opening the Add Search Source sheet.
///
/// Honors `preset_kind` only when it is selectable; otherwise picks the first unadded built-in
/// engine, falling back to `searxng` once all single-instance cloud engines are already added.
pub(crate) fn default_add_search_kind_index(
    existing: &[SearchSourceDraft],
    preset_kind: Option<&str>,
) -> usize {
    let selectable = selectable_search_kinds(existing, None);
    if let Some(pk) = preset_kind
        && let Some(idx) = SEARCH_KIND_SPECS
            .iter()
            .position(|s| s.kind.eq_ignore_ascii_case(pk))
        && selectable.contains(&idx)
    {
        return idx;
    }
    selectable
        .first()
        .copied()
        .unwrap_or(SEARCH_KIND_SPECS.len() - 1)
}

/// Generate a guaranteed non-colliding lowercase source ID (e.g. `tavily`, `searxng`, `searxng-2`).
pub(crate) fn next_unique_search_source_id(existing: &[SearchSourceDraft], kind: &str) -> String {
    let base = kind.trim().to_ascii_lowercase();
    let base = if base.is_empty() {
        "search".to_string()
    } else {
        base
    };
    if !existing.iter().any(|s| s.id.eq_ignore_ascii_case(&base)) {
        return base;
    }
    for n in 2usize..=999 {
        let candidate = format!("{base}-{n}");
        if !existing
            .iter()
            .any(|s| s.id.eq_ignore_ascii_case(&candidate))
        {
            return candidate;
        }
    }
    format!("{base}-custom")
}

/// Default key pool identifier for a newly selected search engine kind and ID.
pub(crate) fn default_search_pool_for(kind: &str, id: &str) -> String {
    if kind.eq_ignore_ascii_case("searxng") {
        String::new()
    } else {
        id.trim().to_string()
    }
}

/// Validate form inputs and build a normalized [`SearchSourceDraft`] for Add or Edit mode.
pub(crate) fn validate_and_build_search_source(
    existing: &[SearchSourceDraft],
    edit_index: Option<usize>,
    raw_kind: &str,
    raw_id: &str,
    raw_base_url: &str,
    raw_pool: &str,
    enabled: bool,
) -> Result<SearchSourceDraft, String> {
    let kind = raw_kind.trim().to_ascii_lowercase();
    let id = raw_id.trim().to_string();
    let base_url_trimmed = raw_base_url.trim().to_string();
    let pool_trimmed = raw_pool.trim().to_string();

    if id.is_empty() {
        return Err("搜索源标识不能为空".into());
    }
    if id.chars().any(char::is_whitespace) {
        return Err("搜索源标识不能包含空格".into());
    }
    if existing
        .iter()
        .enumerate()
        .any(|(i, s)| edit_index != Some(i) && s.id.eq_ignore_ascii_case(&id))
    {
        return Err(format!("搜索源标识「{id}」已存在，请更换唯一名称"));
    }

    if let Some(spec) = search_kind_spec(&kind)
        && !spec.multi_instance
        && is_search_kind_added(existing, spec.kind, edit_index)
    {
        return Err(format!(
            "内置引擎「{}」已添加，请在列表中直接编辑该引擎",
            spec.display_name
        ));
    }

    if kind == "searxng" && base_url_trimmed.is_empty() {
        return Err("SearXNG 必须填写自建实例地址".into());
    }

    let base_url = if base_url_trimmed.is_empty() {
        default_search_base_url(&kind).to_string()
    } else if let Some(rest) = base_url_trimmed
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .map(|_| &base_url_trimmed[8..])
    {
        format!("https://{rest}")
    } else if let Some(rest) = base_url_trimmed
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("http://"))
        .map(|_| &base_url_trimmed[7..])
    {
        format!("http://{rest}")
    } else {
        base_url_trimmed
    };
    if base_url.chars().any(char::is_whitespace) || host_from_url(&base_url).is_none() {
        return Err("接口地址必须以 http:// 或 https:// 开头并包含有效主机名".into());
    }

    let allows_anon = search_kind_spec(&kind).is_some_and(|s| s.allows_anonymous);
    let pool = if !pool_trimmed.is_empty() {
        Some(pool_trimmed)
    } else if allows_anon {
        None
    } else {
        Some(id.clone())
    };

    let mix = edit_index.and_then(|i| existing.get(i)).and_then(|s| s.mix);

    Ok(SearchSourceDraft {
        id,
        kind,
        base_url,
        pool,
        enabled,
        mix,
    })
}

/// Bind an optional initial API key when adding a non-SearXNG search source.
pub(crate) fn prepare_search_source_with_initial_key(
    mut draft: SearchSourceDraft,
    is_add: bool,
    raw_secret: Option<&str>,
) -> (SearchSourceDraft, Option<(String, String, String)>) {
    if !is_add || draft.kind.eq_ignore_ascii_case("searxng") {
        return (draft, None);
    }
    let Some(secret) = raw_secret.map(str::trim).filter(|s| !s.is_empty()) else {
        return (draft, None);
    };
    let pool = draft
        .required_or_effective_pool()
        .map(ToString::to_string)
        .unwrap_or_else(|| draft.id.clone());
    draft.pool = Some(pool.clone());
    let label = format!("{} 默认密钥", draft.id);
    (draft, Some((pool, label, secret.to_string())))
}

/// Parse web search source drafts from `mcp-hub` settings (preserving disabled entries).
pub(crate) fn search_sources_from_settings(settings: &Value) -> Vec<SearchSourceDraft> {
    settings
        .pointer("/search/sources")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let obj = match item {
                        Value::String(id) => json!({"id": id}),
                        Value::Object(_) => item.clone(),
                        _ => return None,
                    };
                    let id = obj.get("id")?.as_str()?.trim().to_string();
                    if id.is_empty() {
                        return None;
                    }
                    let kind = obj
                        .get("kind")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|k| !k.is_empty())
                        .unwrap_or(&id)
                        .to_ascii_lowercase();
                    let base_url = obj
                        .get("base_url")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|u| !u.is_empty())
                        .unwrap_or_else(|| default_search_base_url(&kind))
                        .to_string();
                    let pool = match obj.get("pool") {
                        Some(Value::Null) => None,
                        Some(Value::String(p)) => {
                            let p = p.trim();
                            (!p.is_empty()).then(|| p.to_string())
                        }
                        _ if kind == "searxng" => None,
                        _ => Some(id.clone()),
                    };
                    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    let mix = obj.get("mix").and_then(Value::as_bool);
                    Some(SearchSourceDraft {
                        id,
                        kind,
                        base_url,
                        pool,
                        enabled,
                        mix,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Write search source drafts back to `mcp-hub` settings, preserving `servers`, `assignments`, etc.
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
            if let Some(mix) = src.mix {
                obj.insert("mix".into(), json!(mix));
            }
            Value::Object(obj)
        })
        .collect();
    let search_obj = next
        .as_object_mut()
        .expect("object")
        .entry("search")
        .or_insert_with(|| json!({}));
    if !search_obj.is_object() {
        *search_obj = json!({});
    }
    search_obj["sources"] = Value::Array(arr);
    next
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

/// Extract lowercase hostname from an `http(s)://` URL for `granted_hosts` permission sync.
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
