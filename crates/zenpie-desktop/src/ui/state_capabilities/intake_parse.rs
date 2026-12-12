//! 能力页智能接入解析、鉴权头解析、5 引擎搜索草稿校验与远程节点归属纯函数。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use zenpie_agent::skills_discovery;
use zenpie_api::{
    AddMcpServerRequest, McpAuthHeaderInput, McpServerAuthHeaderInfo, SearchConfigDto,
};

use super::REMOTE_NODE_ICON_PATH;
use crate::hub::{
    SEARCH_KIND_SPECS, SearchSourceDraft, canonical_mcp_slug, default_search_base_url,
    default_search_pool_for, host_from_url, parse_mcp_servers_json, search_kind_spec,
};
use crate::matrix::{Capability, MatrixRow, PEER_PREFIX, split_remote_skill_id};
use crate::ui::state::DesktopModel;

/// 内置联网搜索配置表单的单行编辑草稿（固定覆盖 `SEARCH_KIND_SPECS` 全部 5 家内置引擎）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchEngineRowDraft {
    /// 引擎草稿定义（顺序即故障转移优先级）。
    pub(crate) source: SearchSourceDraft,
    /// 该引擎是否允许免密钥匿名查询。
    pub(crate) allows_anonymous: bool,
    /// 该引擎是否同时支持网页抓取（`fetch`）。
    pub(crate) supports_extract: bool,
    /// 引擎标准展示名（如 `Tavily` / `SearXNG`）。
    pub(crate) display_name: &'static str,
}

/// 远程节点 MCP 工具的单色来源归属元数据（遵循 `The Status-Only Color Rule`，禁止着色徽标）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePeerAttribution {
    /// 远程节点短标识（如 `hk-gpu`）。
    pub peer_id: String,
    /// 远程节点展示名（如 `香港 GPU`）。
    pub display_name: String,
    /// 单色服务器图标资源路径。
    pub icon_path: &'static str,
}

/// 智能入库条自动识别后的 4 类合法格式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectedIntake {
    /// (a) `mcpServers` / `servers` JSON 批量导入配置。
    McpJson(Vec<AddMcpServerRequest>),
    /// (b) `http(s)://` Streamable HTTP 远程 MCP 端点地址。
    McpUrl {
        id: String,
        label: String,
        url: String,
    },
    /// (c) GitHub 技能仓库（`owner/repo` 或 `https://github.com/owner/repo...`）。
    GitHubSkillRepo { repository: String },
    /// (d) 本机技能目录路径（`~/...`、`/绝对路径` 或相对路径）。
    LocalSkillPath {
        raw_path: String,
        expanded_path: PathBuf,
    },
}

impl DetectedIntake {
    /// 返回简短格式中文标签，用于反馈与审阅标题。
    pub const fn kind_label(&self) -> &'static str {
        match self {
            Self::McpJson(_) => "mcpServers JSON",
            Self::McpUrl { .. } => "远程 MCP 地址",
            Self::GitHubSkillRepo { .. } => "GitHub 技能仓库",
            Self::LocalSkillPath { .. } => "本地技能目录",
        }
    }
}

/// 识别智能入库条输入的 4 种格式（JSON / Streamable HTTP URL / GitHub 仓库 / 本地路径）。
pub fn classify_intake_input(raw: &str) -> Result<DetectedIntake, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请粘贴 mcpServers JSON、MCP 地址、GitHub owner/repo 或本地技能路径".into());
    }

    // (a) JSON 配置（`{...}`）：直接复用 `hub::parse_mcp_servers_json`
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        let reqs = parse_mcp_servers_json(trimmed, Some("mcp-hub".to_string()), Vec::new())?;
        return Ok(DetectedIntake::McpJson(reqs));
    }

    // 仅允许单行作为 URL / GitHub 仓库 / 本地路径
    if trimmed.contains('\n') || trimmed.contains('\r') {
        return Err("多行内容仅支持合法的 mcpServers JSON 格式".into());
    }

    // (c-1) GitHub 仓库链接（优先于通用 http(s):// URL 判断，避免误判为 MCP 端点）
    if let Some(repo_url) = normalize_github_repo_url(trimmed)? {
        return Ok(DetectedIntake::GitHubSkillRepo {
            repository: repo_url,
        });
    }

    // (b) Streamable HTTP MCP 端点 URL
    if is_http_url(trimmed) {
        if trimmed.chars().any(char::is_whitespace) {
            return Err("MCP 端点地址不能包含空格".into());
        }
        let Some(host) = host_from_url(trimmed) else {
            return Err("MCP 地址必须包含有效主机名，例如 https://mcp.example.com/mcp".into());
        };
        let (id, label) = derive_mcp_id_and_label(&host, trimmed);
        return Ok(DetectedIntake::McpUrl {
            id,
            label,
            url: trimmed.to_string(),
        });
    }

    // (d) 本机技能目录路径（`~/...`、`/...`、`./...`、`../...` 或 Windows 盘符路径）
    if looks_like_local_path(trimmed) {
        let expanded = expand_local_skill_path(trimmed);
        return Ok(DetectedIntake::LocalSkillPath {
            raw_path: trimmed.to_string(),
            expanded_path: expanded,
        });
    }

    // (c-2) GitHub 简写 `owner/repo`
    if is_github_shorthand(trimmed) {
        return Ok(DetectedIntake::GitHubSkillRepo {
            repository: trimmed.to_string(),
        });
    }

    Err("无法识别输入格式：支持 mcpServers JSON、http(s):// MCP 地址、GitHub owner/repo 或本地技能目录路径".into())
}

