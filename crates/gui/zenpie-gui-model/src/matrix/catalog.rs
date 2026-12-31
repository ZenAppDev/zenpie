use std::sync::LazyLock;

use serde::Deserialize;
use zenpie_api::mcp_registry as mcp;

use crate::i18n::{HostKey, Locale, current_locale, host_t, host_text};

pub use super::skills_catalog::{
    SkillCatalogEntry, SkillDirectoryCard, SkillsCuratedCatalogMeta, default_curated_skill_hits,
    enrich_skill_hit, filter_and_group_skills,
};

pub(super) fn non_empty_or<'a>(s: &'a str, fb: &'a str) -> &'a str {
    let t = s.trim();
    if t.is_empty() { fb } else { t }
}

pub(super) fn filter_code(code: &str) -> Option<String> {
    let norm = code.trim().to_ascii_lowercase();
    (!norm.is_empty() && norm != "all").then_some(norm)
}

pub(super) fn search_tokens(q: &str) -> Vec<String> {
    q.split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect()
}

pub(super) fn has_all_tokens(hay: &str, tokens: &[String]) -> bool {
    tokens.is_empty() || tokens.iter().all(|t| hay.contains(t))
}

fn any_kw(hay: &str, kws: &[String]) -> bool {
    let hb = hay.as_bytes();
    kws.iter().any(|k| {
        if k.is_empty() {
            return false;
        }
        if k.is_ascii() {
            let kb = k.as_bytes();
            hb.len() >= kb.len() && hb.windows(kb.len()).any(|w| w.eq_ignore_ascii_case(kb))
        } else {
            hay.contains(&k.to_lowercase())
        }
    })
}

fn listing_hay(item: &mcp::Listing) -> String {
    format!(
        "{} {} {}",
        item.name.to_lowercase(),
        item.title.to_lowercase(),
        item.description.to_lowercase()
    )
}

fn is_safe_http_url(raw: &str) -> bool {
    let ok = (raw.starts_with("https://") && raw.len() > "https://a".len())
        || (raw.starts_with("http://") && raw.len() > "http://a".len());
    ok && !raw.chars().any(|c| c.is_control() || c.is_whitespace())
}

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
    host_t(HostKey::MatrixKeyless).into()
}
fn default_required_label() -> String {
    host_t(HostKey::MatrixKeyRequired).into()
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

static NEUTRAL_MCP_SOURCES_ZH: LazyLock<Vec<McpSourceMeta>> = LazyLock::new(|| {
    vec![McpSourceMeta {
        id: "all".into(),
        label: host_text(Locale::ZhCn, HostKey::MatrixAll).into(),
        badge_label: None,
        preview_hint: None,
        optional_key_pool: None,
        optional_key_label: None,
        attribution: None,
    }]
});
static NEUTRAL_MCP_SOURCES_EN: LazyLock<Vec<McpSourceMeta>> = LazyLock::new(|| {
    vec![McpSourceMeta {
        id: "all".into(),
        label: host_text(Locale::EnUs, HostKey::MatrixAll).into(),
        badge_label: None,
        preview_hint: None,
        optional_key_pool: None,
        optional_key_label: None,
        attribution: None,
    }]
});
static NEUTRAL_MCP_CATEGORIES_ZH: LazyLock<Vec<McpCategoryMeta>> = LazyLock::new(|| {
    vec![McpCategoryMeta {
        code: "all".into(),
        label: host_text(Locale::ZhCn, HostKey::MatrixAll).into(),
    }]
});
static NEUTRAL_MCP_CATEGORIES_EN: LazyLock<Vec<McpCategoryMeta>> = LazyLock::new(|| {
    vec![McpCategoryMeta {
        code: "all".into(),
        label: host_text(Locale::EnUs, HostKey::MatrixAll).into(),
    }]
});

fn neutral_mcp_sources() -> &'static [McpSourceMeta] {
    match current_locale() {
        Locale::ZhCn => NEUTRAL_MCP_SOURCES_ZH.as_slice(),
        Locale::EnUs => NEUTRAL_MCP_SOURCES_EN.as_slice(),
    }
}

fn neutral_mcp_categories() -> &'static [McpCategoryMeta] {
    match current_locale() {
        Locale::ZhCn => NEUTRAL_MCP_CATEGORIES_ZH.as_slice(),
        Locale::EnUs => NEUTRAL_MCP_CATEGORIES_EN.as_slice(),
    }
}

impl Default for McpCuratedCatalogMeta {
    fn default() -> Self {
        Self {
            schema_version: 1,
            sources: neutral_mcp_sources().to_vec(),
            categories: neutral_mcp_categories().to_vec(),
            category_rules: Default::default(),
            auth_badge_rules: Default::default(),
            entries: Vec::new(),
        }
    }
}

