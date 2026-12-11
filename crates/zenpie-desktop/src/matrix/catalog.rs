//! MCP 服务「发现黄页」纯数据分类、来源署名与密钥官网引导链接解析。

use zenpie_api::mcp_registry as mcp;

pub use super::skills_catalog::{
    SkillCatalogEntry, SkillDirectoryCard, SkillTopic, default_curated_skill_hits,
    enrich_skill_hit, filter_and_group_skills,
};

/// MCP 在线目录来源筛选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpRegistrySource {
    /// 全部来源合并去重。
    #[default]
    All,
    /// 官方精选目录（`catalogs/mcp-curated.json`）。
    Curated,
    /// Official MCP Registry。
    Official,
    /// Glama MCP 目录。
    Glama,
    /// Smithery 目录。
    Smithery,
}

impl McpRegistrySource {
    /// 全部 5 个来源筛选项。
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Curated,
        Self::Official,
        Self::Glama,
        Self::Smithery,
    ];

    /// 平实中文按钮名称。
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Curated => "官方精选",
            Self::Official => "Official Registry",
            Self::Glama => "Glama",
            Self::Smithery => "Smithery",
        }
    }

    /// 传给 `mcp-hub` 的 `source` 参数值。
    pub const fn api_value(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Curated => "curated",
            Self::Official => "official",
            Self::Glama => "glama",
            Self::Smithery => "smithery",
        }
    }

    /// 预览请求的来源提示。
    pub fn preview_hint(self) -> Option<String> {
        (!matches!(self, Self::All)).then(|| self.api_value().to_string())
    }

    /// 如为需要可选目录 API 密钥的第三方目录，返回 `(密钥标识, 展示名)`。
    pub const fn optional_registry_key_pool(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Glama => Some(("registry-glama", "Glama 目录搜索密钥")),
            Self::Smithery => Some(("registry-smithery", "Smithery 目录搜索密钥")),
            _ => None,
        }
    }
}

/// MCP 黄页 7 个分类标签（消费 `#65` `"category"` 字段并为外部目录提供智能归类）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpCategory {
    /// 全部分类。
    #[default]
    All,
    /// 代码与 Git（`"dev"`）。
    Dev,
    /// 文档检索（`"docs"`）。
    Docs,
    /// 数据库与云（`"data"`）。
    Data,
    /// 设计与协作（`"design"`）。
    Design,
    /// 搜索与网页（`"search"`）。
    Search,
    /// 运维监控（`"ops"`）。
    Ops,
}

impl McpCategory {
    /// 固定顺序的全部 7 个分类。
    pub const ALL: [Self; 7] = [
        Self::All,
        Self::Dev,
        Self::Docs,
        Self::Data,
        Self::Design,
        Self::Search,
        Self::Ops,
    ];

    /// 界面展示名称。
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Dev => "代码与 Git",
            Self::Docs => "文档检索",
            Self::Data => "数据库与云",
            Self::Design => "设计与协作",
            Self::Search => "搜索与网页",
            Self::Ops => "运维监控",
        }
    }

    /// 与 `#65` `catalogs/mcp-curated.json` 对齐的分类代码。
    pub const fn code(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Dev => "dev",
            Self::Docs => "docs",
            Self::Data => "data",
            Self::Design => "design",
            Self::Search => "search",
            Self::Ops => "ops",
        }
    }

    /// 解析分类代码字符串（如 `"dev"`、`"docs"`）。
    pub fn parse_code(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "dev" => Some(Self::Dev),
            "docs" => Some(Self::Docs),
            "data" => Some(Self::Data),
            "design" => Some(Self::Design),
            "search" => Some(Self::Search),
            "ops" => Some(Self::Ops),
            _ => None,
        }
    }
}

/// MCP 黄页卡片密钥需求标识（决定主按钮显示 `一键添加` 还是 `填入密钥并添加…`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpAuthBadge {
    /// 0 个必填请求头：可直接一键添加。
    Keyless {
        /// 是否支持选填密钥以提升额度。
        optional_key_available: bool,
    },
    /// 至少 1 个必填请求头：打开引导填密钥弹窗。
    RequiredKey,
}

impl McpAuthBadge {
    /// 卡片右上角胶囊文案。
    pub const fn pill_label(self) -> &'static str {
        match self {
            Self::Keyless { .. } => "免密钥",
            Self::RequiredKey => "需密钥",
        }
    }

    /// 是否需要填写必填密钥后才能添加。
    pub const fn requires_secret(self) -> bool {
        matches!(self, Self::RequiredKey)
    }
}