/// 将用户输入的 `Header: Value` 多行文本解析为 [`McpAuthHeaderInput`] 列表。
///
/// - 自动识别 `Authorization: Bearer <token>` 并设置 `bearer = true`；
/// - 若行中未填新值（仅写 `Header:`）且与已有鉴权头同名，则保留其既有 KeyPool 凭据。
pub fn parse_auth_header_lines(
    raw: &str,
    existing: &[McpServerAuthHeaderInfo],
) -> Result<Vec<McpAuthHeaderInput>, String> {
    let mut out = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((raw_name, raw_val)) = trimmed.split_once(':') else {
            return Err(format!(
                "第 {} 行请求头格式无效，请使用 Header: Value 形式",
                idx + 1
            ));
        };
        let name = raw_name.trim();
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            return Err(format!("第 {} 行请求头名称不能为空或包含空格", idx + 1));
        }
        let val = raw_val.trim();
        let lower = name.to_ascii_lowercase();
        let matched_existing = existing
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(&lower));

        if val.is_empty() {
            if let Some(prev) = matched_existing {
                out.push(McpAuthHeaderInput {
                    name: name.to_string(),
                    bearer: prev.bearer,
                    pool: Some(prev.pool.clone()),
                    secret: None,
                    label: Some(name.to_string()),
                });
                continue;
            }
            return Err(format!("第 {} 行请求头「{name}」缺少凭据值", idx + 1));
        }

        let (bearer, secret) = if lower == "authorization" {
            if let Some(rest) = val
                .strip_prefix("Bearer ")
                .or_else(|| val.strip_prefix("bearer "))
            {
                (true, rest.trim().to_string())
            } else {
                (false, val.to_string())
            }
        } else {
            (false, val.to_string())
        };
        if secret.is_empty() {
            return Err(format!("第 {} 行请求头「{name}」缺少凭据值", idx + 1));
        }
        out.push(McpAuthHeaderInput {
            name: name.to_string(),
            bearer,
            pool: matched_existing.map(|h| h.pool.clone()),
            secret: Some(secret),
            label: Some(name.to_string()),
        });
    }
    Ok(out)
}

/// 将已存储的 `SearchConfigDto` 规范化为包含全部 5 家内置引擎的有序编辑草稿列表。
///
/// 保持用户现有优先级顺序，未出现的内置引擎追加至尾部（默认停用），确保 5 家引擎均可一键启用与调序。
pub(crate) fn build_five_engine_search_drafts(cfg: &SearchConfigDto) -> Vec<SearchEngineRowDraft> {
    let mut rows: Vec<SearchEngineRowDraft> = Vec::with_capacity(SEARCH_KIND_SPECS.len());
    let mut seen_kinds: BTreeSet<String> = BTreeSet::new();

    for src in &cfg.sources {
        let raw_kind = if src.kind.trim().is_empty() {
            src.id.trim()
        } else {
            src.kind.trim()
        };
        let kind = raw_kind.to_ascii_lowercase();
        let Some(spec) = search_kind_spec(&kind) else {
            continue;
        };
        if !spec.multi_instance && !seen_kinds.insert(spec.kind.to_string()) {
            continue;
        }
        seen_kinds.insert(spec.kind.to_string());
        let base_url = src
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(spec.default_base_url)
            .to_string();
        let pool = src
            .pool
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                (!spec.allows_anonymous).then(|| {
                    let id = src.id.trim();
                    if id.is_empty() {
                        spec.kind.to_string()
                    } else {
                        id.to_string()
                    }
                })
            });
        rows.push(SearchEngineRowDraft {
            source: SearchSourceDraft {
                id: if src.id.trim().is_empty() {
                    spec.kind.to_string()
                } else {
                    src.id.trim().to_string()
                },
                kind: spec.kind.to_string(),
                base_url,
                pool,
                enabled: src.enabled,
            },
            allows_anonymous: spec.allows_anonymous,
            supports_extract: spec.supports_extract,
            display_name: spec.display_name,
        });
    }

    for spec in SEARCH_KIND_SPECS {
        if !seen_kinds.contains(spec.kind) {
            let default_pool = default_search_pool_for(spec.kind, spec.kind);
            let pool = (!default_pool.is_empty() && !spec.allows_anonymous).then_some(default_pool);
            rows.push(SearchEngineRowDraft {
                source: SearchSourceDraft {
                    id: spec.kind.to_string(),
                    kind: spec.kind.to_string(),
                    base_url: spec.default_base_url.to_string(),
                    pool,
                    enabled: false,
                },
                allows_anonymous: spec.allows_anonymous,
                supports_extract: spec.supports_extract,
                display_name: spec.display_name,
            });
        }
    }

    rows
}

