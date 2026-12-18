use std::path::Path;

use zenpie_agent::LocalHost;

use super::keys::AgentKeyStore;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentLaunchUiStatus {
    pub agent_id: String,
    pub binary: String,
    pub installed_profiles: Vec<String>,
    pub drifted_profiles: Vec<String>,
    pub launcher_active: bool,
    pub capability_granted: bool,
    pub has_api_key: bool,
}

impl AgentLaunchUiStatus {
    pub fn is_active(&self) -> bool {
        self.launcher_active
            && !self.installed_profiles.is_empty()
            && self.drifted_profiles.is_empty()
    }
}

pub fn effective_agent_key_id(plugin_id: &str, fallback_agent_id: &str) -> String {
    crate::agent_labels::auth_delivery_for(plugin_id)
        .map(|d| d.agent_key_id.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_agent_id.to_string())
}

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

#[derive(Debug, Clone, Copy)]
pub struct ManualLaunchCommandInput<'a> {
    pub agent_id: &'a str,
    pub zenpie_exe: Option<&'a Path>,
    pub zenpie_in_path: bool,
    pub is_windows: bool,
}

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

fn posix_arg_quote(arg: &str) -> String {
    if is_bare_safe_arg(arg) {
        arg.to_string()
    } else {
        zenpie_x::shell_wrapper::posix_single_quote(arg)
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
