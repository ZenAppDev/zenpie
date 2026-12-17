use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const AGENT_LAUNCHERS_FILE: &str = "agent-launchers.json";

pub const ALLOWED_LAUNCH_PLACEHOLDERS: &[&str] = &["url", "v1", "key", "config"];

const ALLOWED_VIRTUAL_PATH_PREFIXES: &[&str] = &[
    "~/",
    "$HOME/",
    "$CONFIG_DIR/",
    "$WORKSPACE/",
    "$DATA_DIR/",
    "$APPDATA/",
    "$LOCALAPPDATA/",
];

const fn schema_v1() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LaunchSpecError {
    #[error("非法的环境变量名 `{key}`（必须匹配 [A-Z][A-Z0-9_]*）")]
    InvalidEnvKey { key: String },

    #[error("字段 `{field}` 包含非法控制字符或 NUL 字节")]
    ControlChar { field: String },

    #[error(
        "字段 `{field}` 包含未允许的占位符 `{placeholder}`（仅支持 {{url}}/{{v1}}/{{key}}/{{config}}）"
    )]
    InvalidPlaceholder { field: String, placeholder: String },

    #[error("字段 `{field}` 引用了 {{config}}，但未声明 config_path")]
    MissingConfigPath { field: String },

    #[error("非法的 config_path `{path}`")]
    InvalidConfigPath { path: String },

    #[error("非法的 model_field `{field}`")]
    InvalidModelField { field: String },

    #[error("非法的 model_flag `{flag}`")]
    InvalidModelFlag { flag: String },

    #[error("非法的 plain_args 参数 `{arg}`")]
    InvalidPlainArg { arg: String },

    #[error("非法的启动器字段 `{field}`：{reason}")]
    InvalidEntryField { field: String, reason: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLaunchSpec {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_field: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_flag: Option<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plain_args: Vec<String>,
}

impl AgentLaunchSpec {
    pub fn validate(&self) -> Result<(), LaunchSpecError> {
        let has_config_path = self.config_path.as_deref().is_some_and(|p| !p.is_empty());

        if let Some(path) = &self.config_path {
            validate_config_path(path)?;
        }

        if let Some(field) = &self.model_field {
            validate_model_field(field)?;
        }

        if let Some(flag) = &self.model_flag {
            validate_model_flag(flag)?;
        }

        for (key, value) in &self.env {
            if !is_valid_env_key(key) {
                return Err(LaunchSpecError::InvalidEnvKey { key: key.clone() });
            }
            let field_name = format!("env.{key}");
            validate_template(&field_name, value, has_config_path)?;
        }

        for (idx, arg) in self.args.iter().enumerate() {
            let field_name = format!("args[{idx}]");
            validate_template(&field_name, arg, has_config_path)?;
        }

        for token in &self.plain_args {
            validate_plain_arg(token)?;
        }

        Ok(())
    }

    pub fn uses_placeholder(&self, placeholder: &str) -> bool {
        let needle = format!("{{{placeholder}}}");
        self.env.values().any(|v| v.contains(&needle))
            || self.args.iter().any(|a| a.contains(&needle))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLaunchersFile {
    #[serde(default = "schema_v1")]
    pub schema_version: u32,

    #[serde(default)]
    pub launchers: BTreeMap<String, AgentLauncherEntry>,
}

impl Default for AgentLaunchersFile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            launchers: BTreeMap::new(),
        }
    }
}