/// 调整联网搜索引擎优先级（`delta = -1` 上移，`delta = 1` 下移），返回是否发生实际换位。
pub(crate) fn reorder_search_engine(
    rows: &mut [SearchEngineRowDraft],
    index: usize,
    delta: isize,
) -> bool {
    if index >= rows.len() || delta == 0 {
        return false;
    }
    let target = index as isize + delta;
    if target < 0 || target as usize >= rows.len() {
        return false;
    }
    rows.swap(index, target as usize);
    true
}

/// 随附的内联搜索引擎 API Key 绑定 `(pool_name, key_label, secret)`。
pub(crate) type SearchKeyBinding = (String, String, String);

/// 校验通过的 5 引擎搜索源列表及可选内联 API Key 绑定。
pub(crate) type ValidatedSearchSources = (Vec<SearchSourceDraft>, Vec<SearchKeyBinding>);

/// 校验 5 引擎搜索源草稿与随附的内联 API 密钥，返回可直接提交的 `(sources, key_bindings)`。
pub(crate) fn validate_search_engine_drafts(
    rows: &[SearchEngineRowDraft],
    inline_api_keys: &BTreeMap<String, String>,
) -> Result<ValidatedSearchSources, String> {
    let mut validated = Vec::with_capacity(rows.len());
    let mut keys = Vec::new();

    for row in rows {
        let mut draft = row.source.clone();
        draft.base_url = draft.base_url.trim().to_string();

        if draft.kind == "searxng" {
            if draft.enabled && draft.base_url.is_empty() {
                return Err("已启用 SearXNG 时必须填写自建实例地址（http:// 或 https://）".into());
            }
            if !draft.base_url.is_empty()
                && (draft.base_url.chars().any(char::is_whitespace)
                    || host_from_url(&draft.base_url).is_none())
            {
                return Err(
                    "SearXNG 实例地址必须以 http:// 或 https:// 开头并包含有效主机名".into(),
                );
            }
        } else if draft.base_url.is_empty() {
            draft.base_url = default_search_base_url(&draft.kind).to_string();
        } else if draft.base_url.chars().any(char::is_whitespace)
            || host_from_url(&draft.base_url).is_none()
        {
            return Err(format!(
                "{} 接口地址必须以 http:// 或 https:// 开头并包含有效主机名",
                row.display_name
            ));
        }

        if let Some(secret) = inline_api_keys
            .get(&draft.id)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            let pool = draft
                .required_or_effective_pool()
                .map(ToString::to_string)
                .unwrap_or_else(|| draft.id.clone());
            draft.pool = Some(pool.clone());
            keys.push((
                pool,
                format!("{} API Key", row.display_name),
                secret.to_string(),
            ));
        }

        validated.push(draft);
    }

    Ok((validated, keys))
}

/// 提取 `peer:<id>` 远程节点 MCP 工具或 `peer-skill:<node_id>::<skill_id>` 远程节点技能的单色归属元数据。
pub fn remote_peer_attribution(
    row: &MatrixRow,
    model: &DesktopModel,
) -> Option<RemotePeerAttribution> {
    let peer_id = match row.capability {
        Capability::Mcp => row.assignment.id.strip_prefix(PEER_PREFIX)?,
        Capability::Skills => {
            split_remote_skill_id(&row.assignment.id).map(|(node_id, _)| node_id)?
        }
    };
    let display_name = model
        .peers()
        .iter()
        .find(|p| p.id == peer_id)
        .map(|p| {
            if p.name.trim().is_empty() {
                p.id.clone()
            } else {
                p.name.clone()
            }
        })
        .unwrap_or_else(|| peer_id.to_string());
    Some(RemotePeerAttribution {
        peer_id: peer_id.to_string(),
        display_name,
        icon_path: REMOTE_NODE_ICON_PATH,
    })
}

