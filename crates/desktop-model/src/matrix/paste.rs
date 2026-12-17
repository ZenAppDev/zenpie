





use std::fmt;

use serde::Deserialize;
use serde_json::Value;

use super::Capability;


#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct ParsedMcpSecret {
    
    #[serde(default = "default_secret_kind")]
    pub kind: String,
    
    #[serde(default)]
    pub name: String,
    
    #[serde(default)]
    pub bearer: bool,
    
    #[serde(default)]
    pub value: String,
}

fn default_secret_kind() -> String {
    "header".to_string()
}

impl fmt::Debug for ParsedMcpSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParsedMcpSecret")
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("bearer", &self.bearer)
            .field("value", &"<redacted>")
            .finish()
    }
}


#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ParsedMcpServerItem {
    
    #[serde(default)]
    pub id: String,
    
    #[serde(default)]
    pub label: String,
    
    #[serde(default)]
    pub transport: String,
    
    #[serde(default)]
    pub url: String,
    
    #[serde(default)]
    pub command: String,
    
    #[serde(default)]
    pub args: Vec<String>,
    
    #[serde(default)]
    pub secrets: Vec<ParsedMcpSecret>,
}

impl ParsedMcpServerItem {
    
    pub fn id_opt(&self) -> Option<&str> {
        let s = self.id.trim();
        (!s.is_empty()).then_some(s)
    }

    
    pub fn command_opt(&self) -> Option<&str> {
        let s = self.command.trim();
        (!s.is_empty()).then_some(s)
    }

    
    pub fn endpoint(&self) -> String {
        if let Some(cmd) = self.command_opt() {
            std::iter::once(cmd.to_string())
                .chain(self.args.iter().cloned())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            self.url.clone()
        }
    }
}


#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ParsedMcpImportResponse {
    
    #[serde(default)]
    pub scrubbed_text: String,
    
    #[serde(default)]
    pub had_inline_secrets: bool,
    
    #[serde(default)]
    pub servers: Vec<ParsedMcpServerItem>,
}


#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ParsedSkillImportResponse {
    
    pub repository: String,
    
    #[serde(default)]
    pub skill: Option<String>,
}


pub fn decode_mcp_import_response(value: &Value) -> Result<ParsedMcpImportResponse, String> {
    let mut parsed: ParsedMcpImportResponse =
        serde_json::from_value(value.clone()).map_err(|e| format!("解析插件返回格式无效：{e}"))?;
    if !parsed.had_inline_secrets && parsed.servers.iter().any(|s| !s.secrets.is_empty()) {
        parsed.had_inline_secrets = true;
    }
    if parsed.servers.is_empty() {
        return Err("插件未识别到可导入的 MCPs 条目".into());
    }
    Ok(parsed)
}


pub fn decode_skill_import_response(value: &Value) -> Result<ParsedSkillImportResponse, String> {
    let parsed: ParsedSkillImportResponse =
        serde_json::from_value(value.clone()).map_err(|e| format!("解析插件返回格式无效：{e}"))?;
    if parsed.repository.trim().is_empty() {
        return Err("插件未识别到有效的技能仓库地址".into());
    }
    Ok(parsed)
}


pub fn looks_like_paste_shortcut(raw: &str, cap: Capability) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    match cap {
        Capability::Mcp => {
            trimmed.starts_with('{')
                || trimmed.contains("://")
                || trimmed.to_ascii_lowercase().starts_with("claude mcp add ")
                || trimmed.to_ascii_lowercase().starts_with("curl ")
        }
        Capability::Skills => {
            trimmed.contains("github.com/")
                || trimmed.to_ascii_lowercase().contains("skills add ")
                || (!trimmed.chars().any(char::is_whitespace)
                    && trimmed.matches('/').count() == 1
                    && !trimmed.starts_with('/')
                    && !trimmed.ends_with('/'))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn decodes_mcp_import_response_and_redacts_secret_debug() {
        let raw = json!({
            "scrubbed_text": "{\"mcpServers\":{\"gh\":{\"command\":\"npx\"}}}",
            "servers": [{
                "id": "gh",
                "label": "GitHub",
                "transport": "stdio",
                "url": "",
                "command": "npx",
                "args": ["-y", "@modelcontextprotocol/server-github"],
                "secrets": [{
                    "kind": "env",
                    "name": "GITHUB_TOKEN",
                    "bearer": false,
                    "value": "ghp_super_secret_123"
                }]
            }]
        });
        let decoded = decode_mcp_import_response(&raw).expect("decode");
        assert!(decoded.had_inline_secrets);
        assert_eq!(decoded.servers.len(), 1);
        assert_eq!(decoded.servers[0].id_opt(), Some("gh"));
        assert_eq!(
            decoded.servers[0].endpoint(),
            "npx -y @modelcontextprotocol/server-github"
        );
        let dbg = format!("{:?}", decoded.servers[0].secrets[0]);
        assert!(!dbg.contains("ghp_super_secret_123"));
        assert!(dbg.contains("<redacted>"));
    }

    #[test]
    fn decodes_skill_import_response_and_rejects_empty_repo() {
        let ok = decode_skill_import_response(&json!({
            "repository": "anthropics/skills",
            "skill": "frontend-design"
        }))
        .expect("decode skill");
        assert_eq!(ok.repository, "anthropics/skills");
        assert_eq!(ok.skill.as_deref(), Some("frontend-design"));

        assert!(decode_skill_import_response(&json!({"repository": "  "})).is_err());
    }

    #[test]
    fn paste_shortcut_heuristics_stay_minimal_and_capability_scoped() {
        assert!(looks_like_paste_shortcut(
            "https://mcp.example.com/mcp",
            Capability::Mcp
        ));
        assert!(looks_like_paste_shortcut(
            "{\"mcpServers\":{}}",
            Capability::Mcp
        ));
        assert!(looks_like_paste_shortcut(
            "claude mcp add demo -- uvx foo",
            Capability::Mcp
        ));
        assert!(!looks_like_paste_shortcut("context7", Capability::Mcp));

        assert!(looks_like_paste_shortcut(
            "anthropics/skills",
            Capability::Skills
        ));
        assert!(looks_like_paste_shortcut(
            "npx skills add anthropics/skills",
            Capability::Skills
        ));
        assert!(!looks_like_paste_shortcut("rust", Capability::Skills));
    }
}