impl AgentLaunchersFile {
    pub fn find_case_insensitive(&self, id: &str) -> Option<&AgentLauncherEntry> {
        if let Some(entry) = self.launchers.get(id) {
            return Some(entry);
        }
        self.launchers
            .iter()
            .find(|(k, entry)| {
                k.eq_ignore_ascii_case(id) || entry.agent_id.eq_ignore_ascii_case(id)
            })
            .map(|(_, entry)| entry)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLauncherEntry {
    #[serde(default)]
    pub plugin_id: String,

    #[serde(default)]
    pub agent_id: String,

    #[serde(default)]
    pub binary: String,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probe_paths: Vec<String>,

    #[serde(default)]
    pub agent_key_id: String,

    #[serde(default)]
    pub gateway_url: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_field: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_flag: Option<String>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plain_args: Vec<String>,
}

impl AgentLauncherEntry {
    pub fn from_spec(
        plugin_id: impl Into<String>,
        agent_id: impl Into<String>,
        binary: impl Into<String>,
        probe_paths: Vec<String>,
        agent_key_id: impl Into<String>,
        gateway_url: impl Into<String>,
        spec: AgentLaunchSpec,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            agent_id: agent_id.into(),
            binary: binary.into(),
            probe_paths,
            agent_key_id: agent_key_id.into(),
            gateway_url: gateway_url.into(),
            config_path: spec.config_path,
            model_field: spec.model_field,
            model_flag: spec.model_flag,
            env: spec.env,
            args: spec.args,
            plain_args: spec.plain_args,
        }
    }

    pub fn to_spec(&self) -> AgentLaunchSpec {
        AgentLaunchSpec {
            env: self.env.clone(),
            args: self.args.clone(),
            config_path: self.config_path.clone(),
            model_field: self.model_field.clone(),
            model_flag: self.model_flag.clone(),
            plain_args: self.plain_args.clone(),
        }
    }

    pub fn validate(&self) -> Result<(), LaunchSpecError> {
        if self.agent_id.is_empty()
            || !self
                .agent_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || !self.agent_id.as_bytes()[0].is_ascii_alphanumeric()
        {
            return Err(LaunchSpecError::InvalidEntryField {
                field: "agent_id".into(),
                reason: "仅允许字母、数字、连字符或下划线，且以字母或数字开头".into(),
            });
        }
        if self.binary.is_empty()
            || self.binary.contains('/')
            || self.binary.contains('\\')
            || has_control_char(&self.binary)
            || !self
                .binary
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            || !self.binary.as_bytes()[0].is_ascii_alphanumeric()
        {
            return Err(LaunchSpecError::InvalidEntryField {
                field: "binary".into(),
                reason: "必须为不含路径分隔符的安全可执行文件名".into(),
            });
        }
        for (idx, p) in self.probe_paths.iter().enumerate() {
            if has_control_char(p) {
                return Err(LaunchSpecError::ControlChar {
                    field: format!("probe_paths[{idx}]"),
                });
            }
        }
        if has_control_char(&self.gateway_url) {
            return Err(LaunchSpecError::ControlChar {
                field: "gateway_url".into(),
            });
        }
        if has_control_char(&self.plugin_id) {
            return Err(LaunchSpecError::ControlChar {
                field: "plugin_id".into(),
            });
        }
        if has_control_char(&self.agent_key_id) {
            return Err(LaunchSpecError::ControlChar {
                field: "agent_key_id".into(),
            });
        }
        self.to_spec().validate()
    }
}

pub fn is_valid_env_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    match bytes {
        [] => false,
        [first, rest @ ..] => {
            first.is_ascii_uppercase()
                && rest
                    .iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
        }
    }
}

fn has_control_char(s: &str) -> bool {
    s.chars().any(|c| c == '\0' || c.is_control())
}

fn validate_template(
    field: &str,
    value: &str,
    has_config_path: bool,
) -> Result<(), LaunchSpecError> {
    if has_control_char(value) {
        return Err(LaunchSpecError::ControlChar {
            field: field.to_string(),
        });
    }
    let bytes = value.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end] != b'}' && bytes[end] != b'{' {
                    end += 1;
                }
                if end >= bytes.len() || bytes[end] != b'}' {
                    return Err(LaunchSpecError::InvalidPlaceholder {
                        field: field.to_string(),
                        placeholder: value[i..].to_string(),
                    });
                }
                let name = &value[start..end];
                if !ALLOWED_LAUNCH_PLACEHOLDERS.contains(&name) {
                    return Err(LaunchSpecError::InvalidPlaceholder {
                        field: field.to_string(),
                        placeholder: format!("{{{name}}}"),
                    });
                }
                if name == "config" && !has_config_path {
                    return Err(LaunchSpecError::MissingConfigPath {
                        field: field.to_string(),
                    });
                }
                i = end + 1;
            }
            b'}' => {
                return Err(LaunchSpecError::InvalidPlaceholder {
                    field: field.to_string(),
                    placeholder: "}".to_string(),
                });
            }
            _ => i += 1,
        }
    }
    Ok(())
}

