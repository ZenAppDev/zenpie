//! 能力页视图专属状态扩展（`DesktopModel` / `DesktopStore`）。
//!
//! 负责联网搜索引擎配置抽屉、智能接入（JSON / URL / GitHub / 本地 `SKILL.md` 审阅）、
//! MCP 官方注册表检索与批量导入、远程 MCP 服务编辑与加载方式持久化等扩展操作；
//! 与 `state.rs` 主体解耦。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::Context;
use zenpie_agent::skills_discovery;
use zenpie_api::{
    AddMcpServerRequest, AddPoolKeyRequest, McpAuthHeaderInput, McpServerAuthHeaderInfo,
    McpServerInfo, PoolKeyStatus, PoolStatus, SearchConfigDto, UpdateMcpServerRequest,
    mcp_registry,
};
use zenpie_decl::{Assignment, LoadMode, Targets};

use crate::demo::DemoSkillMeta;
use crate::hub::{
    self, SEARCH_KIND_SPECS, SearchSourceDraft, canonical_mcp_slug, default_search_base_url,
    default_search_pool_for, host_from_url, parse_mcp_servers_json, search_kind_spec,
    search_sources_to_dto,
};
use crate::matrix::{Capability, MatrixRow, PEER_PREFIX};
use crate::session::Command;
use crate::ui::components::StatusTone;
use crate::ui::state::{DesktopModel, DesktopStore, IntakeDraftState, IntakeTab, StoreEvent};

/// 远程节点能力条目统一使用的单色 Lucide 服务器图标资源路径（对应 `IconName::HardDrive`）。
pub const REMOTE_NODE_ICON_PATH: &str = "icons/hard-drive.svg";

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

/// 提取 `peer:<id>` 远程节点工具的单色归属元数据（非远程节点工具返回 `None`）。
pub fn remote_peer_attribution(
    row: &MatrixRow,
    model: &DesktopModel,
) -> Option<RemotePeerAttribution> {
    if row.capability != Capability::Mcp {
        return None;
    }
    let peer_id = row.assignment.id.strip_prefix(PEER_PREFIX)?;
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

fn mask_secret_preview(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 8 {
        "••••".to_string()
    } else {
        let head: String = chars[..4].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}••••{tail}")
    }
}

