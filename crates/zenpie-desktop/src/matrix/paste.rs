//! 「手动添加 / 粘贴导入」智能识别与明文密钥即时脱敏提取器。
//!
//! 自动识别三种常见粘贴格式：
//! 1. `mcpServers` / `servers` JSON 配置片段（自动提取 `headers` 中的密钥到加密字段，并将明文替换为掩码提示）；
//! 2. `https://.../mcp`（或带 `curl -H` / 查询参数 `?api_key=...` 的远程 MCP 地址，自动剥离内联令牌）；
//! 3. `owner/repo` 或 `https://github.com/owner/repo(/tree/...)` GitHub 技能仓库标识。

use std::fmt;

use serde_json::Value;

use super::Capability;
use crate::hub::parse_mcp_servers_json;

const SCRUBBED_PLACEHOLDER: &str = "<已移入下方加密密钥栏>";

/// 从粘贴文本中剥离出来的单个请求头密钥草稿（自定义 `Debug` 绝不打印明文）。
#[derive(Clone, PartialEq, Eq)]
pub struct ScrubbedSecretHeader {
    /// 请求头名称（如 `authorization`、`CONTEXT7_API_KEY`）。
    pub name: String,
    /// 提取出的密钥明文（仅写入 `InputState::masked(true)`，不落本地偏好）。
    pub secret: String,
    /// 是否自动附带 `Bearer ` 前缀。
    pub bearer: bool,
}

impl fmt::Debug for ScrubbedSecretHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScrubbedSecretHeader")
            .field("name", &self.name)
            .field("secret", &"<redacted>")
            .field("bearer", &self.bearer)
            .finish()
    }
}

/// 从 stdio `env` 中提取的环境变量草稿。
#[derive(Clone, PartialEq, Eq)]
pub struct ScrubbedEnvVar {
    /// 环境变量名。
    pub name: String,
    /// 环境变量值。
    pub secret: String,
}

impl fmt::Debug for ScrubbedEnvVar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScrubbedEnvVar")
            .field("name", &self.name)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// 识别出的单条远程 MCP 服务导入项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMcpPasteItem {
    /// 可选预设 ID。
    pub id: Option<String>,
    /// 显示名称。
    pub label: String,
    /// 已剥离敏感查询参数后的干净 URL；stdio 为空。
    pub url: String,
    /// stdio 启动命令。
    pub command: Option<String>,
    /// stdio 启动参数。
    pub args: Vec<String>,
    /// stdio 环境变量。
    pub env: Vec<ScrubbedEnvVar>,
    /// 已剥离出的加密请求头密钥列表。
    pub headers: Vec<ScrubbedSecretHeader>,
}

/// 智能粘贴识别结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecognizedPaste {
    /// 1 条或多条远程 HTTP MCP 服务（来自 JSON、裸 URL 或 `curl` 命令）。
    McpServers {
        /// 解析出的服务条目。
        items: Vec<ParsedMcpPasteItem>,
        /// 已脱敏的明文回填内容（当 `had_inline_secrets == true` 时用于立即覆盖粘贴框明文）。
        scrubbed_text: String,
        /// 原粘贴文本中是否含有已自动剥离的内联密钥。
        had_inline_secrets: bool,
    },
    /// GitHub 技能仓库地址（`owner/repo` 及可选子目录技能提示）。
    SkillRepository {
        /// 规范化 `owner/repo`（或带子路径以供 `skills-discover` 解析）。
        repository: String,
        /// 可选指定技能名提示。
        skill: Option<String>,
    },
}

fn is_secret_query_key(key: &str) -> bool {
    matches!(
        key.trim().to_ascii_lowercase().as_str(),
        "api_key"
            | "apikey"
            | "api-key"
            | "token"
            | "access_token"
            | "auth_token"
            | "key"
            | "secret"
            | "authorization"
    )
}

