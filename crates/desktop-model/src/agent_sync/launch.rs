//! Declarative Agent launch status inspection and one-click manual launch command builder.
//!
//! Keeps all file reads (`agent-launchers.json`, `desktop-agent-keys.json`, Shell profiles, and
//! agent config files) off the CPUI render thread, and formats ready-to-run shell commands for
//! already-open terminals without ever displaying plaintext API keys in visible UI labels.

use std::path::{Path, PathBuf};

use serde_json::Value;
use zenpie_agent::LocalHost;
use zenpie_decl::AgentLaunchSpec;

use super::keys::AgentKeyStore;

/// Read-only UI snapshot of an agent's Shell wrapper & launcher state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentLaunchUiStatus {
    /// Logical agent id used in managed markers and `zenpie agent run <agent_id>`.
    pub agent_id: String,
    /// Bare executable name (e.g. `"my-tool"`).
    pub binary: String,
    /// Display paths of Shell profiles currently containing a valid managed block (e.g. `"~/.zshrc"`).
    pub installed_profiles: Vec<String>,
    /// Display paths of Shell profiles whose managed block drifted or became malformed.
    pub drifted_profiles: Vec<String>,
    /// Whether `<data-dir>/agent-launchers.json` currently has an active entry for this agent.
    pub launcher_active: bool,
    /// Whether the plugin has confirmed `capabilities.shell_wrapper == true`.
    pub capability_granted: bool,
    /// Whether a dedicated API key is currently cached in `desktop-agent-keys.json`.
    pub has_api_key: bool,
}

impl AgentLaunchUiStatus {
    /// Whether the Shell wrapper is active both in `agent-launchers.json` and at least one profile.
    pub fn is_active(&self) -> bool {
        self.launcher_active
            && !self.installed_profiles.is_empty()
            && self.drifted_profiles.is_empty()
    }
}

/// Resolve the effective `desktop-agent-keys.json` lookup id for `plugin_id`.
pub fn effective_agent_key_id(plugin_id: &str, fallback_agent_id: &str) -> String {
    crate::agent_labels::auth_delivery_for(plugin_id)
        .map(|d| d.agent_key_id.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_agent_id.to_string())
}

/// Inspect Shell wrapper & launcher state for `plugin_id` (returns `None` when the plugin does not
/// declare a `launch` spec). Safe to call on the background session thread.
pub fn inspect_agent_launch_ui_status(
    host: &LocalHost,
    data_dir: &Path,
    plugin_id: &str,
) -> Option<AgentLaunchUiStatus> {
    crate::agent_labels::launch_spec_for(plugin_id)?;
    let agent_id = crate::agent_labels::canonical_agent_key(plugin_id);
    if agent_id.is_empty() {
        return None;
    }
    let wrapper = host.inspect_shell_wrapper_status(plugin_id, &agent_id);
    let binary = crate::agent_labels::binary_for(plugin_id)
        .or_else(|| wrapper.probe_binaries.first().cloned())
        .unwrap_or_else(|| agent_id.clone());
    let key_id = effective_agent_key_id(plugin_id, &agent_id);
    let has_api_key = AgentKeyStore::in_data_dir(data_dir)
        .get(&key_id)
        .ok()
        .flatten()
        .is_some();

    Some(AgentLaunchUiStatus {
        agent_id,
        binary,
        installed_profiles: wrapper.installed_profiles,
        drifted_profiles: wrapper.drifted_profiles,
        launcher_active: wrapper.launcher_active,
        capability_granted: wrapper.capability_granted,
        has_api_key,
    })
}