fn validate_config_path(path: &str) -> Result<(), LaunchSpecError> {
    if path.is_empty() {
        return Err(LaunchSpecError::InvalidConfigPath {
            path: path.to_string(),
        });
    }
    if has_control_char(path) {
        return Err(LaunchSpecError::ControlChar {
            field: "config_path".to_string(),
        });
    }
    if !ALLOWED_VIRTUAL_PATH_PREFIXES
        .iter()
        .any(|prefix| path.starts_with(prefix))
        || path.contains('*')
        || path.split(['/', '\\']).any(|seg| seg == "..")
    {
        return Err(LaunchSpecError::InvalidConfigPath {
            path: path.to_string(),
        });
    }
    Ok(())
}

fn validate_model_field(field: &str) -> Result<(), LaunchSpecError> {
    if field.is_empty() {
        return Err(LaunchSpecError::InvalidModelField {
            field: field.to_string(),
        });
    }
    if has_control_char(field) {
        return Err(LaunchSpecError::ControlChar {
            field: "model_field".to_string(),
        });
    }
    if field
        .split('.')
        .any(|seg| seg.is_empty() || seg.chars().any(char::is_whitespace))
    {
        return Err(LaunchSpecError::InvalidModelField {
            field: field.to_string(),
        });
    }
    Ok(())
}

fn validate_model_flag(flag: &str) -> Result<(), LaunchSpecError> {
    if has_control_char(flag) {
        return Err(LaunchSpecError::ControlChar {
            field: "model_flag".to_string(),
        });
    }
    let trimmed = flag.trim_start_matches('-');
    if !flag.starts_with('-')
        || flag.len() > 64
        || trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        || !trimmed.as_bytes()[0].is_ascii_alphanumeric()
    {
        return Err(LaunchSpecError::InvalidModelFlag {
            flag: flag.to_string(),
        });
    }
    Ok(())
}