/// 展开本地技能目录路径中的 `~`。
pub fn expand_local_skill_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from);
        if let Some(home_dir) = home {
            let rest = trimmed
                .strip_prefix("~/")
                .or_else(|| trimmed.strip_prefix("~\\"))
                .unwrap_or("");
            if rest.is_empty() {
                return home_dir;
            }
            return home_dir.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

fn is_http_url(s: &str) -> bool {
    s.get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        || s.get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
}

fn normalize_github_repo_url(s: &str) -> Result<Option<String>, String> {
    let rest = if let Some(r) = s
        .get(..19)
        .filter(|p| p.eq_ignore_ascii_case("https://github.com/"))
        .map(|_| &s[19..])
    {
        r
    } else if let Some(r) = s
        .get(..18)
        .filter(|p| p.eq_ignore_ascii_case("http://github.com/"))
        .map(|_| &s[18..])
    {
        r
    } else {
        return Ok(None);
    };

    if s.chars().any(char::is_whitespace) {
        return Err("GitHub 仓库链接不能包含空格".into());
    }
    let clean_rest = rest.trim_end_matches('/');
    let parts: Vec<&str> = clean_rest.split('/').collect();
    if parts.len() < 2 {
        return Err("请输入完整的 GitHub owner/repo 仓库链接".into());
    }
    let owner = parts[0];
    let repo = parts[1].strip_suffix(".git").unwrap_or(parts[1]);
    if !is_valid_github_segment(owner) || !is_valid_github_segment(repo) {
        return Err("GitHub 仓库 owner/repo 名称无效".into());
    }
    if parts.len() > 2 && parts[2] != "tree" {
        return Err("GitHub 链接仅支持仓库主页或 /tree/<分支>/<目录> 路径".into());
    }
    let normalized = if parts.len() > 2 {
        format!("https://github.com/{clean_rest}")
    } else {
        format!("https://github.com/{owner}/{repo}")
    };
    Ok(Some(normalized))
}

fn is_valid_github_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 100
        && !seg.starts_with('.')
        && !seg.ends_with('.')
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_github_shorthand(s: &str) -> bool {
    if s.chars().any(char::is_whitespace) {
        return false;
    }
    let parts: Vec<&str> = s.split('/').collect();
    parts.len() == 2 && is_valid_github_segment(parts[0]) && is_valid_github_segment(parts[1])
}

fn looks_like_local_path(s: &str) -> bool {
    if s == "~"
        || s.starts_with("~/")
        || s.starts_with("~\\")
        || s.starts_with('/')
        || s.starts_with("./")
        || s.starts_with("../")
        || s.starts_with(".\\")
        || s.starts_with("..\\")
    {
        return true;
    }
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn derive_mcp_id_and_label(host: &str, url: &str) -> (String, String) {
    let clean_host = host
        .strip_prefix("mcp.")
        .or_else(|| host.strip_prefix("api."))
        .unwrap_or(host);
    let primary_seg = clean_host.split('.').next().unwrap_or(clean_host);
    let mut slug = canonical_mcp_slug(primary_seg);
    if slug.is_empty() {
        slug = canonical_mcp_slug(url);
    }
    if slug.is_empty() {
        slug = "remote-mcp".to_string();
    }
    let mut chars = slug.chars();
    let label = match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => "Remote MCP".to_string(),
    };
    (slug, label)
}

pub(super) fn mask_secret_preview(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 8 {
        "••••".to_string()
    } else {
        let head: String = chars[..4].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}••••{tail}")
    }
}

pub(super) fn synthesize_demo_skill_review(
    repository: &str,
    subpath: &str,
    skill_name: &str,
) -> Option<Arc<skills_discovery::Review>> {
    let clean_name: String = skill_name
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let safe_name = if clean_name.is_empty() {
        "custom-skill".to_string()
    } else {
        clean_name.replace("--", "-")
    };
    let body = format!(
        "---\nname: {safe_name}\ndescription: 从 {repository} 审阅并导入的 Agent 技能。\n---\n\n# {safe_name}\n\n1. 在执行变更前先核对仓库上下文与约束。\n2. 仅读取必要文件并在完成后运行相关验证。\n"
    );
    let files = BTreeMap::from([("SKILL.md".to_string(), body)]);
    skills_discovery::review_from_files(repository, subpath, files)
        .ok()
        .map(Arc::new)
}