/// Parameters for formatting a ready-to-run manual launch command for already-open terminals.
#[derive(Debug, Clone, Copy)]
pub struct ManualLaunchCommandInput<'a> {
    /// Validated declarative launch specification.
    pub spec: &'a AgentLaunchSpec,
    /// Bare executable name (e.g. `"my-tool"`).
    pub binary: &'a str,
    /// Real-time gateway inference base URL (e.g. `"http://127.0.0.1:3625"`).
    pub gateway_url: &'a str,
    /// Dedicated agent API key secret from `<data-dir>/desktop-agent-keys.json`.
    pub api_key: &'a str,
    /// Fallback effective model id from desktop UI policy if `config_path` has not been written yet.
    pub fallback_model: Option<&'a str>,
    /// User home directory for expanding `~/` and `$HOME/`.
    pub user_home: Option<&'a Path>,
    /// ZenPie data directory for expanding `$DATA_DIR/`.
    pub data_dir: &'a Path,
    /// Render PowerShell syntax when `true`, POSIX shell syntax when `false`.
    pub is_windows: bool,
}

/// Build a ready-to-run terminal command for already-open shells using real-time gateway URL,
/// agent API key, expanded `args` (e.g. `--settings`), and effective model (preferring the exact
/// plugin-formatted value stored in `config_path`'s `model_field`, falling back to `fallback_model`).
pub fn build_manual_launch_command(input: ManualLaunchCommandInput<'_>) -> Result<String, String> {
    input
        .spec
        .validate()
        .map_err(|e| format!("启动配置无效：{e}"))?;
    let binary = input.binary.trim();
    if !zenpie_x::shell_wrapper::is_valid_binary_name(binary) {
        return Err(format!("无效的可执行文件名 `{binary}`"));
    }

    let (url, v1) = normalize_gateway_urls(input.gateway_url);
    if (input.spec.uses_placeholder("url") || input.spec.uses_placeholder("v1")) && url.is_empty() {
        return Err("本地服务地址未就绪".into());
    }
    let key = input.api_key.trim();
    if input.spec.uses_placeholder("key") && key.is_empty() {
        return Err("尚未生成该工具的专属密钥，请先完成一次同步".into());
    }

    let expanded_config = input
        .spec
        .config_path
        .as_deref()
        .and_then(|raw| expand_virtual_path(raw, input.data_dir, input.user_home));
    let config_str = expanded_config
        .as_deref()
        .map(|p| {
            zenpie_x::strip_verbatim_prefix(p)
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_default();
    if input.spec.uses_placeholder("config") && config_str.is_empty() {
        return Err("无法解析配置文件路径".into());
    }

    let file_model = expanded_config
        .as_deref()
        .zip(input.spec.model_field.as_deref())
        .and_then(|(path, field)| read_model_from_jsonc_file(path, field));
    let effective_model = file_model
        .as_deref()
        .or_else(|| {
            input
                .fallback_model
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(str::to_string);

    let env_pairs: Vec<(String, String)> = input
        .spec
        .env
        .iter()
        .map(|(k, tmpl)| {
            (
                k.clone(),
                expand_template(tmpl, &url, &v1, key, &config_str),
            )
        })
        .collect();
    let mut args: Vec<String> = input
        .spec
        .args
        .iter()
        .map(|tmpl| expand_template(tmpl, &url, &v1, key, &config_str))
        .collect();
    if let (Some(flag), Some(model)) =
        (input.spec.model_flag.as_deref(), effective_model.as_deref())
    {
        args.push(flag.to_string());
        args.push(model.to_string());
    }

    if input.is_windows {
        let mut parts: Vec<String> = env_pairs
            .iter()
            .map(|(k, v)| format!("$env:{k}={}", ps_single_quote(v)))
            .collect();
        let mut invoke = format!("& {}", ps_single_quote(binary));
        for arg in &args {
            invoke.push(' ');
            invoke.push_str(&ps_arg_quote(arg));
        }
        parts.push(invoke);
        Ok(parts.join("; "))
    } else {
        let mut parts: Vec<String> = env_pairs
            .iter()
            .map(|(k, v)| format!("{k}={}", posix_single_quote(v)))
            .collect();
        parts.push(binary.to_string());
        for arg in &args {
            parts.push(posix_arg_quote(arg));
        }
        Ok(parts.join(" "))
    }
}

fn normalize_gateway_urls(raw: &str) -> (String, String) {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }
    let url = trimmed.strip_suffix("/v1").unwrap_or(trimmed).to_string();
    let v1 = format!("{url}/v1");
    (url, v1)
}

fn expand_template(tmpl: &str, url: &str, v1: &str, key: &str, config: &str) -> String {
    let mut out = String::with_capacity(tmpl.len() + 32);
    let bytes = tmpl.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{'
            && let Some(rel_end) = tmpl[i + 1..].find('}')
        {
            let name = &tmpl[i + 1..i + 1 + rel_end];
            let replacement = match name {
                "url" => Some(url),
                "v1" => Some(v1),
                "key" => Some(key),
                "config" => Some(config),
                _ => None,
            };
            if let Some(val) = replacement {
                out.push_str(val);
                i += rel_end + 2;
                continue;
            }
        }
        let ch = tmpl[i..].chars().next().unwrap_or_default();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn expand_virtual_path(raw: &str, data_dir: &Path, user_home: Option<&Path>) -> Option<PathBuf> {
    if let Some(rest) = raw
        .strip_prefix("~/")
        .or_else(|| raw.strip_prefix("~\\"))
        .or_else(|| raw.strip_prefix("$HOME/"))
        .or_else(|| raw.strip_prefix("$HOME\\"))
    {
        return Some(user_home?.join(rest));
    }
    if let Some(rest) = raw
        .strip_prefix("$CONFIG_DIR/")
        .or_else(|| raw.strip_prefix("$CONFIG_DIR\\"))
    {
        return Some(zenpie_x::default_os_config_dir(user_home?).join(rest));
    }
    if let Some(rest) = raw
        .strip_prefix("$DATA_DIR/")
        .or_else(|| raw.strip_prefix("$DATA_DIR\\"))
    {
        return Some(data_dir.join(rest));
    }
    if let Some(rest) = raw
        .strip_prefix("$APPDATA/")
        .or_else(|| raw.strip_prefix("$APPDATA\\"))
    {
        let base = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| user_home.map(|h| h.join("AppData/Roaming")))?;
        return Some(base.join(rest));
    }
    if let Some(rest) = raw
        .strip_prefix("$LOCALAPPDATA/")
        .or_else(|| raw.strip_prefix("$LOCALAPPDATA\\"))
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| user_home.map(|h| h.join("AppData/Local")))?;
        return Some(base.join(rest));
    }
    let p = PathBuf::from(raw);
    p.is_absolute().then_some(p)
}

fn read_model_from_jsonc_file(path: &Path, model_field: &str) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let cleaned = strip_jsonc(&raw);
    let parsed: Value = serde_json::from_str(&cleaned).ok()?;
    let mut cur = &parsed;
    for seg in model_field.split('.') {
        cur = cur.get(seg)?;
    }
    cur.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn strip_jsonc(raw: &str) -> String {
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let bytes = raw.as_bytes();
    let mut no_comments = String::with_capacity(raw.len());
    let mut i = 0usize;
    let mut in_str = false;
    let mut escaped = false;

    while i < bytes.len() {
        if in_str {
            let ch = raw[i..].chars().next().unwrap_or_default();
            no_comments.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if bytes[i] == b'"' {
            in_str = true;
            no_comments.push('"');
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        let ch = raw[i..].chars().next().unwrap_or_default();
        no_comments.push(ch);
        i += ch.len_utf8();
    }

    let cbytes = no_comments.as_bytes();
    let mut out = String::with_capacity(no_comments.len());
    let mut j = 0usize;
    in_str = false;
    escaped = false;
    while j < cbytes.len() {
        if in_str {
            let ch = no_comments[j..].chars().next().unwrap_or_default();
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            j += ch.len_utf8();
            continue;
        }
        if cbytes[j] == b'"' {
            in_str = true;
            out.push('"');
            j += 1;
            continue;
        }
        if cbytes[j] == b',' {
            let mut k = j + 1;
            while k < cbytes.len() && cbytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < cbytes.len() && (cbytes[k] == b'}' || cbytes[k] == b']') {
                j += 1;
                continue;
            }
        }
        let ch = no_comments[j..].chars().next().unwrap_or_default();
        out.push(ch);
        j += ch.len_utf8();
    }
    out
}

fn is_bare_safe_arg(arg: &str) -> bool {
    !arg.is_empty()
        && arg.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':' | b'@')
        })
}

fn posix_single_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn posix_arg_quote(arg: &str) -> String {
    if is_bare_safe_arg(arg) {
        arg.to_string()
    } else {
        posix_single_quote(arg)
    }
}

fn ps_single_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            out.push_str("''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn ps_arg_quote(arg: &str) -> String {
    if is_bare_safe_arg(arg) {
        arg.to_string()
    } else {
        ps_single_quote(arg)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn sample_spec() -> AgentLaunchSpec {
        let mut env = BTreeMap::new();
        env.insert("ACME_API_KEY".into(), "{key}".into());
        env.insert("ACME_BASE_URL".into(), "{url}".into());
        AgentLaunchSpec {
            env,
            args: vec!["--settings".into(), "{config}".into()],
            config_path: Some("~/.acme/zenpie-settings.json".into()),
            model_field: Some("model".into()),
            model_flag: Some("--model".into()),
            plain_args: vec!["remote-control".into()],
        }
    }

    #[test]
    fn manual_launch_command_prefers_config_file_model_and_formats_posix_and_windows() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let cfg = home.join(".acme/zenpie-settings.json");
        std::fs::create_dir_all(cfg.parent().expect("parent")).expect("mkdir");
        std::fs::write(
            &cfg,
            "// managed settings\n{\n  \"model\": \"zenpie/claude-sonnet-5-5:high\",\n}\n",
        )
        .expect("write cfg");

        let spec = sample_spec();
        let posix = build_manual_launch_command(ManualLaunchCommandInput {
            spec: &spec,
            binary: "acme",
            gateway_url: "http://127.0.0.1:3625/",
            api_key: "zpk_test_secret",
            fallback_model: Some("claude-sonnet-5-5"),
            user_home: Some(&home),
            data_dir: tmp.path(),
            is_windows: false,
        })
        .expect("posix cmd");

        assert!(posix.contains("ACME_API_KEY='zpk_test_secret'"));
        assert!(posix.contains("ACME_BASE_URL='http://127.0.0.1:3625'"));
        assert!(posix.contains("acme --settings "));
        assert!(posix.contains("--model zenpie/claude-sonnet-5-5:high"));

        let win = build_manual_launch_command(ManualLaunchCommandInput {
            spec: &spec,
            binary: "acme",
            gateway_url: "http://127.0.0.1:3625",
            api_key: "zpk_test_secret",
            fallback_model: Some("claude-sonnet-5-5"),
            user_home: Some(&home),
            data_dir: tmp.path(),
            is_windows: true,
        })
        .expect("win cmd");
        assert!(win.contains("$env:ACME_API_KEY='zpk_test_secret'"));
        assert!(win.contains("& 'acme' --settings "));
        assert!(win.contains("--model zenpie/claude-sonnet-5-5:high"));
    }

    #[test]
    fn manual_launch_command_falls_back_to_ui_model_when_config_missing_and_quotes_spaces() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("my home");
        let spec = sample_spec();

        let posix = build_manual_launch_command(ManualLaunchCommandInput {
            spec: &spec,
            binary: "acme",
            gateway_url: "http://127.0.0.1:3625",
            api_key: "zpk_secret",
            fallback_model: Some("deepseek-flash"),
            user_home: Some(&home),
            data_dir: tmp.path(),
            is_windows: false,
        })
        .expect("posix cmd");

        assert!(posix.contains(&format!(
            "--settings '{}'",
            home.join(".acme/zenpie-settings.json").display()
        )));
        assert!(posix.contains("--model deepseek-flash"));
    }
}