fn validate_plain_arg(arg: &str) -> Result<(), LaunchSpecError> {
    if has_control_char(arg) {
        return Err(LaunchSpecError::ControlChar {
            field: "plain_args".to_string(),
        });
    }
    if arg.is_empty()
        || arg.len() > 128
        || !arg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'))
    {
        return Err(LaunchSpecError::InvalidPlainArg {
            arg: arg.to_string(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> AgentLaunchSpec {
        let mut env = BTreeMap::new();
        env.insert("ACME_API_KEY".into(), "{key}".into());
        env.insert("ACME_BASE_URL".into(), "{url}".into());
        env.insert("ACME_OPENAI_URL".into(), "{v1}".into());
        AgentLaunchSpec {
            env,
            args: vec!["--settings".into(), "{config}".into()],
            config_path: Some("~/.acme-cli/zenpie-settings.json".into()),
            model_field: Some("model".into()),
            model_flag: Some("--model".into()),
            plain_args: vec![
                "remote-control".into(),
                "--remote-control".into(),
                "-remote-control".into(),
            ],
        }
    }

    #[test]
    fn valid_launch_spec_passes_and_roundtrips_json() {
        let spec = sample_spec();
        spec.validate().expect("valid spec");
        assert!(spec.uses_placeholder("key"));
        assert!(spec.uses_placeholder("config"));

        let json = serde_json::to_string(&spec).expect("serialize");
        let parsed: AgentLaunchSpec = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, spec);
    }

    #[test]
    fn rejects_invalid_env_keys_placeholders_control_chars_flags_and_plain_args() {
        let mut bad_key = sample_spec();
        bad_key.env.insert("lower_key".into(), "x".into());
        assert!(matches!(
            bad_key.validate(),
            Err(LaunchSpecError::InvalidEnvKey { .. })
        ));

        let mut digit_key = sample_spec();
        digit_key.env.insert("1BAD".into(), "x".into());
        assert!(matches!(
            digit_key.validate(),
            Err(LaunchSpecError::InvalidEnvKey { .. })
        ));

        let mut bad_placeholder = sample_spec();
        bad_placeholder
            .env
            .insert("ACME_OTHER".into(), "{secret}".into());
        assert!(matches!(
            bad_placeholder.validate(),
            Err(LaunchSpecError::InvalidPlaceholder { .. })
        ));

        let mut unclosed = sample_spec();
        unclosed.args.push("{url".into());
        assert!(matches!(
            unclosed.validate(),
            Err(LaunchSpecError::InvalidPlaceholder { .. })
        ));

        let mut stray_close = sample_spec();
        stray_close.args.push("foo}".into());
        assert!(matches!(
            stray_close.validate(),
            Err(LaunchSpecError::InvalidPlaceholder { .. })
        ));

        let mut missing_cfg = sample_spec();
        missing_cfg.config_path = None;
        assert!(matches!(
            missing_cfg.validate(),
            Err(LaunchSpecError::MissingConfigPath { .. })
        ));

        let mut traversal_cfg = sample_spec();
        traversal_cfg.config_path = Some("~/../etc/passwd".into());
        assert!(matches!(
            traversal_cfg.validate(),
            Err(LaunchSpecError::InvalidConfigPath { .. })
        ));

        let mut bad_flag = sample_spec();
        bad_flag.model_flag = Some("model".into());
        assert!(matches!(
            bad_flag.validate(),
            Err(LaunchSpecError::InvalidModelFlag { .. })
        ));

        let mut dash_only_flag = sample_spec();
        dash_only_flag.model_flag = Some("--".into());
        assert!(matches!(
            dash_only_flag.validate(),
            Err(LaunchSpecError::InvalidModelFlag { .. })
        ));

        let mut eq_flag = sample_spec();
        eq_flag.model_flag = Some("--model=foo".into());
        assert!(matches!(
            eq_flag.validate(),
            Err(LaunchSpecError::InvalidModelFlag { .. })
        ));

        let mut bad_plain = sample_spec();
        bad_plain.plain_args.push("bad arg; rm -rf".into());
        assert!(matches!(
            bad_plain.validate(),
            Err(LaunchSpecError::InvalidPlainArg { .. })
        ));

        let mut nul_env = sample_spec();
        nul_env.env.insert("ACME_NUL".into(), "abc\0def".into());
        assert!(matches!(
            nul_env.validate(),
            Err(LaunchSpecError::ControlChar { .. })
        ));

        let mut newline_arg = sample_spec();
        newline_arg.args.push("line1\nline2".into());
        assert!(matches!(
            newline_arg.validate(),
            Err(LaunchSpecError::ControlChar { .. })
        ));
    }

    #[test]
    fn launchers_file_roundtrips_and_supports_case_insensitive_lookup() {
        let mut file = AgentLaunchersFile::default();
        let entry = AgentLauncherEntry::from_spec(
            "agent-acme",
            "acme",
            "acme",
            vec!["~/.local/bin/acme".into()],
            "acme",
            "http://127.0.0.1:3625",
            sample_spec(),
        );
        entry.validate().expect("valid entry");
        file.launchers.insert("acme".into(), entry.clone());

        let json = serde_json::to_string_pretty(&file).expect("serialize");
        let parsed: AgentLaunchersFile = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed.schema_version, 1);
        assert_eq!(parsed.find_case_insensitive("acme"), Some(&entry));
        assert_eq!(parsed.find_case_insensitive("ACME"), Some(&entry));
        assert_eq!(parsed.find_case_insensitive("unknown"), None);
    }
}