fn derive_label_from_url(url: &str) -> String {
    let without_scheme = url
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("MCP Server");
    let parts: Vec<&str> = host
        .split('.')
        .filter(|p| {
            !matches!(
                p.to_ascii_lowercase().as_str(),
                "" | "www"
                    | "mcp"
                    | "api"
                    | "docs"
                    | "com"
                    | "io"
                    | "ai"
                    | "dev"
                    | "app"
                    | "org"
                    | "net"
                    | "tech"
                    | "co"
            )
        })
        .collect();
    if let Some(core) = parts.first() {
        let mut chars = core.chars();
        if let Some(first) = chars.next() {
            return format!("{}{}", first.to_ascii_uppercase(), chars.as_str());
        }
    }
    host.to_string()
}

/// 从 URL 中剥离 `?api_key=...` / `?token=...` 等敏感查询参数，转为 `Authorization: Bearer` 请求头。
fn scrub_url_secrets(raw_url: &str) -> (String, Vec<ScrubbedSecretHeader>) {
    let trimmed = raw_url.trim().trim_matches(['"', '\'']);
    let (without_frag, frag) = match trimmed.split_once('#') {
        Some((u, f)) => (u, Some(f)),
        None => (trimmed, None),
    };
    let Some((base, query)) = without_frag.split_once('?') else {
        return (trimmed.to_string(), Vec::new());
    };

    let mut kept_params = Vec::new();
    let mut extracted = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            let val = v.trim();
            if is_secret_query_key(k) && !val.is_empty() && val != SCRUBBED_PLACEHOLDER {
                extracted.push(ScrubbedSecretHeader {
                    name: "authorization".into(),
                    secret: val.to_string(),
                    bearer: true,
                });
                continue;
            }
        }
        kept_params.push(pair);
    }

    let mut clean = base.to_string();
    if !kept_params.is_empty() {
        clean.push('?');
        clean.push_str(&kept_params.join("&"));
    }
    if let Some(f) = frag
        && !f.is_empty()
    {
        clean.push('#');
        clean.push_str(f);
    }
    (clean, extracted)
}

fn scrub_json_value(val: &mut Value) -> bool {
    let mut scrubbed = false;
    let Some(root_obj) = val.as_object_mut() else {
        return false;
    };
    let servers_obj = if root_obj.contains_key("mcpServers") {
        root_obj
            .get_mut("mcpServers")
            .and_then(Value::as_object_mut)
    } else if root_obj.contains_key("servers") {
        root_obj.get_mut("servers").and_then(Value::as_object_mut)
    } else {
        Some(root_obj)
    };
    let Some(map) = servers_obj else {
        return false;
    };
    for entry in map.values_mut() {
        let Some(obj) = entry.as_object_mut() else {
            continue;
        };
        for url_key in ["url", "httpUrl", "serverUrl"] {
            if let Some(raw_url) = obj.get(url_key).and_then(Value::as_str) {
                let (clean_url, url_secrets) = scrub_url_secrets(raw_url);
                if !url_secrets.is_empty() {
                    obj.insert(url_key.to_string(), Value::String(clean_url));
                    scrubbed = true;
                }
            }
        }
        if let Some(env) = obj.get_mut("env").and_then(Value::as_object_mut) {
            for value in env.values_mut() {
                if let Some(s) = value.as_str()
                    && !s.is_empty()
                    && !s.contains(SCRUBBED_PLACEHOLDER)
                {
                    *value = Value::String(SCRUBBED_PLACEHOLDER.to_string());
                    scrubbed = true;
                }
            }
        }
        if let Some(headers) = obj.get_mut("headers").and_then(Value::as_object_mut) {
            for hval in headers.values_mut() {
                if let Some(s) = hval.as_str()
                    && !s.trim().is_empty()
                    && !s.contains(SCRUBBED_PLACEHOLDER)
                {
                    *hval = Value::String(SCRUBBED_PLACEHOLDER.to_string());
                    scrubbed = true;
                }
            }
        }
    }
    scrubbed
}