struct KnownCuratedMcpMeta {
    name_key: &'static str,
    host: &'static str,
    category: McpCategory,
    required_key: bool,
    optional_key: bool,
    console_url: Option<&'static str>,
}

const KNOWN_CURATED_MCP: &[KnownCuratedMcpMeta] = &[
    KnownCuratedMcpMeta {
        name_key: "github-mcp-server",
        host: "api.githubcopilot.com",
        category: McpCategory::Dev,
        required_key: true,
        optional_key: false,
        console_url: Some("https://github.com/settings/personal-access-tokens"),
    },
    KnownCuratedMcpMeta {
        name_key: "context7",
        host: "mcp.context7.com",
        category: McpCategory::Docs,
        required_key: false,
        optional_key: true,
        console_url: Some("https://context7.com/dashboard"),
    },
    KnownCuratedMcpMeta {
        name_key: "linear",
        host: "mcp.linear.app",
        category: McpCategory::Dev,
        required_key: false,
        optional_key: true,
        console_url: Some("https://linear.app/settings/api"),
    },
    KnownCuratedMcpMeta {
        name_key: "com.notion/mcp",
        host: "mcp.notion.com",
        category: McpCategory::Docs,
        required_key: false,
        optional_key: true,
        console_url: Some("https://www.notion.so/profile/integrations"),
    },
    KnownCuratedMcpMeta {
        name_key: "com.figma.mcp",
        host: "mcp.figma.com",
        category: McpCategory::Design,
        required_key: false,
        optional_key: true,
        console_url: Some("https://www.figma.com/developers/api#access-tokens"),
    },
    KnownCuratedMcpMeta {
        name_key: "com.cloudflare.mcp",
        host: "docs.mcp.cloudflare.com",
        category: McpCategory::Docs,
        required_key: false,
        optional_key: false,
        console_url: None,
    },
    KnownCuratedMcpMeta {
        name_key: "supabase",
        host: "mcp.supabase.com",
        category: McpCategory::Data,
        required_key: false,
        optional_key: true,
        console_url: Some("https://supabase.com/dashboard/account/tokens"),
    },
    KnownCuratedMcpMeta {
        name_key: "stripe",
        host: "mcp.stripe.com",
        category: McpCategory::Data,
        required_key: false,
        optional_key: true,
        console_url: Some("https://dashboard.stripe.com/apikeys"),
    },
    KnownCuratedMcpMeta {
        name_key: "vercel",
        host: "mcp.vercel.com",
        category: McpCategory::Ops,
        required_key: false,
        optional_key: true,
        console_url: Some("https://vercel.com/account/tokens"),
    },
    KnownCuratedMcpMeta {
        name_key: "exa",
        host: "mcp.exa.ai",
        category: McpCategory::Search,
        required_key: false,
        optional_key: true,
        console_url: Some("https://dashboard.exa.ai/api-keys"),
    },
    KnownCuratedMcpMeta {
        name_key: "sentry",
        host: "mcp.sentry.dev",
        category: McpCategory::Ops,
        required_key: false,
        optional_key: true,
        console_url: Some("https://sentry.io/settings/account/api/auth-tokens/"),
    },
    KnownCuratedMcpMeta {
        name_key: "deepwiki",
        host: "mcp.deepwiki.com",
        category: McpCategory::Docs,
        required_key: false,
        optional_key: false,
        console_url: None,
    },
    KnownCuratedMcpMeta {
        name_key: "atlassian",
        host: "mcp.atlassian.com",
        category: McpCategory::Dev,
        required_key: false,
        optional_key: true,
        console_url: Some("https://id.atlassian.com/manage-profile/security/api-tokens"),
    },
    KnownCuratedMcpMeta {
        name_key: "neon",
        host: "mcp.neon.tech",
        category: McpCategory::Data,
        required_key: true,
        optional_key: false,
        console_url: Some("https://console.neon.tech/app/settings/api-keys"),
    },
    KnownCuratedMcpMeta {
        name_key: "tavily",
        host: "mcp.tavily.com",
        category: McpCategory::Search,
        required_key: true,
        optional_key: false,
        console_url: Some("https://app.tavily.com/home"),
    },
    KnownCuratedMcpMeta {
        name_key: "firecrawl",
        host: "mcp.firecrawl.dev",
        category: McpCategory::Search,
        required_key: true,
        optional_key: false,
        console_url: Some("https://www.firecrawl.dev/app/api-keys"),
    },
    KnownCuratedMcpMeta {
        name_key: "posthog",
        host: "mcp.posthog.com",
        category: McpCategory::Data,
        required_key: true,
        optional_key: false,
        console_url: Some("https://app.posthog.com/settings/user-api-keys"),
    },
    KnownCuratedMcpMeta {
        name_key: "netlify",
        host: "netlify-mcp.netlify.app",
        category: McpCategory::Ops,
        required_key: false,
        optional_key: true,
        console_url: Some("https://app.netlify.com/user/applications"),
    },
    KnownCuratedMcpMeta {
        name_key: "canva",
        host: "mcp.canva.com",
        category: McpCategory::Design,
        required_key: false,
        optional_key: true,
        console_url: Some("https://www.canva.com/developers/"),
    },
    KnownCuratedMcpMeta {
        name_key: "huggingface",
        host: "huggingface.co",
        category: McpCategory::Search,
        required_key: false,
        optional_key: true,
        console_url: Some("https://huggingface.co/settings/tokens"),
    },
];