impl McpCuratedCatalogMeta {
    pub fn sources_or_default(&self) -> &[McpSourceMeta] {
        if self.sources.is_empty() {
            neutral_mcp_sources()
        } else {
            &self.sources
        }
    }
    pub fn categories_or_default(&self) -> &[McpCategoryMeta] {
        if self.categories.is_empty() {
            neutral_mcp_categories()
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
        let t = code.trim();
        if let Some(f) = self
            .categories_or_default()
            .iter()
            .find(|c| c.code.eq_ignore_ascii_case(t))
        {
            return &f.label;
        }
        if t.is_empty() || t.eq_ignore_ascii_case("all") {
            host_t(HostKey::MatrixGeneral)
        } else {
            t
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpAuthBadge {
    Keyless { optional_key_available: bool },
    RequiredKey,
}

fn lookup_curated<'a>(
    meta: &'a McpCuratedCatalogMeta,
    name: &str,
    host_or_title: &str,
) -> Option<&'a McpCuratedEntryMeta> {
    let (n, h) = (
        name.trim().to_ascii_lowercase(),
        host_or_title.trim().to_ascii_lowercase(),
    );
    meta.entries.iter().find(|e| {
        e.name.eq_ignore_ascii_case(&n)
            || (!e.host.is_empty() && !n.is_empty() && n.contains(&e.host.to_ascii_lowercase()))
            || (!h.is_empty()
                && (e.host.eq_ignore_ascii_case(&h) || e.title.eq_ignore_ascii_case(&h)))
    })
}

pub fn resolve_mcp_category(
    meta: &McpCuratedCatalogMeta,
    explicit: Option<&str>,
    listing: &mcp::Listing,
) -> String {
    if let Some(c) = explicit
        .and_then(filter_code)
        .filter(|c| meta.has_category(c))
    {
        return c;
    }
    if let Some(c) = lookup_curated(meta, &listing.name, &listing.title)
        .and_then(|e| e.category.as_deref())
        .and_then(filter_code)
    {
        return c;
    }
    let hay = listing_hay(listing);
    meta.category_rules
        .rules
        .iter()
        .find(|r| any_kw(&hay, &r.keywords))
        .map(|r| r.category.clone())
        .unwrap_or_else(|| non_empty_or(&meta.category_rules.default_category, "all").into())
}

pub fn resolve_mcp_auth_badge(
    meta: &McpCuratedCatalogMeta,
    explicit: Option<&[mcp::HeaderField]>,
    listing: &mcp::Listing,
) -> McpAuthBadge {
    if let Some(hs) = explicit {
        return if hs.iter().any(|h| h.required) {
            McpAuthBadge::RequiredKey
        } else {
            McpAuthBadge::Keyless {
                optional_key_available: !hs.is_empty(),
            }
        };
    }
    if let Some(k) = lookup_curated(meta, &listing.name, &listing.title) {
        return if k.required_key
            || k.auth_badge == "required_key"
            || k.oauth_supported
            || k.auth_mode.eq_ignore_ascii_case("oauth")
        {
            McpAuthBadge::RequiredKey
        } else {
            McpAuthBadge::Keyless {
                optional_key_available: k.optional_key_available,
            }
        };
    }
    let desc = listing.description.to_lowercase();
    if !any_kw(&desc, &meta.auth_badge_rules.keyless_hints)
        && any_kw(&desc, &meta.auth_badge_rules.required_hints)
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
    explicit: Option<&str>,
    server_name: &str,
    endpoint_host: &str,
    field: &mcp::HeaderField,
) -> Option<String> {
    fn ok(u: &str) -> Option<&str> {
        let t = u.trim();
        is_safe_http_url(t).then_some(t)
    }
    explicit
        .and_then(ok)
        .or_else(|| {
            let k = lookup_curated(meta, server_name, endpoint_host)?;
            k.headers
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case(&field.name))
                .and_then(|h| h.console_url.as_deref())
                .and_then(ok)
                .or_else(|| k.console_url.as_deref().and_then(ok))
        })
        .or_else(|| {
            field
                .description
                .split_whitespace()
                .find_map(|tok| ok(tok.trim_matches(['(', ')', '（', '）', ',', '，', ';', '。'])))
        })
        .map(str::to_string)
}

pub fn mcp_source_badge<'a>(
    meta: &'a McpCuratedCatalogMeta,
    source: Option<&'a str>,
) -> Option<&'a str> {
    let k = source?.trim();
    if k.is_empty() {
        return None;
    }
    meta.sources_or_default()
        .iter()
        .find(|s| s.id.eq_ignore_ascii_case(k))
        .map_or(Some(k), |s| s.badge_label.as_deref())
}

pub fn attribution_display_and_url(raw: &str) -> Option<(String, Option<String>)> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    let safe = !t.chars().any(|c| c.is_control() || c.is_whitespace());
    if safe && (t.starts_with("https://") || t.starts_with("http://")) {
        let host = t
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .split(['/', '?', '#'])
            .next()
            .filter(|h| !h.is_empty())
            .unwrap_or(t);
        return Some((host.into(), Some(t.into())));
    }
    let is_domain = safe
        && t.contains('.')
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '/' | '_'));
    Some((t.into(), is_domain.then(|| format!("https://{t}"))))
}

pub fn filter_mcp_listings(
    meta: &McpCuratedCatalogMeta,
    items: &[mcp::Listing],
    category_code: &str,
    query: &str,
) -> Vec<mcp::Listing> {
    let (cat, tokens) = (filter_code(category_code), search_tokens(query));
    items
        .iter()
        .filter(|i| {
            cat.as_deref()
                .is_none_or(|c| resolve_mcp_category(meta, None, i) == c)
                && (tokens.is_empty() || has_all_tokens(&listing_hay(i), &tokens))
        })
        .cloned()
        .collect()
}