fn parse_curl_or_raw_url(raw: &str) -> Option<(String, Vec<ScrubbedSecretHeader>)> {
    let trimmed = raw.trim();
    let mut url_found: Option<String> = None;
    let mut headers: Vec<ScrubbedSecretHeader> = Vec::new();

    if (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
        && !trimmed.chars().any(char::is_whitespace)
    {
        if is_github_repo_url(trimmed).is_some() {
            return None;
        }
        let (clean_url, url_headers) = scrub_url_secrets(trimmed);
        return Some((clean_url, url_headers));
    }

    // Support pasted `curl -H "Authorization: Bearer ..." https://.../mcp` snippets.
    if !trimmed.contains("http://") && !trimmed.contains("https://") {
        return None;
    }
    let tokens = tokenize_shell_like(trimmed);
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if matches!(tok, "-H" | "--header") && i + 1 < tokens.len() {
            if let Some((hname, hval)) = tokens[i + 1].split_once(':') {
                let name_clean = hname.trim().to_string();
                let val_clean = hval.trim();
                let lower = name_clean.to_ascii_lowercase();
                if !matches!(lower.as_str(), "content-type" | "accept" | "user-agent")
                    && !val_clean.is_empty()
                {
                    let (bearer, secret) = if lower == "authorization" {
                        if let Some(rest) = val_clean
                            .strip_prefix("Bearer ")
                            .or_else(|| val_clean.strip_prefix("bearer "))
                        {
                            (true, rest.trim().to_string())
                        } else {
                            (false, val_clean.to_string())
                        }
                    } else {
                        (false, val_clean.to_string())
                    };
                    if !secret.is_empty() {
                        headers.push(ScrubbedSecretHeader {
                            name: name_clean,
                            secret,
                            bearer,
                        });
                    }
                }
            }
            i += 2;
            continue;
        }
        if (tok.starts_with("https://") || tok.starts_with("http://"))
            && is_github_repo_url(tok).is_none()
        {
            url_found = Some(tok.to_string());
        }
        i += 1;
    }

    let url = url_found?;
    let (clean_url, mut url_headers) = scrub_url_secrets(&url);
    headers.append(&mut url_headers);
    Some((clean_url, headers))
}

fn tokenize_shell_like(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in input.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if matches!(ch, '"' | '\'') => quote = Some(ch),
            None if ch.is_whitespace() || ch == '\\' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn valid_gh_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_github_repo_url(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim().trim_end_matches('/').trim_end_matches(".git");
    let rest = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("github.com/"))?;
    let segs: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() < 2 || !valid_gh_segment(segs[0]) || !valid_gh_segment(segs[1]) {
        return None;
    }
    let owner_repo = format!("{}/{}", segs[0], segs[1]);
    if segs.len() >= 4 && segs[2] == "tree" {
        let subpath = segs[4..].join("/");
        if !subpath.is_empty() {
            let full = format!(
                "https://github.com/{owner_repo}/tree/{}/{}",
                segs[3], subpath
            );
            let skill_tail = segs.last().copied().map(str::to_string);
            return Some((full, skill_tail));
        }
    }
    Some((owner_repo, None))
}

