//! 粘贴导入动作的通用返回解码与密钥脱敏结构（`matrix/paste.rs`）。
//!
//! 所有 MCP 配置格式（`mcpServers` JSON、HTTP/回环地址、`curl`、`claude mcp add`）与技能仓库格式
//! （`owner/repo`、GitHub URL、`npx skills add`）均由对应核心插件（`mcp-hub` / `skills-hub`）通过
//! `ui-decl#invoke-action`（`parse_mcp_import` / `parse_skill_import`）解析与脱敏，桌面端不内置任何协议或格式解析器。

use std::fmt;

use serde::Deserialize;
use serde_json::Value;

use super::Capability;

/// 从 `mcp-hub` 的 `parse_mcp_import` 动作结果中解码的单条密钥或环境变量（`Debug` 绝不打印明文）。
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct ParsedMcpSecret {
    /// `"header"` 或 `"env"`。
    #[serde(default = "default_secret_kind")]
    pub kind: String,
    /// 请求头名称或环境变量名。
    #[serde(default)]
    pub name: String,
    /// 是否为 `Bearer ` 请求头。
    #[serde(default)]
    pub bearer: bool,
    /// 提取出的密钥明文（仅放入掩码输入框并加密提交至网关 KeyPool）。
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

/// 从 `mcp-hub` 的 `parse_mcp_import` 动作结果中解码的单条 MCPs 条目。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ParsedMcpServerItem {
    /// 预设 ID（空字符串视为未指定）。
    #[serde(default)]
    pub id: String,
    /// 展示名称。
    #[serde(default)]
    pub label: String,
    /// `"http"` 或 `"stdio"`。
    #[serde(default)]
    pub transport: String,
    /// HTTP(S) 端点地址；stdio 为空。
    #[serde(default)]
    pub url: String,
    /// stdio 启动命令；HTTP 为空。
    #[serde(default)]
    pub command: String,
    /// stdio 启动参数。
    #[serde(default)]
    pub args: Vec<String>,
    /// 插件剥离出的密钥与环境变量草稿。
    #[serde(default)]
    pub secrets: Vec<ParsedMcpSecret>,
}

impl ParsedMcpServerItem {
    /// 非空预设 ID。
    pub fn id_opt(&self) -> Option<&str> {
        let s = self.id.trim();
        (!s.is_empty()).then_some(s)
    }

    /// 非空 stdio 启动命令。
    pub fn command_opt(&self) -> Option<&str> {
        let s = self.command.trim();
        (!s.is_empty()).then_some(s)
    }

    /// 展示用端点摘要（HTTP URL 或完整 stdio 命令行）。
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

/// `mcp-hub` `parse_mcp_import` 动作响应。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ParsedMcpImportResponse {
    /// 脱敏后的回填文本（当原文本包含明文密钥时用于覆盖文本框）。
    #[serde(default)]
    pub scrubbed_text: String,
    /// 是否存在已自动剥离的内联密钥。
    #[serde(default)]
    pub had_inline_secrets: bool,
    /// 解析出的全部 MCPs 条目。
    #[serde(default)]
    pub servers: Vec<ParsedMcpServerItem>,
}

/// `skills-hub` `parse_skill_import` 动作响应。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ParsedSkillImportResponse {
    /// 规范化 GitHub 仓库或树路径。
    pub repository: String,
    /// 可选指定技能名提示。
    #[serde(default)]
    pub skill: Option<String>,
}

/// 解码 `mcp-hub` `parse_mcp_import` 的 JSON 响应。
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

/// 解码 `skills-hub` `parse_skill_import` 的 JSON 响应。
pub fn decode_skill_import_response(value: &Value) -> Result<ParsedSkillImportResponse, String> {
    let parsed: ParsedSkillImportResponse =
        serde_json::from_value(value.clone()).map_err(|e| format!("解析插件返回格式无效：{e}"))?;
    if parsed.repository.trim().is_empty() {
        return Err("插件未识别到有效的技能仓库地址".into());
    }
    Ok(parsed)
}

/// 搜索栏轻提示：仅根据常见起始特征判断是否展示「一键打开粘贴导入」快捷按钮，不执行任何格式解析。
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