fn synthesize_demo_skill_review(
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

// ============================================================================
// DesktopModel 能力页专属状态方法
// ============================================================================

impl DesktopModel {
    /// 查询某个 `mcp-hub` 搜索引擎 KeyPool 当前已配置的密钥数量。
    pub fn mcp_hub_pool_key_count(&self, pool: &str) -> usize {
        self.keypools
            .iter()
            .find(|kp| kp.plugin == "mcp-hub" && kp.pool.eq_ignore_ascii_case(pool))
            .map_or(0, |kp| kp.keys.len())
    }

    /// 打开 468px 联网搜索引擎配置抽屉（经全局单抽屉互斥底座自动关闭其他右侧抽屉）。
    pub fn open_search_drawer(&mut self) {
        self.close_all_right_drawers();
        self.search_drawer_open = true;
    }

    /// 关闭联网搜索引擎配置抽屉。
    pub fn close_search_drawer(&mut self) {
        self.search_drawer_open = false;
    }

    /// 打开 468px 智能入库 / 官方目录抽屉（经全局单抽屉互斥底座自动关闭其他右侧抽屉）。
    pub fn open_intake_drawer(&mut self, tab: IntakeTab) {
        let mut draft = self.intake_drawer.take().unwrap_or_default();
        self.close_all_right_drawers();
        draft.tab = tab;
        draft.error = None;
        if self.is_demo() {
            if draft.mcp_search_results.is_empty() {
                draft.mcp_search_results = self.demo_mcp_registry.clone();
            }
            if draft.skill_search_results.is_empty() {
                draft.skill_search_results = self.demo_skills_search.clone();
            }
        }
        self.intake_drawer = Some(draft);
    }

    /// 按双入口上下文总线边界应用目标 Agent 预选：
    /// - 若来自工作台指定 Agent 的「+ 添加能力」（`intake_origin_agent = Some(origin)`），仅预选该 Agent（需已接管且支持该能力）；
    /// - 否则（直接从能力页或 `⌘K` 进货）严格保持 0 预选。
    pub(crate) fn apply_origin_agent_preselection(
        &mut self,
        capability: Capability,
        tool_id: &str,
    ) {
        let eligible_origin = self.intake_origin_agent.clone().and_then(|aid| {
            self.find_agent(&aid).and_then(|agent| {
                (agent.is_managed()
                    && self
                        .eligibility
                        .check(&agent.agent_id, capability, tool_id)
                        .is_eligible())
                .then(|| agent.agent_id.clone())
            })
        });
        if let Some(draft) = self.intake_drawer.as_mut() {
            draft.selected_agents.clear();
            if let Some(agent_id) = eligible_origin {
                draft.selected_agents.insert(agent_id);
            }
        }
    }

    /// 清除智能导入解析出的 MCP 批次，返回抽屉内粘贴输入态。
    pub fn clear_intake_parsed_batch(&mut self) {
        if let Some(draft) = self.intake_drawer.as_mut() {
            draft.parsed_mcp_batch.clear();
            draft.status_message = None;
            draft.error = None;
        }
    }

    /// 切换智能入库抽屉分页。
    pub fn set_intake_tab(&mut self, tab: IntakeTab) {
        let is_demo = self.is_demo();
        let draft = self
            .intake_drawer
            .get_or_insert_with(IntakeDraftState::default);
        draft.tab = tab;
        draft.error = None;
        if is_demo {
            if tab == IntakeTab::McpRegistry && draft.mcp_search_results.is_empty() {
                draft.mcp_search_results = self.demo_mcp_registry.clone();
            }
            if tab == IntakeTab::SkillHub && draft.skill_search_results.is_empty() {
                draft.skill_search_results = self.demo_skills_search.clone();
            }
        }
    }

    /// 关闭智能入库 / 官方目录抽屉。
    pub fn close_intake_drawer(&mut self) {
        self.intake_drawer = None;
    }

    /// 切换导入审阅抽屉中的目标 Agent 勾选状态。
    pub fn toggle_intake_agent(&mut self, agent_id: &str) {
        let draft = self
            .intake_drawer
            .get_or_insert_with(IntakeDraftState::default);
        if !draft.selected_agents.remove(agent_id) {
            draft.selected_agents.insert(agent_id.to_string());
        }
    }

    /// 清除当前审阅中的 MCP 预览，返回官方目录列表。
    pub fn clear_intake_mcp_preview(&mut self) {
        if let Some(draft) = self.intake_drawer.as_mut() {
            draft.mcp_preview = None;
            draft.error = None;
        }
    }

    /// 清除当前审阅中的 `SKILL.md` 审阅详情，返回候选列表或搜索结果。
    pub fn clear_intake_skill_review(&mut self) {
        if let Some(draft) = self.intake_drawer.as_mut() {
            draft.skill_review = None;
            draft.error = None;
        }
    }

    /// 持久化修改单条能力的加载方式（`LoadMode::Static` 常驻 / `LoadMode::Dynamic` 按需）。
    pub fn set_capability_load_mode(
        &mut self,
        capability: Capability,
        tool_id: &str,
        mode: LoadMode,
    ) -> Option<MatrixRow> {
        let row = self
            .matrix_rows
            .iter_mut()
            .find(|r| r.capability == capability && r.assignment.id == tool_id)?;
        if row.assignment.load_mode == mode {
            return None;
        }
        row.assignment.load_mode = mode;
        let updated = row.clone();
        if capability == Capability::Mcp {
            if let Some(existing) = self
                .mcp_config
                .assignments
                .iter_mut()
                .find(|a| a.id == tool_id)
            {
                existing.load_mode = mode;
            } else {
                self.mcp_config.assignments.push(updated.assignment.clone());
            }
        }
        let label = if updated.assignment.label.trim().is_empty() {
            updated.assignment.id.clone()
        } else {
            updated.assignment.label.clone()
        };
        let mode_text = if mode == LoadMode::Dynamic {
            "按需加载"
        } else {
            "常驻加载"
        };
        self.mark_event_lit(format!("load_mode:{tool_id}"));
        self.show_toast(
            format!("已将 {label} 切换为{mode_text}"),
            StatusTone::Neutral,
        );
        Some(updated)
    }

    /// 本地更新远程 MCP 服务配置（展示名、端点 URL 与鉴权头掩码预览）。
    pub fn update_mcp_server_local(
        &mut self,
        server_id: &str,
        req: &UpdateMcpServerRequest,
    ) -> Option<McpServerInfo> {
        let idx = self.mcp_servers.iter().position(|s| s.id == server_id)?;
        if let Some(ref label) = req.label
            && !label.trim().is_empty()
        {
            self.mcp_servers[idx].label = label.trim().to_string();
        }
        if let Some(ref url) = req.url
            && !url.trim().is_empty()
        {
            self.mcp_servers[idx].url = url.trim().to_string();
        }
        if let Some(ref headers) = req.auth_headers {
            let next_headers: Vec<McpServerAuthHeaderInfo> = headers
                .iter()
                .map(|h| {
                    let pool = h
                        .pool
                        .clone()
                        .unwrap_or_else(|| format!("{server_id}-{}", h.name.to_ascii_lowercase()));
                    let existing_keys = self.mcp_servers[idx]
                        .auth_headers
                        .iter()
                        .find(|old| old.name.eq_ignore_ascii_case(&h.name))
                        .map(|old| old.keys.clone())
                        .unwrap_or_default();
                    let keys = if let Some(ref secret) = h.secret {
                        vec![PoolKeyStatus {
                            id: 1,
                            label: h.label.clone().unwrap_or_else(|| h.name.clone()),
                            masked: mask_secret_preview(secret),
                            health: "healthy".into(),
                            cooldown_secs: None,
                            weight: 1,
                            priority: 0,
                        }]
                    } else {
                        existing_keys
                    };
                    McpServerAuthHeaderInfo {
                        name: h.name.to_ascii_lowercase(),
                        pool,
                        bearer: h.bearer,
                        keys,
                    }
                })
                .collect();
            self.mcp_servers[idx].auth_headers = next_headers;
        }
        let updated = self.mcp_servers[idx].clone();

        if let Some(cfg_srv) = self
            .mcp_config
            .servers
            .iter_mut()
            .find(|s| s.id == server_id)
        {
            *cfg_srv = updated.clone();
        }
        if let Some(row) = self
            .matrix_rows
            .iter_mut()
            .find(|r| r.capability == Capability::Mcp && r.assignment.id == server_id)
        {
            row.assignment.label = updated.label.clone();
        }
        if let Some(a) = self
            .mcp_config
            .assignments
            .iter_mut()
            .find(|a| a.id == server_id)
        {
            a.label = updated.label.clone();
        }

        self.mark_event_lit(format!("mcp:{server_id}"));
        self.show_toast(
            format!("已保存 MCP 服务「{}」配置", updated.label),
            StatusTone::Live,
        );
        Some(updated)
    }

    /// 本地（演示模式）将一条新增 MCP 服务写入 `mcp_servers` 与 `matrix_rows`。
    pub(super) fn upsert_demo_mcp_server(&mut self, req: &AddMcpServerRequest) -> McpServerInfo {
        let id = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| {
                let slug = canonical_mcp_slug(&req.label);
                if slug.is_empty() {
                    "custom-mcp".to_string()
                } else {
                    slug
                }
            });
        let label = if req.label.trim().is_empty() {
            id.clone()
        } else {
            req.label.trim().to_string()
        };
        let auth_headers: Vec<McpServerAuthHeaderInfo> = req
            .auth_headers
            .iter()
            .map(|h| McpServerAuthHeaderInfo {
                name: h.name.to_ascii_lowercase(),
                pool: h.pool.clone().unwrap_or_else(|| id.clone()),
                bearer: h.bearer,
                keys: h
                    .secret
                    .as_deref()
                    .map(|sec| {
                        vec![PoolKeyStatus {
                            id: 1,
                            label: h.label.clone().unwrap_or_else(|| h.name.clone()),
                            masked: mask_secret_preview(sec),
                            health: "healthy".into(),
                            cooldown_secs: None,
                            weight: 1,
                            priority: 0,
                        }]
                    })
                    .unwrap_or_default(),
            })
            .collect();
        let info = McpServerInfo {
            plugin_id: req
                .plugin_id
                .clone()
                .unwrap_or_else(|| "mcp-hub".to_string()),
            id: id.clone(),
            label: label.clone(),
            url: req.url.trim().to_string(),
            auth_pool: (!auth_headers.is_empty()).then(|| id.clone()),
            auth_headers,
            source: Some(serde_json::json!({"kind": "manual"})),
        };

        if let Some(existing) = self.mcp_servers.iter_mut().find(|s| s.id == id) {
            *existing = info.clone();
        } else {
            self.mcp_servers.push(info.clone());
        }
        if let Some(existing) = self.mcp_config.servers.iter_mut().find(|s| s.id == id) {
            *existing = info.clone();
        } else {
            self.mcp_config.servers.push(info.clone());
        }

        // 新增能力遵循 PRODUCT.md：若未显式勾选目标 Agent，默认不自动放宽已有白名单
        let assignment = Assignment {
            id: id.clone(),
            label,
            enabled: !req.agents.is_empty(),
            targets: Targets::Specific {
                agents: req.agents.clone(),
            },
            load_mode: LoadMode::Static,
        };
        let row = MatrixRow {
            capability: Capability::Mcp,
            plugin_id: info.plugin_id.clone(),
            assignment: assignment.clone(),
        };
        self.upsert_matrix_row(row);
        if let Some(existing) = self.mcp_config.assignments.iter_mut().find(|a| a.id == id) {
            *existing = assignment;
        } else {
            self.mcp_config.assignments.push(assignment);
        }
        // 新增 MCP 尚未落盘至任何 Agent 原生配置：为所有受管 Agent 写入 false 基线，确保分配即进入待写入
        let managed_ids: Vec<String> = self
            .managed_agents()
            .into_iter()
            .map(|a| a.agent_id.clone())
            .collect();
        for agent_id in managed_ids {
            self.synced_assignments
                .entry((agent_id, Capability::Mcp, id.clone()))
                .or_insert(false);
        }
        self.recompute_pending_assignments();
        self.newly_added_highlight_id = Some(id.clone());
        self.mark_event_lit(format!("mcp:{id}"));
        info
    }

    /// 本地（演示模式）安装审阅通过的 Skill，写入 `skills` 与 `matrix_rows`。
    pub(super) fn install_demo_skill(
        &mut self,
        review: &skills_discovery::Review,
        agents: Vec<String>,
    ) -> String {
        let id = review.name().to_string();
        let summary = review
            .file("SKILL.md")
            .and_then(|body| {
                body.lines()
                    .find_map(|line| line.trim().strip_prefix("description:"))
                    .map(|s| s.trim().to_string())
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("来自 {} 的技能", review.repository()));

        let meta = DemoSkillMeta {
            id: id.clone(),
            name: id.clone(),
            summary,
            source_path: format!("~/.zenpie/data/skills/{id}/SKILL.md"),
        };
        if let Some(existing) = self.skills.iter_mut().find(|s| s.id == id) {
            *existing = meta;
        } else {
            self.skills.push(meta);
        }

        let row = MatrixRow {
            capability: Capability::Skills,
            plugin_id: "skills-hub".to_string(),
            assignment: Assignment {
                id: id.clone(),
                label: id.clone(),
                enabled: !agents.is_empty(),
                targets: Targets::Specific { agents },
                load_mode: LoadMode::Static,
            },
        };
        self.upsert_matrix_row(row);
        // 新增 Skill 尚未落盘至任何 Agent 原生配置：为所有受管 Agent 写入 false 基线，确保分配即进入待写入
        let managed_ids: Vec<String> = self
            .managed_agents()
            .into_iter()
            .map(|a| a.agent_id.clone())
            .collect();
        for agent_id in managed_ids {
            self.synced_assignments
                .entry((agent_id, Capability::Skills, id.clone()))
                .or_insert(false);
        }
        self.recompute_pending_assignments();
        self.newly_added_highlight_id = Some(id.clone());
        self.mark_event_lit(format!("skill:{id}"));
        id
    }

    /// 本地（演示模式）记录新写入的 `mcp-hub` 搜索引擎 KeyPool 密钥掩码。
    pub(super) fn record_demo_search_pool_keys(&mut self, keys: &[(String, String, String)]) {
        for (pool, label, secret) in keys {
            let masked = mask_secret_preview(secret);
            if let Some(existing) = self
                .keypools
                .iter_mut()
                .find(|kp| kp.plugin == "mcp-hub" && kp.pool.eq_ignore_ascii_case(pool))
            {
                let next_id = existing.keys.iter().map(|k| k.id).max().unwrap_or(0) + 1;
                existing.keys.push(PoolKeyStatus {
                    id: next_id,
                    label: label.clone(),
                    masked,
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: existing.keys.len() as u32,
                });
            } else {
                self.keypools.push(PoolStatus {
                    plugin: "mcp-hub".into(),
                    pool: pool.clone(),
                    strategy: "failover".into(),
                    keys: vec![PoolKeyStatus {
                        id: 1,
                        label: label.clone(),
                        masked,
                        health: "healthy".into(),
                        cooldown_secs: None,
                        weight: 1,
                        priority: 0,
                    }],
                });
            }
        }
    }
}

// ============================================================================
// DesktopStore 能力页专属命令与双源桥接
// ============================================================================

impl DesktopStore {
    /// 打开 468px 联网搜索引擎配置抽屉。
    pub fn open_search_drawer(&mut self, cx: &mut Context<Self>) {
        self.model.open_search_drawer();
        cx.notify();
    }

    /// 关闭 468px 联网搜索引擎配置抽屉。
    pub fn close_search_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.search_drawer_open {
            self.model.close_search_drawer();
            cx.notify();
        }
    }

    /// 保存 5 引擎联网搜索源配置及可选内联 API 密钥（经 `SaveSearchSources` / `SaveMcpSearch`）。
    pub(crate) fn save_search_sources_with_keys(
        &mut self,
        sources: Vec<SearchSourceDraft>,
        inline_keys: Vec<(String, String, String)>,
        cx: &mut Context<Self>,
    ) {
        let dto = search_sources_to_dto(&sources);
        self.model.save_search_config(dto.clone());
        if self.model.is_demo() {
            self.model.record_demo_search_pool_keys(&inline_keys);
            if !inline_keys.is_empty() {
                self.emit_toast("联网搜索源与密钥已保存", StatusTone::Live, cx);
            } else if let Some(toast) = self.model.toast.clone() {
                cx.emit(StoreEvent::ToastShown(toast));
            }
        } else if let Some((first, rest)) = inline_keys.split_first() {
            self.send_hub_request(
                "search:save",
                hub::Request::SaveSearchSources {
                    plugin_id: "mcp-hub".to_string(),
                    sources,
                    initial_api_key: Some(first.clone()),
                },
            );
            for (pool, label, secret) in rest {
                self.send_hub_request(
                    "search:add_key",
                    hub::Request::AddPoolKey {
                        plugin: "mcp-hub".to_string(),
                        pool: pool.clone(),
                        req: AddPoolKeyRequest {
                            label: label.clone(),
                            secret: secret.clone(),
                            weight: 1,
                            priority: 0,
                        },
                    },
                );
            }
        } else {
            self.send_command(Command::SaveMcpSearch(dto));
        }
        cx.notify();
    }

    /// 持久化修改单条能力的加载方式（`常驻` / `按需`），实时模式同步发送 `Command::SaveMatrix`。
    pub fn set_capability_load_mode(
        &mut self,
        capability: Capability,
        tool_id: &str,
        mode: LoadMode,
        cx: &mut Context<Self>,
    ) {
        if let Some(updated_row) = self
            .model
            .set_capability_load_mode(capability, tool_id, mode)
        {
            if !self.model.is_demo() {
                self.send_command(Command::SaveMatrix(updated_row));
            }
            if let Some(toast) = self.model.toast.clone() {
                cx.emit(StoreEvent::ToastShown(toast));
            }
            cx.notify();
        }
    }

    /// 保存远程 MCP 服务编辑（展示名、端点 URL 与可选鉴权头），经 `hub::Request::McpUpdateServer`。
    pub fn update_mcp_server(
        &mut self,
        server_id: &str,
        req: UpdateMcpServerRequest,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(ref label) = req.label
            && label.trim().is_empty()
        {
            return Err("服务名称不能为空".into());
        }
        if let Some(ref url) = req.url {
            let trimmed = url.trim();
            if trimmed.is_empty()
                || trimmed.chars().any(char::is_whitespace)
                || host_from_url(trimmed).is_none()
            {
                return Err("端点地址必须以 http:// 或 https:// 开头并包含有效主机名".into());
            }
        }

        self.model.update_mcp_server_local(server_id, &req);
        if !self.model.is_demo() {
            self.send_hub_request(
                "mcp:update",
                hub::Request::McpUpdateServer {
                    id: server_id.to_string(),
                    req,
                },
            );
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        Ok(())
    }

    /// 打开 468px 智能接入 / 官方目录抽屉。
    pub fn open_intake_drawer(&mut self, tab: IntakeTab, cx: &mut Context<Self>) {
        self.model.open_intake_drawer(tab);
        if !self.model.is_demo() && tab == IntakeTab::McpRegistry {
            let empty = self
                .model
                .intake_drawer
                .as_ref()
                .is_none_or(|d| d.mcp_search_results.is_empty());
            if empty {
                self.search_mcp_registry("", false, cx);
                return;
            }
        }
        cx.notify();
    }

    /// 切换智能接入抽屉分页。
    pub fn set_intake_tab(&mut self, tab: IntakeTab, cx: &mut Context<Self>) {
        self.model.set_intake_tab(tab);
        if !self.model.is_demo() && tab == IntakeTab::McpRegistry {
            let empty = self
                .model
                .intake_drawer
                .as_ref()
                .is_none_or(|d| d.mcp_search_results.is_empty());
            if empty {
                self.search_mcp_registry("", false, cx);
                return;
            }
        }
        cx.notify();
    }

    /// 关闭智能接入 / 官方目录抽屉。
    pub fn close_intake_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.intake_drawer.is_some() {
            self.model.close_intake_drawer();
            cx.notify();
        }
    }

    /// 切换导入审阅抽屉的目标 Agent 勾选。
    pub fn toggle_intake_agent(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        self.model.toggle_intake_agent(agent_id);
        cx.notify();
    }

    /// 返回官方 MCP 注册表列表。
    pub fn clear_intake_mcp_preview(&mut self, cx: &mut Context<Self>) {
        self.model.clear_intake_mcp_preview();
        cx.notify();
    }

    /// 返回 Skills 候选或搜索结果。
    pub fn clear_intake_skill_review(&mut self, cx: &mut Context<Self>) {
        self.model.clear_intake_skill_review();
        cx.notify();
    }

    /// 清除智能导入解析出的 MCP 批次，返回抽屉内粘贴输入态。
    pub fn clear_intake_parsed_batch(&mut self, cx: &mut Context<Self>) {
        self.model.clear_intake_parsed_batch();
        cx.notify();
    }

    /// 按 4 种格式智能识别输入，并打开对应审阅 / 预览流程。
    pub fn start_smart_intake(
        &mut self,
        raw: &str,
        cx: &mut Context<Self>,
    ) -> Result<DetectedIntake, String> {
        let detected = classify_intake_input(raw)?;
        match &detected {
            DetectedIntake::McpJson(reqs) => {
                self.model.open_intake_drawer(IntakeTab::Smart);
                if let Some(draft) = self.model.intake_drawer.as_mut() {
                    draft.raw_input = raw.trim().to_string();
                    draft.parsed_mcp_batch = reqs.clone();
                    draft.mcp_preview = None;
                    draft.skill_candidates = None;
                    draft.skill_review = None;
                    draft.loading = false;
                    draft.error = None;
                    draft.status_message = Some(format!(
                        "已解析 {} 个远程 MCP 服务，请核对后确认导入",
                        reqs.len()
                    ));
                }
                let first_id = reqs
                    .first()
                    .and_then(|r| r.id.as_deref())
                    .unwrap_or("batch-mcp");
                self.model
                    .apply_origin_agent_preselection(Capability::Mcp, first_id);
            }
            DetectedIntake::McpUrl { id, label, url } => {
                self.model.open_intake_drawer(IntakeTab::Smart);
                if let Some(draft) = self.model.intake_drawer.as_mut() {
                    draft.raw_input = url.clone();
                    draft.parsed_mcp_batch = vec![AddMcpServerRequest {
                        plugin_id: Some("mcp-hub".to_string()),
                        id: Some(id.clone()),
                        label: label.clone(),
                        url: url.clone(),
                        auth_headers: Vec::new(),
                        agents: Vec::new(),
                    }];
                    draft.mcp_preview = None;
                    draft.skill_candidates = None;
                    draft.skill_review = None;
                    draft.loading = false;
                    draft.error = None;
                    draft.status_message = Some("已识别 Streamable HTTP MCP 端点".into());
                }
                self.model
                    .apply_origin_agent_preselection(Capability::Mcp, id);
            }
            DetectedIntake::GitHubSkillRepo { repository } => {
                self.model.open_intake_drawer(IntakeTab::SkillHub);
                self.discover_github_skills(repository, None, cx);
                return Ok(detected);
            }
            DetectedIntake::LocalSkillPath {
                raw_path,
                expanded_path,
            } => {
                self.model.open_intake_drawer(IntakeTab::LocalSkill);
                self.inspect_local_skill_path(raw_path, expanded_path.clone(), cx);
                return Ok(detected);
            }
        }
        cx.notify();
        Ok(detected)
    }

    /// 确认导入手动单条 MCP 服务（`McpAddManual`）。
    pub fn confirm_intake_mcp_manual(
        &mut self,
        mut req: AddMcpServerRequest,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let trimmed_url = req.url.trim();
        if trimmed_url.is_empty()
            || trimmed_url.chars().any(char::is_whitespace)
            || host_from_url(trimmed_url).is_none()
        {
            return Err("MCP 端点地址必须以 http:// 或 https:// 开头并包含有效主机名".into());
        }
        if req.label.trim().is_empty() {
            return Err("服务名称不能为空".into());
        }
        if let Some(draft) = self.model.intake_drawer.as_ref()
            && !draft.selected_agents.is_empty()
        {
            req.agents = draft.selected_agents.iter().cloned().collect();
        }
        if let Some(origin) = self.model.take_intake_origin_agent() {
            let _ = self.model.select_agent(&origin);
        }
        if self.model.is_demo() {
            let info = self.model.upsert_demo_mcp_server(&req);
            self.model.close_intake_drawer();
            self.emit_toast(
                format!("已添加远程 MCP 服务「{}」", info.label),
                StatusTone::Live,
                cx,
            );
        } else {
            if let Some(draft) = self.model.intake_drawer.as_mut() {
                draft.loading = true;
                draft.error = None;
            }
            self.send_hub_request("mcp:add_manual", hub::Request::McpAddManual(req));
        }
        cx.notify();
        Ok(())
    }

    /// 确认批量导入解析出的 `mcpServers` JSON 服务列表（`McpImportBatch`）。
    pub fn confirm_intake_mcp_batch(&mut self, cx: &mut Context<Self>) -> Result<usize, String> {
        let Some(draft) = self.model.intake_drawer.as_ref() else {
            return Err("当前没有待导入的 MCP 服务".into());
        };
        if draft.parsed_mcp_batch.is_empty() {
            return Err("待导入 MCP 服务列表为空".into());
        }
        let selected_agents: Vec<String> = draft.selected_agents.iter().cloned().collect();
        let mut reqs = draft.parsed_mcp_batch.clone();
        if !selected_agents.is_empty() {
            for r in &mut reqs {
                r.agents = selected_agents.clone();
            }
        }
        let count = reqs.len();
        if let Some(origin) = self.model.take_intake_origin_agent() {
            let _ = self.model.select_agent(&origin);
        }

        if self.model.is_demo() {
            let mut labels = Vec::with_capacity(count);
            let mut first_id: Option<String> = None;
            for req in &reqs {
                let info = self.model.upsert_demo_mcp_server(req);
                if first_id.is_none() {
                    first_id = Some(info.id.clone());
                }
                labels.push(info.label);
            }
            if first_id.is_some() {
                self.model.set_newly_added_highlight(first_id);
            }
            self.model.close_intake_drawer();
            self.emit_toast(
                format!("已导入 {count} 个 MCP 服务：{}", labels.join("、")),
                StatusTone::Live,
                cx,
            );
        } else {
            if let Some(draft) = self.model.intake_drawer.as_mut() {
                draft.loading = true;
                draft.error = None;
            }
            self.send_hub_request("mcp:import_batch", hub::Request::McpImportBatch(reqs));
        }
        cx.notify();
        Ok(count)
    }

    /// 搜索官方 MCP 注册表（`McpSearch`），同时支持实时模式与离线演示模式。
    pub fn search_mcp_registry(&mut self, query: &str, force: bool, cx: &mut Context<Self>) {
        let q = query.trim().to_string();
        let is_demo = self.model.is_demo();
        {
            let draft = self
                .model
                .intake_drawer
                .get_or_insert_with(IntakeDraftState::default);
            draft.tab = IntakeTab::McpRegistry;
            draft.query = q.clone();
            draft.mcp_preview = None;
            draft.error = None;
        }

        if is_demo {
            let needle = q.to_ascii_lowercase();
            let filtered: Vec<mcp_registry::Listing> = self
                .model
                .demo_mcp_registry
                .iter()
                .filter(|item| {
                    needle.is_empty()
                        || item.title.to_ascii_lowercase().contains(&needle)
                        || item.name.to_ascii_lowercase().contains(&needle)
                        || item.description.to_ascii_lowercase().contains(&needle)
                })
                .cloned()
                .collect();
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.mcp_search_results = filtered;
                d.loading = false;
            }
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
            }
            self.send_hub_request(
                "mcp:search",
                hub::Request::McpSearch(mcp_registry::Search {
                    query: q,
                    source: None,
                    cursor: None,
                    cache_only: false,
                    force,
                }),
            );
        }
        cx.notify();
    }

    /// 审阅官方 MCP 注册表条目固定版本详情（`McpPreview`）。
    pub fn preview_mcp_listing(&mut self, name: &str, version: &str, cx: &mut Context<Self>) {
        let is_demo = self.model.is_demo();
        {
            let draft = self
                .model
                .intake_drawer
                .get_or_insert_with(IntakeDraftState::default);
            draft.error = None;
        }

        if is_demo {
            let listing = self
                .model
                .demo_mcp_registry
                .iter()
                .find(|l| l.name == name)
                .cloned()
                .unwrap_or_else(|| mcp_registry::Listing {
                    name: name.to_string(),
                    version: version.to_string(),
                    title: canonical_mcp_slug(name),
                    description: "官方 MCP 注册表服务".into(),
                    streamable_http: true,
                    source: None,
                    attribution: None,
                });
            let slug = canonical_mcp_slug(&listing.name);
            let host = format!("mcp.{slug}.example.com");
            let preview = mcp_registry::Preview {
                listing,
                endpoints: vec![mcp_registry::Endpoint {
                    url: format!("https://{host}/mcp"),
                    host,
                    headers: vec![mcp_registry::HeaderField {
                        name: "Authorization".into(),
                        description: "服务访问令牌（可选，经 KeyPool 加密保存）".into(),
                        required: false,
                        bearer: true,
                    }],
                }],
                unavailable: Vec::new(),
                sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
                attribution: None,
            };
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.mcp_preview = Some(preview);
                d.loading = false;
            }
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
            }
            self.send_hub_request(
                "mcp:preview",
                hub::Request::McpPreview(mcp_registry::PreviewRequest {
                    name: name.to_string(),
                    version: version.to_string(),
                    source: None,
                }),
            );
        }
        self.model
            .apply_origin_agent_preselection(Capability::Mcp, name);
        cx.notify();
    }

    /// 确认并添加审阅通过的官方 MCP 服务（`McpConfirm`）。
    pub fn confirm_mcp_preview(
        &mut self,
        url: String,
        headers: BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(draft) = self.model.intake_drawer.as_ref() else {
            return Err("当前没有可确认的 MCP 审阅详情".into());
        };
        let Some(preview) = draft.mcp_preview.clone() else {
            return Err("请先选择要添加的 MCP 服务".into());
        };
        let agents: Vec<String> = draft.selected_agents.iter().cloned().collect();
        if let Some(origin) = self.model.take_intake_origin_agent() {
            let _ = self.model.select_agent(&origin);
        }

        if self.model.is_demo() {
            let slug = canonical_mcp_slug(&preview.listing.name);
            let auth_headers: Vec<McpAuthHeaderInput> = headers
                .into_iter()
                .filter(|(_, v)| !v.trim().is_empty())
                .map(|(k, v)| {
                    let bearer = k.eq_ignore_ascii_case("authorization");
                    McpAuthHeaderInput {
                        name: k.clone(),
                        bearer,
                        pool: None,
                        secret: Some(v.trim().to_string()),
                        label: Some(k),
                    }
                })
                .collect();
            let req = AddMcpServerRequest {
                plugin_id: Some("mcp-hub".to_string()),
                id: Some(slug),
                label: preview.listing.title.clone(),
                url,
                auth_headers,
                agents,
            };
            let info = self.model.upsert_demo_mcp_server(&req);
            self.model.close_intake_drawer();
            self.emit_toast(
                format!("已从官方目录添加 MCP 服务「{}」", info.label),
                StatusTone::Live,
                cx,
            );
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
                d.error = None;
            }
            self.send_hub_request(
                "mcp:confirm",
                hub::Request::McpConfirm(mcp_registry::Confirm {
                    plugin_id: "mcp-hub".to_string(),
                    record: mcp_registry::PreviewRequest {
                        name: preview.listing.name,
                        version: preview.listing.version,
                        source: preview.listing.source.clone(),
                    },
                    sha256: preview.sha256,
                    url,
                    agents,
                    headers,
                }),
            );
        }
        cx.notify();
        Ok(())
    }

    /// 搜索 skills.sh 技能发现目录（`SkillsSearch`）。
    pub fn search_skills_hub(&mut self, query: &str, force: bool, cx: &mut Context<Self>) {
        let q = query.trim().to_string();
        let is_demo = self.model.is_demo();
        {
            let draft = self
                .model
                .intake_drawer
                .get_or_insert_with(IntakeDraftState::default);
            draft.tab = IntakeTab::SkillHub;
            draft.query = q.clone();
            draft.skill_candidates = None;
            draft.skill_review = None;
            draft.error = None;
        }

        if is_demo {
            let needle = q.to_ascii_lowercase();
            let filtered: Vec<skills_discovery::SearchHit> = self
                .model
                .demo_skills_search
                .iter()
                .filter(|hit| {
                    needle.is_empty()
                        || hit.name.to_ascii_lowercase().contains(&needle)
                        || hit.repository.to_ascii_lowercase().contains(&needle)
                        || hit.skill_id.to_ascii_lowercase().contains(&needle)
                })
                .cloned()
                .collect();
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.skill_search_results = filtered;
                d.loading = false;
            }
        } else {
            if q.chars().count() < 2 {
                if let Some(d) = self.model.intake_drawer.as_mut() {
                    d.error = Some("搜索关键词至少需要 2 个字符".into());
                    d.loading = false;
                }
                cx.notify();
                return;
            }
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
            }
            self.send_hub_request(
                "skill:search",
                hub::Request::SkillsSearch { query: q, force },
            );
        }
        cx.notify();
    }

    /// 从 GitHub 仓库发现技能候选或直达单个 `SKILL.md` 审阅（`SkillsDiscover`）。
    pub fn discover_github_skills(
        &mut self,
        repository: &str,
        skill: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let repo = repository.trim().to_string();
        let is_demo = self.model.is_demo();
        {
            let draft = self
                .model
                .intake_drawer
                .get_or_insert_with(IntakeDraftState::default);
            draft.tab = IntakeTab::SkillHub;
            draft.query = repo.clone();
            draft.skill_candidates = None;
            draft.skill_review = None;
            draft.error = None;
        }

        if is_demo {
            let review = if skill.is_none()
                && repo.contains("zenpie-skills")
                && let Some(sample) = self.model.demo_sample_skill_review.clone()
            {
                Some(sample)
            } else {
                let target_name = skill
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| repo.trim_end_matches('/').rsplit('/').next())
                    .unwrap_or("custom-skill");
                let subpath = format!("skills/{target_name}");
                synthesize_demo_skill_review(&repo, &subpath, target_name)
                    .or_else(|| self.model.demo_sample_skill_review.clone())
            };
            let mut rev_name: Option<String> = None;
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = false;
                match review {
                    Some(rev) => {
                        rev_name = Some(rev.name().to_string());
                        d.skill_review = Some(rev);
                        d.status_message =
                            Some("已拉取 SKILL.md，请审阅全文并勾选目标 Agent".into());
                    }
                    None => {
                        d.error = Some("未能在演示数据中构造技能审阅内容".into());
                    }
                }
            }
            if let Some(rn) = rev_name {
                self.model
                    .apply_origin_agent_preselection(Capability::Skills, &rn);
            }
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
            }
            let tool_hint = skill.as_deref().unwrap_or("skill");
            self.model
                .apply_origin_agent_preselection(Capability::Skills, tool_hint);
            self.send_hub_request(
                "skill:discover",
                hub::Request::SkillsDiscover {
                    repository: repo,
                    skill,
                },
            );
        }
        cx.notify();
    }

    /// 从已锁定提交的 GitHub 候选列表中选择子目录进入 `SKILL.md` 审阅（`SkillsReview`）。
    pub fn review_skill_candidate(
        &mut self,
        repository: Arc<skills_discovery::RepositorySkills>,
        path: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(draft) = self.model.intake_drawer.as_mut() {
            draft.loading = true;
            draft.error = None;
        }
        if self.model.is_demo() {
            let name = path.rsplit('/').next().unwrap_or("custom-skill");
            let review = synthesize_demo_skill_review(&repository.repository(), &path, name)
                .or_else(|| self.model.demo_sample_skill_review.clone());
            let rev_name = review.as_ref().map(|r| r.name().to_string());
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = false;
                d.skill_review = review;
            }
            if let Some(rn) = rev_name {
                self.model
                    .apply_origin_agent_preselection(Capability::Skills, &rn);
            }
        } else {
            self.model
                .apply_origin_agent_preselection(Capability::Skills, &path);
            self.send_hub_request(
                "skill:review",
                hub::Request::SkillsReview { repository, path },
            );
        }
        cx.notify();
    }

    /// 审阅本地技能目录中的 `SKILL.md`（`SkillsInspectLocal`）。
    pub fn inspect_local_skill_path(
        &mut self,
        raw_path: &str,
        expanded_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let is_demo = self.model.is_demo();
        {
            let draft = self
                .model
                .intake_drawer
                .get_or_insert_with(IntakeDraftState::default);
            draft.tab = IntakeTab::LocalSkill;
            draft.query = raw_path.trim().to_string();
            draft.skill_candidates = None;
            draft.skill_review = None;
            draft.error = None;
        }

        if is_demo {
            let result = if expanded_path.is_dir() {
                skills_discovery::review_local_dir(&expanded_path)
                    .map(Arc::new)
                    .map_err(|e| e.to_string())
            } else {
                let dir_name = expanded_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("local-skill");
                synthesize_demo_skill_review(&format!("local:{}", raw_path.trim()), "", dir_name)
                    .ok_or_else(|| "无法解析本地技能目录".to_string())
            };
            let mut rev_name: Option<String> = None;
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = false;
                match result {
                    Ok(review) => {
                        rev_name = Some(review.name().to_string());
                        d.skill_review = Some(review);
                        d.status_message =
                            Some("已读取本地 SKILL.md，请审阅后选择目标 Agent".into());
                    }
                    Err(err) => {
                        d.error = Some(err);
                    }
                }
            }
            if let Some(rn) = rev_name {
                self.model
                    .apply_origin_agent_preselection(Capability::Skills, &rn);
            }
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
            }
            self.model
                .apply_origin_agent_preselection(Capability::Skills, raw_path);
            self.send_hub_request(
                "skill:inspect_local",
                hub::Request::SkillsInspectLocal {
                    path: expanded_path,
                },
            );
        }
        cx.notify();
    }

    /// 确认导入已审阅的 `SKILL.md` 到本机技能库并分配至勾选的目标 Agent（`SkillsConfirm`）。
    pub fn confirm_skill_review(&mut self, cx: &mut Context<Self>) -> Result<String, String> {
        let Some(draft) = self.model.intake_drawer.as_ref() else {
            return Err("当前没有待确认的技能审阅".into());
        };
        let Some(review) = draft.skill_review.clone() else {
            return Err("请先审阅 SKILL.md 内容".into());
        };
        let agents: Vec<String> = draft
            .selected_agents
            .iter()
            .filter(|aid| {
                self.model
                    .eligibility()
                    .check(aid, Capability::Skills, review.name())
                    .is_eligible()
            })
            .cloned()
            .collect();
        if agents.is_empty() {
            let err = "请至少勾选一个支持 Skills 的目标 Agent".to_string();
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.error = Some(err.clone());
            }
            cx.notify();
            return Err(err);
        }

        if let Some(origin) = self.model.take_intake_origin_agent() {
            let _ = self.model.select_agent(&origin);
        }
        let name = review.name().to_string();
        if self.model.is_demo() {
            let installed_id = self.model.install_demo_skill(&review, agents);
            self.model.close_intake_drawer();
            self.emit_toast(
                format!("{installed_id} 已加入本机技能库"),
                StatusTone::Live,
                cx,
            );
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
                d.error = None;
            }
            self.send_hub_request(
                "skill:confirm",
                hub::Request::SkillsConfirm {
                    plugin: "skills-hub".to_string(),
                    review,
                    agents,
                },
            );
        }
        cx.notify();
        Ok(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::DemoMode;
    use crate::ui::shell::NavTab;

    #[test]
    fn classify_intake_input_detects_all_four_formats_and_rejects_invalid() {
        // (a) mcpServers JSON
        let json = r#"{"mcpServers":{"notion":{"url":"https://mcp.notion.com/mcp","headers":{"Authorization":"Bearer tok_123"}}}}"#;
        let parsed = classify_intake_input(json).expect("mcpServers json");
        match parsed {
            DetectedIntake::McpJson(reqs) => {
                assert_eq!(reqs.len(), 1);
                assert_eq!(reqs[0].id.as_deref(), Some("notion"));
                assert_eq!(reqs[0].url, "https://mcp.notion.com/mcp");
                assert_eq!(reqs[0].auth_headers.len(), 1);
                assert!(reqs[0].auth_headers[0].bearer);
            }
            other => panic!("期望 McpJson，实际 {other:?}"),
        }

        // (b) Streamable HTTP MCP URL
        let url_case = classify_intake_input("https://mcp.linear.app/sse").expect("mcp url");
        match url_case {
            DetectedIntake::McpUrl { id, label, url } => {
                assert_eq!(id, "linear");
                assert_eq!(label, "Linear");
                assert_eq!(url, "https://mcp.linear.app/sse");
            }
            other => panic!("期望 McpUrl，实际 {other:?}"),
        }

        // (c-1) GitHub shorthand owner/repo
        let gh_short = classify_intake_input("ZenAppDev/zenpie-skills").expect("github shorthand");
        assert_eq!(
            gh_short,
            DetectedIntake::GitHubSkillRepo {
                repository: "ZenAppDev/zenpie-skills".into(),
            }
        );

        // (c-2) GitHub full URL with /tree/ subpath (must NOT be misclassified as MCP URL)
        let gh_url = classify_intake_input(
            "https://github.com/ZenAppDev/zenpie-skills/tree/main/skills/audit",
        )
        .expect("github url");
        assert_eq!(
            gh_url,
            DetectedIntake::GitHubSkillRepo {
                repository: "https://github.com/ZenAppDev/zenpie-skills/tree/main/skills/audit"
                    .into(),
            }
        );

        // (d-1) Local path with ~/
        let tilde = classify_intake_input("~/work/skills/my-audit").expect("local tilde path");
        match tilde {
            DetectedIntake::LocalSkillPath {
                raw_path,
                expanded_path,
            } => {
                assert_eq!(raw_path, "~/work/skills/my-audit");
                assert!(expanded_path.ends_with("work/skills/my-audit"));
            }
            other => panic!("期望 LocalSkillPath，实际 {other:?}"),
        }

        // (d-2) Local absolute path
        let abs = classify_intake_input("/tmp/local-skill").expect("local abs path");
        match abs {
            DetectedIntake::LocalSkillPath {
                raw_path,
                expanded_path,
            } => {
                assert_eq!(raw_path, "/tmp/local-skill");
                assert_eq!(expanded_path, PathBuf::from("/tmp/local-skill"));
            }
            other => panic!("期望 LocalSkillPath，实际 {other:?}"),
        }

        // Invalid inputs
        assert!(classify_intake_input("").is_err());
        assert!(classify_intake_input("{invalid").is_err());
        assert!(classify_intake_input("plain words without format").is_err());
        assert!(classify_intake_input("https://github.com/only-owner").is_err());
        assert!(classify_intake_input("https://bad host/mcp").is_err());
    }

    #[test]
    fn parse_auth_header_lines_handles_bearer_custom_and_existing_preservation() {
        let existing = vec![McpServerAuthHeaderInfo {
            name: "authorization".into(),
            pool: "context7".into(),
            bearer: true,
            keys: vec![],
        }];
        let parsed = parse_auth_header_lines(
            "Authorization: Bearer sk_live_999\nX-Tenant: acme-01\n",
            &existing,
        )
        .expect("parse headers");
        assert_eq!(parsed.len(), 2);
        assert!(parsed[0].bearer);
        assert_eq!(parsed[0].secret.as_deref(), Some("sk_live_999"));
        assert_eq!(parsed[0].pool.as_deref(), Some("context7"));
        assert!(!parsed[1].bearer);
        assert_eq!(parsed[1].name, "X-Tenant");
        assert_eq!(parsed[1].secret.as_deref(), Some("acme-01"));

        // Preserving existing header without re-entering secret
        let preserved = parse_auth_header_lines("Authorization:", &existing).expect("preserve");
        assert_eq!(preserved.len(), 1);
        assert_eq!(preserved[0].pool.as_deref(), Some("context7"));
        assert_eq!(preserved[0].secret, None);

        // Malformed header rejected
        assert!(parse_auth_header_lines("MissingColonLine", &[]).is_err());
        assert!(parse_auth_header_lines("NewHeader:", &[]).is_err());
    }

    #[test]
    fn five_engine_search_draft_reorder_and_searxng_validation() {
        let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
        let mut drafts = build_five_engine_search_drafts(model.mcp_search());
        assert_eq!(drafts.len(), 5, "必须完整呈现 5 家内置搜索引擎");
        let kinds: Vec<&str> = drafts.iter().map(|d| d.source.kind.as_str()).collect();
        assert_eq!(
            kinds,
            vec!["anysearch", "tavily", "exa", "brave", "searxng"]
        );

        // Reorder priority up & down
        assert!(!reorder_search_engine(&mut drafts, 0, -1));
        assert!(reorder_search_engine(&mut drafts, 1, -1));
        assert_eq!(drafts[0].source.kind, "tavily");
        assert_eq!(drafts[1].source.kind, "anysearch");
        assert!(reorder_search_engine(&mut drafts, 0, 1));
        assert_eq!(drafts[0].source.kind, "anysearch");

        // Enabling SearXNG with blank URL must fail validation
        let searx_idx = drafts
            .iter()
            .position(|d| d.source.kind == "searxng")
            .expect("searxng");
        drafts[searx_idx].source.enabled = true;
        drafts[searx_idx].source.base_url.clear();
        assert!(validate_search_engine_drafts(&drafts, &BTreeMap::new()).is_err());

        // Filling valid SearXNG URL + inline Tavily API key succeeds
        drafts[searx_idx].source.base_url = "https://searx.internal.example.com".into();
        let mut keys = BTreeMap::new();
        keys.insert("tavily".into(), "tvly-secret-123456".into());
        let (sources, key_bindings) =
            validate_search_engine_drafts(&drafts, &keys).expect("valid search config");
        assert_eq!(sources.len(), 5);
        assert_eq!(key_bindings.len(), 1);
        assert_eq!(key_bindings[0].0, "tavily");
        assert_eq!(key_bindings[0].2, "tvly-secret-123456");
    }

    #[test]
    fn remote_peer_attribution_uses_monochrome_server_icon_and_peer_name() {
        let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
        let peer_row = model
            .find_matrix_row_by_id("peer:hk-gpu")
            .expect("demo normal has peer:hk-gpu");
        let attr = remote_peer_attribution(peer_row, &model).expect("peer attribution");
        assert_eq!(attr.peer_id, "hk-gpu");
        assert_eq!(attr.display_name, "香港 GPU");
        assert_eq!(attr.icon_path, REMOTE_NODE_ICON_PATH);

        // 确认单色服务器图标可由 DesktopAssets 正常加载，零缺图风险
        use gpui_kit::AssetSource as _;
        let loaded = crate::icons::DesktopAssets
            .load(REMOTE_NODE_ICON_PATH)
            .expect("load remote node icon")
            .expect("remote node icon must exist");
        assert!(!loaded.is_empty());

        let local_mcp = model
            .find_matrix_row_by_id("context7")
            .expect("context7 row");
        assert!(remote_peer_attribution(local_mcp, &model).is_none());
    }

    #[gpui_kit::test]
    fn live_store_dispatches_expected_commands_for_intake_search_and_mcp_update(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        use tokio::sync::mpsc::unbounded_channel;

        let (cmd_tx, mut cmd_rx) = unbounded_channel();
        let (_upd_tx, upd_rx) = unbounded_channel();
        let store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Capabilities, cmd_tx, upd_rx, cx));

        // 1. Live 模式智能识别 GitHub 仓库 -> 发送 SkillsDiscover
        cx.update(|cx| {
            let detected = store
                .update(cx, |s, cx| {
                    s.start_smart_intake("ZenAppDev/zenpie-skills", cx)
                })
                .expect("github repo");
            assert_eq!(detected.kind_label(), "GitHub 技能仓库");
        });
        match cmd_rx.try_recv().expect("SkillsDiscover command") {
            Command::HubRequest { request, .. } => {
                assert!(matches!(*request, hub::Request::SkillsDiscover { .. }));
            }
            other => panic!("期望 HubRequest(SkillsDiscover)，实际 {other:?}"),
        }

        // 2. Live 模式智能识别本地路径 -> 发送 SkillsInspectLocal
        cx.update(|cx| {
            store
                .update(cx, |s, cx| s.start_smart_intake("~/skills/local-audit", cx))
                .expect("local skill");
        });
        match cmd_rx.try_recv().expect("SkillsInspectLocal command") {
            Command::HubRequest { request, .. } => {
                assert!(matches!(*request, hub::Request::SkillsInspectLocal { .. }));
            }
            other => panic!("期望 HubRequest(SkillsInspectLocal)，实际 {other:?}"),
        }

        // 3. Live 模式编辑 MCP 服务 -> 发送 McpUpdateServer
        cx.update(|cx| {
            store
                .update(cx, |s, cx| {
                    s.update_mcp_server(
                        "context7",
                        UpdateMcpServerRequest {
                            plugin_id: Some("mcp-hub".into()),
                            label: Some("Context7 Updated".into()),
                            url: Some("https://mcp.context7.com/v2".into()),
                            auth_headers: None,
                        },
                        cx,
                    )
                })
                .expect("update mcp");
        });
        match cmd_rx.try_recv().expect("McpUpdateServer command") {
            Command::HubRequest { request, .. } => {
                assert!(matches!(*request, hub::Request::McpUpdateServer { .. }));
            }
            other => panic!("期望 HubRequest(McpUpdateServer)，实际 {other:?}"),
        }

        // 4. Live 模式保存 5 引擎搜索配置：无内联 Key 走 SaveMcpSearch，带内联 Key 走 SaveSearchSources
        let drafts = build_five_engine_search_drafts(&SearchConfigDto::default());
        let sources: Vec<SearchSourceDraft> = drafts.into_iter().map(|d| d.source).collect();
        cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.save_search_sources_with_keys(sources.clone(), Vec::new(), cx);
            });
        });
        assert!(matches!(
            cmd_rx.try_recv().expect("SaveMcpSearch"),
            Command::SaveMcpSearch(_)
        ));

        cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.save_search_sources_with_keys(
                    sources,
                    vec![(
                        "tavily".into(),
                        "Tavily API Key".into(),
                        "tvly-live-123".into(),
                    )],
                    cx,
                );
            });
        });
        match cmd_rx.try_recv().expect("SaveSearchSources") {
            Command::HubRequest { request, .. } => {
                assert!(matches!(
                    *request,
                    hub::Request::SaveSearchSources {
                        initial_api_key: Some(_),
                        ..
                    }
                ));
            }
            other => panic!("期望 HubRequest(SaveSearchSources)，实际 {other:?}"),
        }

        // 5. Live 模式官方 MCP 目录检索与审阅 -> McpSearch / McpPreview / SkillsSearch
        cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.search_mcp_registry("context7", false, cx);
                s.preview_mcp_listing("io.github.upstash/context7", "1.4.2", cx);
                s.search_skills_hub("rust", false, cx);
            });
        });
        assert!(matches!(
            cmd_rx.try_recv().expect("McpSearch"),
            Command::HubRequest { request, .. } if matches!(*request, hub::Request::McpSearch(_))
        ));
        assert!(matches!(
            cmd_rx.try_recv().expect("McpPreview"),
            Command::HubRequest { request, .. } if matches!(*request, hub::Request::McpPreview(_))
        ));
        assert!(matches!(
            cmd_rx.try_recv().expect("SkillsSearch"),
            Command::HubRequest { request, .. } if matches!(*request, hub::Request::SkillsSearch { .. })
        ));
    }

    #[test]
    fn open_search_and_intake_drawers_enforce_global_right_drawer_mutex() {
        use crate::ui::state::SystemSection;

        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
        model.open_system_drawer(SystemSection::Network);
        assert!(model.system_drawer.is_some());

        model.open_search_drawer();
        assert!(model.is_search_drawer_open());
        assert!(
            model.system_drawer.is_none(),
            "打开搜索源配置抽屉必须经 close_all_right_drawers 关闭系统抽屉"
        );

        model.open_system_drawer(SystemSection::Sync);
        assert!(model.system_drawer.is_some());
        assert!(!model.is_search_drawer_open());

        model.open_intake_drawer(IntakeTab::Smart);
        assert!(model.intake_drawer().is_some());
        assert!(
            model.system_drawer.is_none(),
            "打开智能接入抽屉必须经 close_all_right_drawers 关闭系统抽屉"
        );
    }

    #[gpui_kit::test]
    fn dual_entry_preselection_boundary_respects_origin_agent_and_direct_zero_preselect(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));

        // 1. 直接入库（intake_origin_agent = None）：严格保持 0 预选，确认后高亮新增行
        cx.update(|cx| {
            store
                .update(cx, |s, cx| {
                    s.start_smart_intake("https://mcp.direct.example.com/mcp", cx)
                })
                .expect("direct mcp url");
            {
                let draft = store
                    .read(cx)
                    .model()
                    .intake_drawer()
                    .expect("intake drawer");
                assert!(draft.selected_agents.is_empty(), "直接入库必须保持 0 预选");
            }
            store
                .update(cx, |s, cx| {
                    s.confirm_intake_mcp_manual(
                        AddMcpServerRequest {
                            plugin_id: Some("mcp-hub".into()),
                            id: Some("direct-mcp".into()),
                            label: "Direct MCP".into(),
                            url: "https://mcp.direct.example.com/mcp".into(),
                            auth_headers: Vec::new(),
                            agents: Vec::new(),
                        },
                        cx,
                    )
                })
                .expect("confirm direct mcp");
            assert_eq!(
                store.read(cx).model().newly_added_highlight_id(),
                Some("direct-mcp")
            );
        });

        // 2. 工作台指定 Agent 跳入（intake_origin_agent = Some("claude")）：仅预选 claude，确认后写入待同步并清空 origin
        cx.update(|cx| {
            let pending_before = store.read(cx).model().pending_write_count();
            store.update(cx, |s, cx| {
                s.jump_to_intake_for_agent("claude", NavTab::Capabilities, cx);
            });
            store
                .update(cx, |s, cx| {
                    s.start_smart_intake("ZenAppDev/zenpie-skills", cx)
                })
                .expect("origin github skill");
            {
                let draft = store
                    .read(cx)
                    .model()
                    .intake_drawer()
                    .expect("skill review drawer");
                assert_eq!(draft.selected_agents.len(), 1);
                assert!(
                    draft.selected_agents.contains("claude"),
                    "来自 Claude Code 的入口应仅预选 claude"
                );
            }
            let installed = store
                .update(cx, |s, cx| s.confirm_skill_review(cx))
                .expect("confirm preselected skill");
            assert_eq!(installed, "security-audit");
            let model = store.read(cx).model();
            assert!(
                model.intake_origin_agent().is_none(),
                "确认导入后应清除 intake_origin_agent"
            );
            assert_eq!(model.selected_agent_id.as_deref(), Some("claude"));
            assert_eq!(model.newly_added_highlight_id(), Some("security-audit"));
            assert!(
                model.pending_write_count() > pending_before,
                "预选导入后应进入待写入变更状态"
            );
        });

        // 3. 不支持 Skills 的来源 Agent（zed）导入 Skill 时不得预选
        cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.jump_to_intake_for_agent("zed", NavTab::Capabilities, cx);
            });
            store
                .update(cx, |s, cx| {
                    s.start_smart_intake("ZenAppDev/zenpie-skills", cx)
                })
                .expect("zed github skill");
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("skill review drawer");
            assert!(
                draft.selected_agents.is_empty(),
                "Zed 不支持 Skills，绝不可预选"
            );
        });
    }
}