fn parse_skill_repo_shorthand(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim();
    if let Some(parsed) = is_github_repo_url(trimmed) {
        return Some(parsed);
    }
    // Support `npx skills add owner/repo` or `skills add owner/repo --skill foo`.
    if trimmed.contains("skills ") && trimmed.contains('/') {
        let mut repo_found: Option<String> = None;
        let mut skill_found: Option<String> = None;
        let toks: Vec<&str> = trimmed.split_whitespace().collect();
        let mut idx = 0usize;
        while idx < toks.len() {
            if matches!(toks[idx], "--skill" | "-s") && idx + 1 < toks.len() {
                skill_found = Some(toks[idx + 1].trim_matches(['"', '\'']).to_string());
                idx += 2;
                continue;
            }
            let cand = toks[idx].trim_matches(['"', '\'']);
            if let Some((o, r)) = cand.split_once('/')
                && !r.contains('/')
                && valid_gh_segment(o)
                && valid_gh_segment(r)
            {
                repo_found = Some(format!("{o}/{r}"));
            }
            idx += 1;
        }
        if let Some(repo) = repo_found {
            return Some((repo, skill_found));
        }
    }
    if !trimmed.chars().any(char::is_whitespace)
        && let Some((owner, rest)) = trimmed.split_once('/')
    {
        let (repo, skill_opt) = match rest.split_once('@') {
            Some((r, sk)) if !sk.is_empty() => (r, Some(sk.to_string())),
            _ => (rest, None),
        };
        if !repo.contains('/') && valid_gh_segment(owner) && valid_gh_segment(repo) {
            return Some((format!("{owner}/{repo}"), skill_opt));
        }
    }
    None
}

