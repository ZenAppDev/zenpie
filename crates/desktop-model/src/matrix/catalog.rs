use std::sync::LazyLock;

use serde::Deserialize;
use zenpie_api::mcp_registry as mcp;

pub use super::skills_catalog::{
    CuratedSkillMeta, SkillCatalogEntry, SkillDirectoryCard, SkillTopicMeta, SkillTopicRule,
    SkillTopicRules, SkillsCuratedCatalogMeta, default_curated_skill_hits, enrich_skill_hit,
    filter_and_group_skills,
};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct McpSourceMeta {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub badge_label: Option<String>,
    #[serde(default)]
    pub preview_hint: Option<String>,
    #[serde(default)]
    pub optional_key_pool: Option<String>,
    #[serde(default)]
    pub optional_key_label: Option<String>,
    #[serde(default)]
    pub attribution: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct McpCategoryMeta {
    pub code: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct McpCategoryRule {
    pub category: String,
    #[serde(default)]
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct McpCategoryRules {
    #[serde(default)]
    pub default_category: String,
    #[serde(default)]
    pub rules: Vec<McpCategoryRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct McpAuthBadgeRules {
    #[serde(default = "default_keyless_label")]
    pub keyless_label: String,
    #[serde(default = "default_required_label")]
    pub required_label: String,
    #[serde(default)]
    pub keyless_hints: Vec<String>,
    #[serde(default)]
    pub required_hints: Vec<String>,
}

fn default_keyless_label() -> String {
    "免密钥".to_string()
}

fn default_required_label() -> String {
    "需密钥".to_string()
}

impl Default for McpAuthBadgeRules {
    fn default() -> Self {
        Self {
            keyless_label: default_keyless_label(),
            required_label: default_required_label(),
            keyless_hints: Vec::new(),
            required_hints: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct McpCuratedHeaderMeta {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub bearer: bool,
    #[serde(default)]
    pub console_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct McpCuratedEntryMeta {
    pub name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub required_key: bool,
    #[serde(default)]
    pub optional_key_available: bool,
    #[serde(default)]
    pub oauth_supported: bool,
    #[serde(default)]
    pub auth_mode: String,
    #[serde(default)]
    pub auth_badge: String,
    #[serde(default)]
    pub auth_pill_label: String,
    #[serde(default)]
    pub console_url: Option<String>,
    #[serde(default)]
    pub headers: Vec<McpCuratedHeaderMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct McpCuratedCatalogMeta {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub sources: Vec<McpSourceMeta>,
    #[serde(default)]
    pub categories: Vec<McpCategoryMeta>,
    #[serde(default)]
    pub category_rules: McpCategoryRules,
    #[serde(default)]
    pub auth_badge_rules: McpAuthBadgeRules,
    #[serde(default)]
    pub entries: Vec<McpCuratedEntryMeta>,
}

static NEUTRAL_MCP_SOURCES: LazyLock<Vec<McpSourceMeta>> = LazyLock::new(|| {
    vec![McpSourceMeta {
        id: "all".to_string(),
        label: "全部".to_string(),
        badge_label: None,
        preview_hint: None,
        optional_key_pool: None,
        optional_key_label: None,
        attribution: None,
    }]
});

static NEUTRAL_MCP_CATEGORIES: LazyLock<Vec<McpCategoryMeta>> = LazyLock::new(|| {
    vec![McpCategoryMeta {
        code: "all".to_string(),
        label: "全部".to_string(),
    }]
});

impl Default for McpCuratedCatalogMeta {
    fn default() -> Self {
        Self {
            schema_version: 1,
            sources: NEUTRAL_MCP_SOURCES.clone(),
            categories: NEUTRAL_MCP_CATEGORIES.clone(),
            category_rules: McpCategoryRules::default(),
            auth_badge_rules: McpAuthBadgeRules::default(),
            entries: Vec::new(),
        }
    }
}

impl McpCuratedCatalogMeta {
    pub fn sources_or_default(&self) -> &[McpSourceMeta] {
        if self.sources.is_empty() {
            NEUTRAL_MCP_SOURCES.as_slice()
        } else {
            &self.sources
        }
    }

    pub fn categories_or_default(&self) -> &[McpCategoryMeta] {
        if self.categories.is_empty() {
            NEUTRAL_MCP_CATEGORIES.as_slice()
        } else {
            &self.categories
        }
    }

    pub fn find_source(&self, id: &str) -> &McpSourceMeta {
        let list = self.sources_or_default();
        list.iter()
            .find(|s| s.id.eq_ignore_ascii_case(id.trim()))
            .unwrap_or(&list[0])
    }

    pub fn has_category(&self, code: &str) -> bool {
        self.categories_or_default()
            .iter()
            .any(|c| c.code.eq_ignore_ascii_case(code.trim()))
    }

    pub fn category_label<'a>(&'a self, code: &'a str) -> &'a str {
        let trimmed = code.trim();
        if let Some(found) = self
            .categories_or_default()
            .iter()
            .find(|c| c.code.eq_ignore_ascii_case(trimmed))
        {
            return &found.label;
        }
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") {
            "通用"
        } else {
            trimmed
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpAuthBadge {
    Keyless { optional_key_available: bool },

    RequiredKey,
}

impl McpAuthBadge {
    pub fn pill_label(self, rules: &McpAuthBadgeRules) -> &str {
        match self {
            Self::Keyless { .. } => {
                let s = rules.keyless_label.trim();
                if s.is_empty() { "免密钥" } else { s }
            }
            Self::RequiredKey => {
                let s = rules.required_label.trim();
                if s.is_empty() { "需密钥" } else { s }
            }
        }
    }

    pub const fn requires_secret(self) -> bool {
        matches!(self, Self::RequiredKey)
    }
}

fn lookup_curated_entry<'a>(
    meta: &'a McpCuratedCatalogMeta,
    name: &str,
    host_or_title: &str,
) -> Option<&'a McpCuratedEntryMeta> {
    let n = name.trim().to_ascii_lowercase();
    let h = host_or_title.trim().to_ascii_lowercase();
    meta.entries.iter().find(|e| {
        e.name.eq_ignore_ascii_case(&n)
            || (!e.host.is_empty() && !n.is_empty() && n.contains(&e.host.to_ascii_lowercase()))
            || (!h.is_empty()
                && (e.host.eq_ignore_ascii_case(&h) || e.title.eq_ignore_ascii_case(&h)))
    })
}

pub fn resolve_mcp_category(
    meta: &McpCuratedCatalogMeta,
    explicit_category: Option<&str>,
    listing: &mcp::Listing,
) -> String {
    if let Some(code) = explicit_category
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "all")
        && meta.has_category(&code)
    {
        return code;
    }
    if let Some(known) = lookup_curated_entry(meta, &listing.name, &listing.title)
        && let Some(cat) = known
            .category
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty() && s != "all")
    {
        return cat;
    }
    let hay = format!(
        "{} {} {}",
        listing.name.to_lowercase(),
        listing.title.to_lowercase(),
        listing.description.to_lowercase()
    );
    for rule in &meta.category_rules.rules {
        if rule
            .keywords
            .iter()
            .any(|k| !k.is_empty() && hay.contains(&k.to_ascii_lowercase()))
        {
            return rule.category.clone();
        }
    }
    let fallback = meta.category_rules.default_category.trim();
    if fallback.is_empty() {
        "all".to_string()
    } else {
        fallback.to_string()
    }
}

pub fn resolve_mcp_auth_badge(
    meta: &McpCuratedCatalogMeta,
    explicit_headers: Option<&[mcp::HeaderField]>,
    listing: &mcp::Listing,
) -> McpAuthBadge {
    if let Some(headers) = explicit_headers {
        if headers.iter().any(|h| h.required) {
            return McpAuthBadge::RequiredKey;
        }
        return McpAuthBadge::Keyless {
            optional_key_available: !headers.is_empty(),
        };
    }
    if let Some(known) = lookup_curated_entry(meta, &listing.name, &listing.title) {
        return if known.required_key
            || known.auth_badge == "required_key"
            || known.oauth_supported
            || known.auth_mode.eq_ignore_ascii_case("oauth")
        {
            McpAuthBadge::RequiredKey
        } else {
            McpAuthBadge::Keyless {
                optional_key_available: known.optional_key_available,
            }
        };
    }
    let desc = listing.description.to_lowercase();
    if meta
        .auth_badge_rules
        .keyless_hints
        .iter()
        .any(|k| !k.is_empty() && desc.contains(&k.to_ascii_lowercase()))
    {
        McpAuthBadge::Keyless {
            optional_key_available: false,
        }
    } else if meta
        .auth_badge_rules
        .required_hints
        .iter()
        .any(|k| !k.is_empty() && desc.contains(&k.to_ascii_lowercase()))
    {
        McpAuthBadge::RequiredKey
    } else {
        McpAuthBadge::Keyless {
            optional_key_available: false,
        }
    }
}

pub fn resolve_header_console_url(
    meta: &McpCuratedCatalogMeta,
    explicit_console_url: Option<&str>,
    server_name: &str,
    endpoint_host: &str,
    field: &mcp::HeaderField,
) -> Option<String> {
    if let Some(raw) = explicit_console_url.map(str::trim)
        && is_safe_http_url(raw)
    {
        return Some(raw.to_string());
    }
    if let Some(known) = lookup_curated_entry(meta, server_name, endpoint_host) {
        if let Some(hdr_url) = known
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(&field.name))
            .and_then(|h| h.console_url.as_deref())
            .map(str::trim)
            .filter(|u| is_safe_http_url(u))
        {
            return Some(hdr_url.to_string());
        }
        if let Some(entry_url) = known
            .console_url
            .as_deref()
            .map(str::trim)
            .filter(|u| is_safe_http_url(u))
        {
            return Some(entry_url.to_string());
        }
    }
    for token in field.description.split_whitespace() {
        let trimmed = token.trim_matches(['(', ')', '（', '）', ',', '，', ';', '。']);
        if is_safe_http_url(trimmed) {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn is_safe_http_url(raw: &str) -> bool {
    let valid_scheme = (raw.starts_with("https://") && raw.len() > "https://a".len())
        || (raw.starts_with("http://") && raw.len() > "http://a".len());
    valid_scheme && !raw.chars().any(|c| c.is_control() || c.is_whitespace())
}

pub fn mcp_source_badge<'a>(
    meta: &'a McpCuratedCatalogMeta,
    source: Option<&'a str>,
) -> Option<&'a str> {
    let key = source?.trim();
    if key.is_empty() {
        return None;
    }
    if let Some(found) = meta
        .sources_or_default()
        .iter()
        .find(|s| s.id.eq_ignore_ascii_case(key))
    {
        return found.badge_label.as_deref();
    }
    Some(key)
}

pub fn attribution_display_and_url(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let has_unsafe_chars = trimmed.chars().any(|c| c.is_control() || c.is_whitespace());
    if !has_unsafe_chars && (trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        let host = trimmed
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .split(['/', '?', '#'])
            .next()
            .filter(|h| !h.is_empty())
            .unwrap_or(trimmed);
        return Some((host.to_string(), Some(trimmed.to_string())));
    }
    let looks_like_domain = !has_unsafe_chars
        && trimmed.contains('.')
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '/' | '_'));
    if looks_like_domain {
        return Some((trimmed.to_string(), Some(format!("https://{trimmed}"))));
    }
    Some((trimmed.to_string(), None))
}

pub fn filter_mcp_listings(
    meta: &McpCuratedCatalogMeta,
    items: &[mcp::Listing],
    category_code: &str,
    local_filter_query: &str,
) -> Vec<mcp::Listing> {
    let cat_norm = category_code.trim().to_ascii_lowercase();
    let filter_by_cat = !cat_norm.is_empty() && cat_norm != "all";
    let tokens: Vec<String> = local_filter_query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();
    items
        .iter()
        .filter(|item| {
            if filter_by_cat && resolve_mcp_category(meta, None, item) != cat_norm {
                return false;
            }
            if tokens.is_empty() {
                return true;
            }
            let hay = format!(
                "{} {} {}",
                item.name.to_lowercase(),
                item.title.to_lowercase(),
                item.description.to_lowercase()
            );
            tokens.iter().all(|t| hay.contains(t))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sample_mcp_meta() -> McpCuratedCatalogMeta {
        zenpie_x::json::from_value(json!({
            "schema_version": 1,
            "sources": [
                {"id": "all", "label": "全部", "badge_label": null, "preview_hint": null},
                {"id": "curated", "label": "官方精选", "badge_label": "官方精选", "preview_hint": "curated"},
                {"id": "glama", "label": "Glama", "badge_label": "Glama", "preview_hint": "glama", "optional_key_pool": "registry-glama", "optional_key_label": "Glama 目录搜索密钥"}
            ],
            "categories": [
                {"code": "all", "label": "全部"},
                {"code": "dev", "label": "代码与 Git"},
                {"code": "docs", "label": "文档检索"}
            ],
            "category_rules": {
                "default_category": "dev",
                "rules": [{"category": "docs", "keywords": ["docs", "cloudflare"]}]
            },
            "auth_badge_rules": {
                "keyless_label": "免密钥",
                "required_label": "需密钥",
                "keyless_hints": ["免密钥"],
                "required_hints": ["必填", "api key"]
            },
            "entries": [{
                "name": "io.github.github/github-mcp-server",
                "title": "GitHub",
                "category": "dev",
                "host": "api.githubcopilot.com",
                "required_key": true,
                "optional_key_available": false,
                "auth_badge": "required_key",
                "auth_pill_label": "需密钥",
                "console_url": "https://github.com/settings/personal-access-tokens",
                "headers": [{
                    "name": "authorization",
                    "required": true,
                    "bearer": true,
                    "console_url": "https://github.com/settings/personal-access-tokens"
                }]
            }]
        }))
        .expect("sample mcp meta")
    }

    #[test]
    fn mcp_category_and_console_url_consume_dynamic_curated_metadata() {
        let neutral = McpCuratedCatalogMeta::default();
        assert_eq!(neutral.sources_or_default().len(), 1);
        assert_eq!(neutral.categories_or_default().len(), 1);
        assert!(neutral.entries.is_empty());

        let meta = sample_mcp_meta();
        let gh = mcp::Listing {
            name: "io.github.github/github-mcp-server".into(),
            version: "curated".into(),
            title: "GitHub".into(),
            description: "GitHub 远程 MCP".into(),
            streamable_http: true,
            source: Some("curated".into()),
            attribution: None,
            canonical_slug: None,
        };
        assert_eq!(resolve_mcp_category(&meta, Some("dev"), &gh), "dev");
        assert_eq!(resolve_mcp_category(&meta, None, &gh), "dev");
        assert_eq!(
            resolve_mcp_auth_badge(&meta, None, &gh),
            McpAuthBadge::RequiredKey
        );
        assert_eq!(
            McpAuthBadge::RequiredKey.pill_label(&meta.auth_badge_rules),
            "需密钥"
        );
        assert_eq!(
            mcp_source_badge(&meta, gh.source.as_deref()),
            Some("官方精选")
        );

        let cf = mcp::Listing {
            name: "com.cloudflare.mcp/mcp".into(),
            version: "curated".into(),
            title: "Cloudflare Docs".into(),
            description: "文档远程 MCP（免密钥）".into(),
            streamable_http: true,
            source: Some("curated".into()),
            attribution: None,
            canonical_slug: None,
        };
        assert_eq!(resolve_mcp_category(&meta, None, &cf), "docs");
        let cf_badge = resolve_mcp_auth_badge(&meta, None, &cf);
        assert!(!cf_badge.requires_secret());
        assert_eq!(cf_badge.pill_label(&meta.auth_badge_rules), "免密钥");

        let hdr = mcp::HeaderField {
            name: "authorization".into(),
            description: "Token".into(),
            required: true,
            bearer: true,
        };
        assert_eq!(
            resolve_header_console_url(
                &meta,
                Some("https://custom.example.com/tokens"),
                &gh.name,
                "api.githubcopilot.com",
                &hdr
            )
            .as_deref(),
            Some("https://custom.example.com/tokens")
        );
        assert_eq!(
            resolve_header_console_url(
                &meta,
                Some("http://mcp.internal.corp/tokens"),
                &gh.name,
                "mcp.internal.corp",
                &hdr
            )
            .as_deref(),
            Some("http://mcp.internal.corp/tokens")
        );
        assert_eq!(
            resolve_header_console_url(&meta, None, &gh.name, "api.githubcopilot.com", &hdr)
                .as_deref(),
            Some("https://github.com/settings/personal-access-tokens")
        );

        let docs_only = filter_mcp_listings(&meta, &[gh, cf], "docs", "");
        assert_eq!(docs_only.len(), 1);
        assert_eq!(docs_only[0].title, "Cloudflare Docs");
    }
}