fn lookup_known_mcp(name: &str, host_or_title: &str) -> Option<&'static KnownCuratedMcpMeta> {
    let n = name.trim().to_ascii_lowercase();
    let h = host_or_title.trim().to_ascii_lowercase();
    KNOWN_CURATED_MCP.iter().find(|m| {
        n.contains(m.name_key)
            || (!h.is_empty() && (h.eq_ignore_ascii_case(m.host) || h.contains(m.name_key)))
    })
}

/// 解析一条 MCP 目录记录的分类（优先使用 `#65` 显式 `"category"` 字段，其次匹配精选映射与关键词）。
pub fn resolve_mcp_category(
    explicit_category: Option<&str>,
    listing: &mcp::Listing,
) -> McpCategory {
    if let Some(code) = explicit_category.and_then(McpCategory::parse_code)
        && code != McpCategory::All
    {
        return code;
    }
    if let Some(known) = lookup_known_mcp(&listing.name, &listing.title) {
        return known.category;
    }
    let hay = format!(
        "{} {} {}",
        listing.name.to_lowercase(),
        listing.title.to_lowercase(),
        listing.description.to_lowercase()
    );
    if ["figma", "canva", "sketch", "design", "设计", "画板", "图层"]
        .iter()
        .any(|k| hay.contains(k))
    {
        McpCategory::Design
    } else if [
        "search",
        "exa",
        "tavily",
        "firecrawl",
        "brave",
        "scrape",
        "crawl",
        "搜索",
        "抓取",
    ]
    .iter()
    .any(|k| hay.contains(k))
    {
        McpCategory::Search
    } else if [
        "postgres",
        "supabase",
        "neon",
        "mysql",
        "redis",
        "stripe",
        "posthog",
        "sql",
        "database",
        "数据库",
        "账单",
        "埋点",
    ]
    .iter()
    .any(|k| hay.contains(k))
    {
        McpCategory::Data
    } else if [
        "vercel", "sentry", "netlify", "grafana", "datadog", "docker", "k8s", "deploy", "部署",
        "监控", "告警", "运维",
    ]
    .iter()
    .any(|k| hay.contains(k))
    {
        McpCategory::Ops
    } else if [
        "context7",
        "notion",
        "deepwiki",
        "wiki",
        "docs",
        "文档",
        "知识库",
    ]
    .iter()
    .any(|k| hay.contains(k))
    {
        McpCategory::Docs
    } else {
        McpCategory::Dev
    }
}

/// 判断一条 MCP 目录记录属于 `免密钥` 还是 `需密钥`。
pub fn resolve_mcp_auth_badge(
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
    if let Some(known) = lookup_known_mcp(&listing.name, &listing.title) {
        return if known.required_key {
            McpAuthBadge::RequiredKey
        } else {
            McpAuthBadge::Keyless {
                optional_key_available: known.optional_key,
            }
        };
    }
    let desc = listing.description.to_lowercase();
    if desc.contains("免密钥") || desc.contains("免鉴权") || desc.contains("keyless") {
        McpAuthBadge::Keyless {
            optional_key_available: false,
        }
    } else if desc.contains("必填")
        || desc.contains("api key")
        || desc.contains("token")
        || desc.contains("密钥")
    {
        McpAuthBadge::RequiredKey
    } else {
        McpAuthBadge::Keyless {
            optional_key_available: false,
        }
    }
}