/// 智能识别用户粘贴或输入的文本，并按当前页面能力（`Capability::Mcp` / `Capability::Skills`）严格隔离。
pub fn recognize_paste_input(
    raw: &str,
    default_capability: Capability,
) -> Result<RecognizedPaste, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(match default_capability {
            Capability::Skills => {
                "请粘贴 GitHub 技能仓库地址（owner/repo、https://github.com/owner/repo 或 npx skills add ...）"
            }
            Capability::Mcp => {
                "请粘贴 mcpServers JSON 配置或远程 MCP 地址（https://... / curl 命令）"
            }
        }
        .into());
    }

    // 1. JSON object (`mcpServers` / `servers` / `{ "<id>": { "url": ... } }`).
    if trimmed.starts_with('{') {
        if default_capability == Capability::Skills {
            return Err("这是 MCP 服务配置，请切换到「MCP 服务」页导入".into());
        }
        let mut json_val: Value =
            serde_json::from_str(trimmed).map_err(|e| format!("JSON 格式解析失败：{e}"))?;
        let parsed_reqs = parse_mcp_servers_json(trimmed, None, Vec::new())?;
        let mut items = Vec::with_capacity(parsed_reqs.len());
        let mut had_inline_secrets = false;
        for req in parsed_reqs {
            let (clean_url, mut url_secrets) = scrub_url_secrets(&req.url);
            let env = req
                .env
                .into_iter()
                .filter_map(|item| {
                    let secret = item.secret?;
                    (!secret.is_empty()).then_some(ScrubbedEnvVar {
                        name: item.name,
                        secret,
                    })
                })
                .collect::<Vec<_>>();
            let mut headers: Vec<ScrubbedSecretHeader> = req
                .auth_headers
                .into_iter()
                .filter_map(|h| {
                    let sec = h.secret?.trim().to_string();
                    if sec.is_empty() || sec == SCRUBBED_PLACEHOLDER {
                        return None;
                    }
                    Some(ScrubbedSecretHeader {
                        name: h.name,
                        secret: sec,
                        bearer: h.bearer,
                    })
                })
                .collect();
            headers.append(&mut url_secrets);
            if !headers.is_empty() || !env.is_empty() {
                had_inline_secrets = true;
            }
            items.push(ParsedMcpPasteItem {
                id: req.id,
                label: req.label,
                url: clean_url,
                command: req.command,
                args: req.args,
                env,
                headers,
            });
        }
        let scrubbed_changed = scrub_json_value(&mut json_val);
        let scrubbed_text = if scrubbed_changed {
            serde_json::to_string_pretty(&json_val).unwrap_or_else(|_| trimmed.to_string())
        } else {
            trimmed.to_string()
        };
        return Ok(RecognizedPaste::McpServers {
            items,
            scrubbed_text,
            had_inline_secrets: had_inline_secrets || scrubbed_changed,
        });
    }

    // 2. GitHub `owner/repo` or `https://github.com/owner/repo` skill repository.
    if let Some((repository, skill)) = parse_skill_repo_shorthand(trimmed) {
        if default_capability == Capability::Mcp {
            return Err("这是技能仓库地址，请切换到「技能库」页导入".into());
        }
        return Ok(RecognizedPaste::SkillRepository { repository, skill });
    }

    // 3. Raw `https://.../mcp` URL or `curl -H ... https://...` snippet.
    if let Some((clean_url, headers)) = parse_curl_or_raw_url(trimmed) {
        if default_capability == Capability::Skills {
            return Err("这是 MCP 服务配置，请切换到「MCP 服务」页导入".into());
        }
        let had_inline_secrets = !headers.is_empty();
        let label = derive_label_from_url(&clean_url);
        let item = ParsedMcpPasteItem {
            id: None,
            label,
            url: clean_url.clone(),
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            headers,
        };
        return Ok(RecognizedPaste::McpServers {
            items: vec![item],
            scrubbed_text: clean_url,
            had_inline_secrets,
        });
    }

    Err(match default_capability {
        Capability::Skills => {
            "未能识别技能仓库格式：请粘贴 owner/repo、https://github.com/owner/repo 或 npx skills add 命令"
        }
            Capability::Mcp => {
                "未能识别 MCP 配置格式：请粘贴 HTTP/stdio mcpServers JSON、HTTP(S) 地址或 curl 命令"
            }
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_mcp_servers_json_and_scrubs_inline_bearer_and_custom_secrets() {
        let raw = r#"{
          "mcpServers": {
            "github": {
              "url": "https://api.githubcopilot.com/mcp/",
              "headers": {
                "Authorization": "Bearer ghp_superSecretToken987654"
              }
            },
            "context7": {
              "url": "https://mcp.context7.com/mcp",
              "headers": {
                "CONTEXT7_API_KEY": "ctx7sk-1122334455"
              }
            }
          }
        }"#;

        let res = recognize_paste_input(raw, Capability::Mcp).expect("parse json");
        match res {
            RecognizedPaste::McpServers {
                items,
                scrubbed_text,
                had_inline_secrets,
            } => {
                assert!(had_inline_secrets);
                assert!(
                    !scrubbed_text.contains("ghp_superSecretToken987654")
                        && !scrubbed_text.contains("ctx7sk-1122334455"),
                    "scrubbed plaintext must never retain raw secrets: {scrubbed_text}"
                );
                assert_eq!(items.len(), 2);
                let gh = items
                    .iter()
                    .find(|i| i.id.as_deref() == Some("github"))
                    .expect("github");
                assert_eq!(gh.headers.len(), 1);
                assert!(gh.headers[0].bearer);
                assert_eq!(gh.headers[0].secret, "ghp_superSecretToken987654");
            }
            other => panic!("expected McpServers, got {other:?}"),
        }
    }

    #[test]
    fn recognizes_raw_mcp_url_and_curl_headers_while_scrubbing_tokens() {
        let url_with_key = "https://mcp.tavily.com/mcp/?api_key=tvly-secret-key-9999&mode=fast";
        let res = recognize_paste_input(url_with_key, Capability::Mcp).expect("parse url");
        match res {
            RecognizedPaste::McpServers {
                items,
                scrubbed_text,
                had_inline_secrets,
            } => {
                assert!(had_inline_secrets);
                assert_eq!(scrubbed_text, "https://mcp.tavily.com/mcp/?mode=fast");
                assert!(!scrubbed_text.contains("tvly-secret-key-9999"));
                assert_eq!(items[0].label, "Tavily");
                assert_eq!(items[0].headers[0].secret, "tvly-secret-key-9999");
                assert!(items[0].headers[0].bearer);
            }
            other => panic!("expected McpServers, got {other:?}"),
        }

        let curl_cmd =
            r#"curl -H "Authorization: Bearer exa_live_secret_123" https://mcp.exa.ai/mcp"#;
        let res2 = recognize_paste_input(curl_cmd, Capability::Mcp).expect("parse curl");
        match res2 {
            RecognizedPaste::McpServers {
                items,
                scrubbed_text,
                had_inline_secrets,
            } => {
                assert!(had_inline_secrets);
                assert_eq!(scrubbed_text, "https://mcp.exa.ai/mcp");
                assert_eq!(items[0].headers[0].secret, "exa_live_secret_123");
            }
            other => panic!("expected McpServers, got {other:?}"),
        }
    }

    #[test]
    fn recognizes_stdio_and_loopback_mcp_and_scrubs_env_values() {
        let raw = r#"{"mcpServers":{"computer-use":{
            "command":"computer-use","args":["--profile","default"],
            "env":{"API_TOKEN":"value with spaces"}
        }}}"#;
        let recognized = recognize_paste_input(raw, Capability::Mcp).expect("stdio");
        let RecognizedPaste::McpServers {
            items,
            scrubbed_text,
            had_inline_secrets,
        } = recognized
        else {
            panic!("expected MCP servers");
        };
        assert!(had_inline_secrets);
        assert!(!scrubbed_text.contains("value with spaces"));
        assert_eq!(items[0].command.as_deref(), Some("computer-use"));
        assert_eq!(items[0].args, ["--profile", "default"]);
        assert_eq!(items[0].env[0].name, "API_TOKEN");
        assert_eq!(items[0].env[0].secret, "value with spaces");

        let local = recognize_paste_input("http://127.0.0.1:17321/mcp", Capability::Mcp)
            .expect("loopback HTTP");
        let RecognizedPaste::McpServers { items, .. } = local else {
            panic!("expected loopback MCP");
        };
        assert_eq!(items[0].url, "http://127.0.0.1:17321/mcp");
    }

    #[test]
    fn recognizes_owner_repo_and_github_tree_urls_for_skills() {
        let shorthand =
            recognize_paste_input("obra/superpowers", Capability::Skills).expect("repo");
        assert_eq!(
            shorthand,
            RecognizedPaste::SkillRepository {
                repository: "obra/superpowers".into(),
                skill: None,
            }
        );

        let npx = recognize_paste_input(
            "npx skills add anthropics/skills --skill frontend-design",
            Capability::Skills,
        )
        .expect("npx");
        assert_eq!(
            npx,
            RecognizedPaste::SkillRepository {
                repository: "anthropics/skills".into(),
                skill: Some("frontend-design".into()),
            }
        );
    }

    #[test]
    fn strictly_isolates_mcp_and_skills_paste_recognition() {
        let mcp_json = r#"{"mcpServers":{"ctx":{"url":"https://mcp.context7.com/mcp"}}}"#;
        let err_json = recognize_paste_input(mcp_json, Capability::Skills)
            .expect_err("skills page must reject mcpServers JSON");
        assert!(err_json.contains("MCP 服务"), "unexpected err: {err_json}");

        let mcp_url = "https://mcp.context7.com/mcp";
        let err_url = recognize_paste_input(mcp_url, Capability::Skills)
            .expect_err("skills page must reject remote MCP URL");
        assert!(err_url.contains("MCP 服务"), "unexpected err: {err_url}");

        let err_npx = recognize_paste_input(
            "npx skills add anthropics/skills --skill frontend-design",
            Capability::Mcp,
        )
        .expect_err("mcp page must reject npx skills add");
        assert!(err_npx.contains("技能库"), "unexpected err: {err_npx}");

        let err_gh = recognize_paste_input("https://github.com/obra/superpowers", Capability::Mcp)
            .expect_err("mcp page must reject github skill repo");
        assert!(err_gh.contains("技能库"), "unexpected err: {err_gh}");
    }
}
