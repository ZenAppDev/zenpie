use std::fmt;

use serde::Deserialize;
use zenpie_x::json::Value;

use super::Capability;
use crate::i18n::{HostKey, host_f, host_t};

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
    "header".into()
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

fn trimmed_opt(s: &str) -> Option<&str> {
    let t = s.trim();
    (!t.is_empty()).then_some(t)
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
        trimmed_opt(&self.id)
    }
    pub fn command_opt(&self) -> Option<&str> {
        trimmed_opt(&self.command)
    }

    pub fn endpoint(&self) -> String {
        match self.command_opt() {
            Some(cmd) if self.args.is_empty() => cmd.into(),
            Some(cmd) => std::iter::once(cmd)
                .chain(self.args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" "),
            None => self.url.clone(),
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
        zenpie_x::json::from_value(value.clone()).map_err(|e| {
            let detail = e.to_string();
            host_f(HostKey::MatrixParseInvalid, &[("detail", &detail)])
        })?;
    parsed.had_inline_secrets |= parsed.servers.iter().any(|s| !s.secrets.is_empty());
    if parsed.servers.is_empty() {
        return Err(host_t(HostKey::MatrixNoMcpFound).into());
    }
    Ok(parsed)
}

pub fn decode_skill_import_response(value: &Value) -> Result<ParsedSkillImportResponse, String> {
    let parsed: ParsedSkillImportResponse =
        zenpie_x::json::from_value(value.clone()).map_err(|e| {
            let detail = e.to_string();
            host_f(HostKey::MatrixParseInvalid, &[("detail", &detail)])
        })?;
    if parsed.repository.trim().is_empty() {
        return Err(host_t(HostKey::MatrixNoSkillRepoFound).into());
    }
    Ok(parsed)
}

pub fn looks_like_paste_shortcut(raw: &str, cap: Capability) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return false;
    }
    let l = t.to_ascii_lowercase();
    match cap {
        Capability::Mcp => {
            t.starts_with('{')
                || t.contains("://")
                || l.starts_with("claude mcp add ")
                || l.starts_with("curl ")
        }
        Capability::Skills => {
            t.contains("github.com/")
                || l.contains("skills add ")
                || (!t.chars().any(char::is_whitespace)
                    && t.matches('/').count() == 1
                    && !t.starts_with('/')
                    && !t.ends_with('/'))
        }
    }
}