/// 解析请求头对应的「去官网获取密钥 ↗」安全 HTTPS 地址（优先消费 `#65` `"console_url"`）。
pub fn resolve_header_console_url(
    explicit_console_url: Option<&str>,
    server_name: &str,
    endpoint_host: &str,
    field: &mcp::HeaderField,
) -> Option<String> {
    if let Some(raw) = explicit_console_url.map(str::trim)
        && is_safe_https_url(raw)
    {
        return Some(raw.to_string());
    }
    if let Some(known) = lookup_known_mcp(server_name, endpoint_host)
        && let Some(url) = known.console_url
    {
        return Some(url.to_string());
    }
    for token in field.description.split_whitespace() {
        let trimmed = token.trim_matches(['(', ')', '（', '）', ',', '，', ';', '。']);
        if is_safe_https_url(trimmed) {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn is_safe_https_url(raw: &str) -> bool {
    raw.starts_with("https://")
        && raw.len() > "https://a.b".len()
        && !raw.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// 格式化 MCP 黄页来源徽标。
pub fn mcp_source_badge(source: Option<&str>) -> Option<&'static str> {
    match source.map(str::trim)?.to_ascii_lowercase().as_str() {
        "curated" => Some("官方精选"),
        "official" => Some("Official Registry"),
        "glama" => Some("Glama"),
        "smithery" => Some("Smithery"),
        _ => None,
    }
}

/// 规范化署名信息为 `(展示文本, 可选安全链接)`。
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

/// 按分类与关键词过滤 MCP 黄页结果列表。
pub fn filter_mcp_listings(
    items: &[mcp::Listing],
    category: McpCategory,
    local_filter_query: &str,
) -> Vec<mcp::Listing> {
    let tokens: Vec<String> = local_filter_query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();
    items
        .iter()
        .filter(|item| {
            if category != McpCategory::All && resolve_mcp_category(None, item) != category {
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
    use super::*;

    #[test]
    fn mcp_category_and_console_url_consume_curated_metadata() {
        let gh = mcp::Listing {
            name: "io.github.github/github-mcp-server".into(),
            version: "curated".into(),
            title: "GitHub".into(),
            description: "GitHub 官方远程 MCP".into(),
            streamable_http: true,
            source: Some("curated".into()),
            attribution: None,
        };
        assert_eq!(resolve_mcp_category(Some("dev"), &gh), McpCategory::Dev);
        assert_eq!(resolve_mcp_category(None, &gh), McpCategory::Dev);
        assert_eq!(resolve_mcp_auth_badge(None, &gh), McpAuthBadge::RequiredKey);
        assert_eq!(McpAuthBadge::RequiredKey.pill_label(), "需密钥");

        let cf = mcp::Listing {
            name: "com.cloudflare.mcp/mcp".into(),
            version: "curated".into(),
            title: "Cloudflare Docs".into(),
            description: "Cloudflare 官方文档远程 MCP（免密钥）".into(),
            streamable_http: true,
            source: Some("curated".into()),
            attribution: None,
        };
        assert_eq!(resolve_mcp_category(None, &cf), McpCategory::Docs);
        let cf_badge = resolve_mcp_auth_badge(None, &cf);
        assert!(!cf_badge.requires_secret());
        assert_eq!(cf_badge.pill_label(), "免密钥");

        let hdr = mcp::HeaderField {
            name: "authorization".into(),
            description: "Token".into(),
            required: true,
            bearer: true,
        };
        assert_eq!(
            resolve_header_console_url(
                Some("https://custom.example.com/tokens"),
                &gh.name,
                "api.githubcopilot.com",
                &hdr
            )
            .as_deref(),
            Some("https://custom.example.com/tokens")
        );
        assert_eq!(
            resolve_header_console_url(None, &gh.name, "api.githubcopilot.com", &hdr).as_deref(),
            Some("https://github.com/settings/personal-access-tokens")
        );

        let docs_only = filter_mcp_listings(&[gh, cf], McpCategory::Docs, "");
        assert_eq!(docs_only.len(), 1);
        assert_eq!(docs_only[0].title, "Cloudflare Docs");
    }
}
