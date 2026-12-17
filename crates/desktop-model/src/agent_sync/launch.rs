//! Declarative Agent launch status inspection and zero-secret manual launch command builder.
//!
//! Keeps all file reads (`agent-launchers.json`, `desktop-agent-keys.json`, and Shell profiles)
//! off the CPUI render thread, and formats `zenpie agent run <agent_id>` commands for already-open
//! terminals so plaintext API keys never enter clipboards, shell history, or visible UI labels.

use std::path::Path;

use zenpie_agent::LocalHost;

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

/// Parameters for formatting a zero-secret manual launch command (`zenpie agent run <agent_id>`).
#[derive(Debug, Clone, Copy)]
pub struct ManualLaunchCommandInput<'a> {
    /// Logical agent id registered in `agent-launchers.json` (e.g. `"agy"`).
    pub agent_id: &'a str,
    /// Resolved path to the `zenpie` binary, used when `zenpie` is not available on `PATH`.
    pub zenpie_exe: Option<&'a Path>,
    /// Whether `zenpie` CLI is already installed and resolvable via `PATH`.
    pub zenpie_in_path: bool,
    /// Render PowerShell syntax when `true`, POSIX shell syntax when `false`.
    pub is_windows: bool,
}

/// Build a zero-secret terminal command (`zenpie agent run <agent_id>`) for already-open shells.
///
/// At runtime `zenpie agent run` reads `agent-launchers.json` and the `0600` agent key store
/// internally and injects env vars/flags directly into the child process, keeping API keys out of
/// clipboards, shell history, and terminal scrollback.
pub fn build_manual_launch_command(input: ManualLaunchCommandInput<'_>) -> Result<String, String> {
    let agent_id = input.agent_id.trim();
    if !zenpie_x::shell_wrapper::is_valid_agent_id(agent_id) {
        return Err(format!("无效的工具标识 `{agent_id}`"));
    }

    if input.zenpie_in_path {
        return Ok(format!("zenpie agent run {agent_id}"));
    }

    let exe = input
        .zenpie_exe
        .ok_or_else(|| "无法定位 ZenPie 可执行文件路径".to_string())?;
    let clean_exe = zenpie_x::strip_verbatim_prefix(exe);
    let exe_str = clean_exe
        .to_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(|c| c == '\0' || c.is_control()))
        .ok_or_else(|| "无效的 ZenPie 可执行文件路径".to_string())?;

    if input.is_windows {
        Ok(format!(
            "& {} agent run {agent_id}",
            ps_single_quote(exe_str)
        ))
    } else {
        Ok(format!("{} agent run {agent_id}", posix_arg_quote(exe_str)))
    }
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn manual_launch_command_prefers_short_zenpie_when_in_path_and_never_embeds_secrets() {
        let posix = build_manual_launch_command(ManualLaunchCommandInput {
            agent_id: "agy",
            zenpie_exe: Some(Path::new("/Applications/ZenPie.app/Contents/MacOS/zenpie")),
            zenpie_in_path: true,
            is_windows: false,
        })
        .expect("posix short cmd");
        assert_eq!(posix, "zenpie agent run agy");

        let win = build_manual_launch_command(ManualLaunchCommandInput {
            agent_id: "agy",
            zenpie_exe: Some(Path::new(r"C:\Program Files\ZenPie\zenpie.exe")),
            zenpie_in_path: true,
            is_windows: true,
        })
        .expect("win short cmd");
        assert_eq!(win, "zenpie agent run agy");
    }

    #[test]
    fn manual_launch_command_uses_quoted_exe_path_when_cli_not_in_path() {
        let bare = build_manual_launch_command(ManualLaunchCommandInput {
            agent_id: "claude-code",
            zenpie_exe: Some(Path::new("/Applications/ZenPie.app/Contents/MacOS/zenpie")),
            zenpie_in_path: false,
            is_windows: false,
        })
        .expect("posix bare path");
        assert_eq!(
            bare,
            "/Applications/ZenPie.app/Contents/MacOS/zenpie agent run claude-code"
        );

        let spaced = build_manual_launch_command(ManualLaunchCommandInput {
            agent_id: "agy",
            zenpie_exe: Some(Path::new("/Users/my user/ZenPie's App/zenpie")),
            zenpie_in_path: false,
            is_windows: false,
        })
        .expect("posix spaced path");
        assert_eq!(
            spaced,
            "'/Users/my user/ZenPie'\\''s App/zenpie' agent run agy"
        );

        let win = build_manual_launch_command(ManualLaunchCommandInput {
            agent_id: "agy",
            zenpie_exe: Some(Path::new(r"C:\Program Files\ZenPie\zenpie.exe")),
            zenpie_in_path: false,
            is_windows: true,
        })
        .expect("win path");
        assert_eq!(win, r"& 'C:\Program Files\ZenPie\zenpie.exe' agent run agy");
    }

    #[test]
    fn manual_launch_command_rejects_invalid_agent_id_and_missing_exe() {
        assert!(
            build_manual_launch_command(ManualLaunchCommandInput {
                agent_id: "bad;id",
                zenpie_exe: None,
                zenpie_in_path: true,
                is_windows: false,
            })
            .is_err()
        );
        assert!(
            build_manual_launch_command(ManualLaunchCommandInput {
                agent_id: "agy",
                zenpie_exe: None,
                zenpie_in_path: false,
                is_windows: false,
            })
            .is_err()
        );
    }
}
