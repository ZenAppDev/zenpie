//! Synchronous ultra-fast `zenpie agent run|env` CLI launcher.
//!
//! Runs directly on the main thread BEFORE Tokio runtime or GUI initialization. Reads
//! `<home>/data/agent-launchers.json` (no secrets), `<home>/data/desktop-agent-keys.json`
//! (0600 secret store), and the agent's config file, then either replaces the current process
//! via `exec` (Unix) or spawns + forwards exit code (Windows).

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use serde::Deserialize;
use serde_json::Value;
use zenpie_api::{AgentLauncherEntry, AgentLaunchersFile};
use zenpie_x::dirs::Dirs;
use zenpie_x::shell_wrapper::{exec_or_run, find_real_binary_with};

const AGENT_KEYS_FILE: &str = "desktop-agent-keys.json";
const EXIT_COMMAND_NOT_FOUND: u8 = 127;

#[derive(Debug, Subcommand)]
pub(crate) enum AgentCommand {
    /// 启动受管 AI 工具并按需注入网关环境变量与模型参数（无异步运行时开销）。
    #[command(disable_help_flag = true, disable_version_flag = true)]
    Run {
        /// Agent 标识。
        id: String,
        /// 原样透传给目标 AI 工具的全部参数（含 `--help` 等连字符参数）。
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// 输出当前 Agent 生效的环境变量与启动参数（供 PowerShell 包装函数消费）。
    Env {
        /// Agent 标识。
        id: String,
    },
}

#[derive(Debug, Default, Deserialize)]
struct StoredAgentKey {
    #[serde(default)]
    secret: String,
}

#[derive(Debug, Default, Deserialize)]
struct AgentKeyStoreFile {
    #[serde(default)]
    agents: BTreeMap<String, StoredAgentKey>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveLaunch {
    bin_path: Option<PathBuf>,
    env: Vec<(String, String)>,
    pre_args: Vec<String>,
    model_flag: Option<String>,
    model: Option<String>,
    plain_args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LaunchResolution {
    Active(ActiveLaunch),
    Passthrough { bin_path: Option<PathBuf> },
}

pub(crate) fn run_agent_command(home: Option<&PathBuf>, command: AgentCommand) -> ExitCode {
    let dirs = match super::dirs(home) {
        Ok(d) => d,
        Err(e) => return super::fail(e),
    };
    let user_home = zenpie_x::dirs::home_dir();
    let path_env = std::env::var_os("PATH");
    let self_exe = std::env::current_exe().ok();

    match command {
        AgentCommand::Run { id, args } => run_agent(
            &dirs,
            user_home.as_deref(),
            path_env.as_deref(),
            self_exe.as_deref(),
            &id,
            &args,
        ),
        AgentCommand::Env { id } => {
            let output = format_agent_env(
                &dirs,
                user_home.as_deref(),
                path_env.as_deref(),
                self_exe.as_deref(),
                &id,
            );
            if !output.is_empty() {
                print!("{output}");
            }
            ExitCode::SUCCESS
        }
    }
}

fn run_agent(
    dirs: &Dirs,
    user_home: Option<&Path>,
    path_env: Option<&OsStr>,
    self_exe: Option<&Path>,
    id: &str,
    user_args: &[OsString],
) -> ExitCode {
    let resolution = resolve_launch(dirs, user_home, path_env, self_exe, id, Some(user_args));
    match resolution {
        LaunchResolution::Active(active) => {
            let Some(bin_path) = active.bin_path else {
                eprintln!("zenpie: 未找到可执行文件 `{id}`");
                return ExitCode::from(EXIT_COMMAND_NOT_FOUND);
            };
            let final_args = build_final_args(
                &active.pre_args,
                active.model_flag.as_deref(),
                active.model.as_deref(),
                user_args,
            );
            exec_with_exit_code(&bin_path, &final_args, &active.env)
        }
        LaunchResolution::Passthrough { bin_path } => {
            let Some(bin_path) = bin_path else {
                eprintln!("zenpie: 未找到可执行文件 `{id}`");
                return ExitCode::from(EXIT_COMMAND_NOT_FOUND);
            };
            let empty_env: [(String, String); 0] = [];
            exec_with_exit_code(&bin_path, user_args, &empty_env)
        }
    }
}

fn exec_with_exit_code(
    bin_path: &Path,
    args: &[OsString],
    env_overrides: &[(String, String)],
) -> ExitCode {
    match exec_or_run(bin_path, args, env_overrides) {
        Ok(code) => ExitCode::from((code & 0xff) as u8),
        Err(e) => {
            eprintln!("zenpie: 启动 `{}` 失败：{e}", bin_path.display());
            ExitCode::FAILURE
        }
    }
}

fn format_agent_env(
    dirs: &Dirs,
    user_home: Option<&Path>,
    path_env: Option<&OsStr>,
    self_exe: Option<&Path>,
    id: &str,
) -> String {
    let LaunchResolution::Active(active) =
        resolve_launch(dirs, user_home, path_env, self_exe, id, None)
    else {
        return String::new();
    };
    let mut out = String::new();
    for (k, v) in &active.env {
        out.push_str(k);
        out.push('=');
        out.push_str(v);
        out.push('\n');
    }
    for arg in &active.pre_args {
        out.push_str("arg=");
        out.push_str(arg);
        out.push('\n');
    }
    if let Some(flag) = &active.model_flag {
        out.push_str("model_flag=");
        out.push_str(flag);
        out.push('\n');
    }
    if let Some(model) = &active.model {
        out.push_str("model=");
        out.push_str(model);
        out.push('\n');
    }
    for plain in &active.plain_args {
        out.push_str("plain_arg=");
        out.push_str(plain);
        out.push('\n');
    }
    if let Some(bin) = &active.bin_path
        && let Some(bin_str) = bin.to_str()
    {
        out.push_str("binary=");
        out.push_str(bin_str);
        out.push('\n');
    }
    out
}

fn resolve_launch(
    dirs: &Dirs,
    user_home: Option<&Path>,
    path_env: Option<&OsStr>,
    self_exe: Option<&Path>,
    id: &str,
    user_args: Option<&[OsString]>,
) -> LaunchResolution {
    let Some(entry) = load_launcher_entry(dirs, id) else {
        let bin_path = find_real_binary_with(id, &[], path_env, user_home, self_exe);
        return LaunchResolution::Passthrough { bin_path };
    };

    let bin_name = if entry.binary.is_empty() {
        id
    } else {
        entry.binary.as_str()
    };
    let bin_path =
        find_real_binary_with(bin_name, &entry.probe_paths, path_env, user_home, self_exe);

    if entry.validate().is_err() {
        return LaunchResolution::Passthrough { bin_path };
    }

    if let Some(uargs) = user_args
        && matches_plain_args(uargs, &entry.plain_args)
    {
        return LaunchResolution::Passthrough { bin_path };
    }

    let (expanded_config_str, active_model) =
        match resolve_config_and_model(&entry, dirs, user_home) {
            Some(pair) => pair,
            None => return LaunchResolution::Passthrough { bin_path },
        };

    let spec = entry.to_spec();
    let needs_key = spec.uses_placeholder("key");
    let key_lookup_id = if entry.agent_key_id.is_empty() {
        entry.agent_id.as_str()
    } else {
        entry.agent_key_id.as_str()
    };
    let secret = load_agent_secret(dirs, key_lookup_id);
    if needs_key && secret.is_none() {
        return LaunchResolution::Passthrough { bin_path };
    }
    let key_str = secret.as_deref().unwrap_or("");

    let (url, v1) = normalize_gateway_urls(&entry.gateway_url);
    if (spec.uses_placeholder("url") || spec.uses_placeholder("v1")) && url.is_empty() {
        return LaunchResolution::Passthrough { bin_path };
    }

    let config_str = expanded_config_str.as_deref().unwrap_or("");
    if spec.uses_placeholder("config") && config_str.is_empty() {
        return LaunchResolution::Passthrough { bin_path };
    }

    let env: Vec<(String, String)> = entry
        .env
        .iter()
        .map(|(k, tmpl)| {
            (
                k.clone(),
                expand_template(tmpl, &url, &v1, key_str, config_str),
            )
        })
        .collect();
    let pre_args: Vec<String> = entry
        .args
        .iter()
        .map(|tmpl| expand_template(tmpl, &url, &v1, key_str, config_str))
        .collect();

    LaunchResolution::Active(ActiveLaunch {
        bin_path,
        env,
        pre_args,
        model_flag: entry.model_flag.clone(),
        model: active_model,
        plain_args: entry.plain_args.clone(),
    })
}

fn load_launcher_entry(dirs: &Dirs, id: &str) -> Option<AgentLauncherEntry> {
    let bytes = std::fs::read(dirs.agent_launchers_path()).ok()?;
    let file: AgentLaunchersFile = serde_json::from_slice(&bytes).ok()?;
    file.find_case_insensitive(id).cloned()
}

fn load_agent_secret(dirs: &Dirs, agent_key_id: &str) -> Option<String> {
    if agent_key_id.is_empty() {
        return None;
    }
    let bytes = std::fs::read(dirs.data.join(AGENT_KEYS_FILE)).ok()?;
    let store: AgentKeyStoreFile = serde_json::from_slice(&bytes).ok()?;
    let rec = store.agents.get(agent_key_id).or_else(|| {
        store
            .agents
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(agent_key_id))
            .map(|(_, v)| v)
    })?;
    let trimmed = rec.secret.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn resolve_config_and_model(
    entry: &AgentLauncherEntry,
    dirs: &Dirs,
    user_home: Option<&Path>,
) -> Option<(Option<String>, Option<String>)> {
    let Some(raw_config_path) = entry.config_path.as_deref() else {
        return Some((None, None));
    };
    let expanded = expand_virtual_path(raw_config_path, dirs, user_home)?;
    let raw_text = std::fs::read_to_string(&expanded).ok()?;
    let cleaned = strip_jsonc(&raw_text);
    let parsed: Value = serde_json::from_str(&cleaned).ok()?;
    let model = if let Some(field) = entry.model_field.as_deref() {
        let value = read_json_string_path(&parsed, field)?;
        Some(value)
    } else {
        None
    };
    let config_str = zenpie_x::strip_verbatim_prefix(&expanded)
        .to_string_lossy()
        .into_owned();
    Some((Some(config_str), model))
}

fn expand_virtual_path(raw: &str, dirs: &Dirs, user_home: Option<&Path>) -> Option<PathBuf> {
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
        return Some(dirs.data.join(rest));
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

fn normalize_gateway_urls(raw: &str) -> (String, String) {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }
    let base = trimmed
        .strip_suffix("/v1")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if base.is_empty() {
        return (String::new(), String::new());
    }
    (base.to_string(), format!("{base}/v1"))
}

fn expand_template(template: &str, url: &str, v1: &str, key: &str, config: &str) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let token = &after_open[..close];
        match token {
            "url" => out.push_str(url),
            "v1" => out.push_str(v1),
            "key" => out.push_str(key),
            "config" => out.push_str(config),
            _ => {
                out.push('{');
                out.push_str(token);
                out.push('}');
            }
        }
        rest = &after_open[close + 1..];
    }
    out.push_str(rest);
    out
}

fn matches_plain_args(user_args: &[OsString], plain_args: &[String]) -> bool {
    if plain_args.is_empty() {
        return false;
    }
    for arg in user_args {
        let Some(s) = arg.to_str() else {
            continue;
        };
        for plain in plain_args {
            if s == plain {
                return true;
            }
            if plain.starts_with('-')
                && s.len() > plain.len()
                && s.starts_with(plain.as_str())
                && s.as_bytes()[plain.len()] == b'='
            {
                return true;
            }
        }
    }
    false
}

fn user_passed_model_flag(user_args: &[OsString], model_flag: &str) -> bool {
    let bare = model_flag.trim_start_matches('-');
    let check_alt = bare.len() > 1;
    let double_form = format!("--{bare}");
    let single_form = format!("-{bare}");

    for arg in user_args {
        let Some(s) = arg.to_str() else {
            continue;
        };
        if s == "--" {
            break;
        }
        if matches_flag_token(s, model_flag) {
            return true;
        }
        if check_alt && (matches_flag_token(s, &double_form) || matches_flag_token(s, &single_form))
        {
            return true;
        }
    }
    false
}

fn matches_flag_token(arg: &str, flag: &str) -> bool {
    arg == flag
        || (arg.len() > flag.len() && arg.starts_with(flag) && arg.as_bytes()[flag.len()] == b'=')
}

fn build_final_args(
    pre_args: &[String],
    model_flag: Option<&str>,
    model: Option<&str>,
    user_args: &[OsString],
) -> Vec<OsString> {
    let mut final_args: Vec<OsString> = pre_args.iter().map(OsString::from).collect();
    if let (Some(flag), Some(model_val)) = (model_flag, model)
        && !model_val.is_empty()
        && !user_passed_model_flag(user_args, flag)
    {
        final_args.push(OsString::from(flag));
        final_args.push(OsString::from(model_val));
    }
    final_args.extend(user_args.iter().cloned());
    final_args
}

fn read_json_string_path(value: &Value, dot_path: &str) -> Option<String> {
    let mut cur = value;
    for seg in dot_path.split('.') {
        cur = cur.as_object()?.get(seg)?;
    }
    let s = cur.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// Strip UTF-8 BOM, JSONC `//` line comments, `/* ... */` block comments, and trailing commas
/// before `}` / `]` while preserving all string literals intact.
fn strip_jsonc(input: &str) -> String {
    let src = input.strip_prefix('\u{feff}').unwrap_or(input);
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut no_comments = Vec::with_capacity(len);
    let mut i = 0usize;
    let mut in_string = false;

    while i < len {
        let b = bytes[i];
        if in_string {
            no_comments.push(b);
            i += 1;
            if b == b'\\' && i < len {
                no_comments.push(bytes[i]);
                i += 1;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        if b == b'"' {
            in_string = true;
            no_comments.push(b);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    no_comments.push(b'\n');
                }
                i += 1;
            }
            if i + 1 < len {
                i += 2;
            } else {
                i = len;
            }
            continue;
        }
        no_comments.push(b);
        i += 1;
    }

    // Second pass: drop trailing commas immediately before `}` or `]` outside strings.
    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0usize;
    in_string = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_string {
            out.push(b);
            j += 1;
            if b == b'\\' && j < no_comments.len() {
                out.push(no_comments[j]);
                j += 1;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && matches!(no_comments[k], b'}' | b']') {
                j += 1;
                continue;
            }
        }
        out.push(b);
        j += 1;
    }

    String::from_utf8(out).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zenpie_api::AgentLaunchSpec;

    fn make_fixture() -> (tempfile::TempDir, Dirs, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let user_home = tmp.path().join("home");
        let zenpie_home = tmp.path().join("zenpie");
        let bin_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&user_home).expect("mkdir home");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let dirs = Dirs::under(&zenpie_home);
        dirs.ensure().expect("ensure dirs");

        let fake_bin = bin_dir.join("acme");
        std::fs::write(&fake_bin, "#!/bin/sh\necho ok\n").expect("write bin");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
        }

        // Write desktop-agent-keys.json
        let keys_json = serde_json::json!({
            "schema_version": 1,
            "agents": {
                "acme": {
                    "key_id": "key_1",
                    "secret": "zpk_test_secret_123"
                }
            }
        });
        std::fs::write(
            dirs.data.join(AGENT_KEYS_FILE),
            serde_json::to_vec_pretty(&keys_json).expect("keys json"),
        )
        .expect("write keys");

        // Write config file with JSONC comments and trailing comma
        let cfg_path = user_home.join(".acme-cli/zenpie-settings.json");
        std::fs::create_dir_all(cfg_path.parent().expect("parent")).expect("mkdir cfg");
        std::fs::write(
            &cfg_path,
            "{\n  // managed model\n  \"endpoint\": \"http://127.0.0.1:3625\",\n  \"model\": \"zenpie/demo-model:high\",\n  /* trailing comma ok */\n}\n",
        )
        .expect("write cfg");

        // Write agent-launchers.json
        let mut env = BTreeMap::new();
        env.insert("ACME_API_KEY".into(), "{key}".into());
        env.insert("ACME_BASE_URL".into(), "{url}".into());
        env.insert("ACME_OPENAI_URL".into(), "{v1}".into());
        let spec = AgentLaunchSpec {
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
        };
        let entry = AgentLauncherEntry::from_spec(
            "agent-acme",
            "acme",
            "acme",
            vec![],
            "acme",
            "http://127.0.0.1:3625/",
            spec,
        );
        let mut launchers = AgentLaunchersFile::default();
        launchers.launchers.insert("acme".into(), entry);
        std::fs::write(
            dirs.agent_launchers_path(),
            serde_json::to_vec_pretty(&launchers).expect("launchers json"),
        )
        .expect("write launchers");

        (tmp, dirs, user_home, bin_dir)
    }

    #[test]
    fn resolves_active_launch_expands_placeholders_and_injects_model_flag() {
        let (_tmp, dirs, user_home, bin_dir) = make_fixture();
        let path_env = std::env::join_paths([&bin_dir]).expect("join path");
        let user_args = vec![OsString::from("-p"), OsString::from("hi")];

        // Case-insensitive lookup ("ACME") works.
        let res = resolve_launch(
            &dirs,
            Some(&user_home),
            Some(path_env.as_os_str()),
            None,
            "ACME",
            Some(&user_args),
        );
        let LaunchResolution::Active(active) = res else {
            panic!("expected active launch, got {res:?}");
        };
        assert_eq!(active.bin_path, Some(bin_dir.join("acme")));
        assert_eq!(
            active.env,
            vec![
                ("ACME_API_KEY".into(), "zpk_test_secret_123".into()),
                ("ACME_BASE_URL".into(), "http://127.0.0.1:3625".into()),
                ("ACME_OPENAI_URL".into(), "http://127.0.0.1:3625/v1".into()),
            ]
        );
        let expected_cfg = user_home
            .join(".acme-cli/zenpie-settings.json")
            .to_string_lossy()
            .into_owned();
        assert_eq!(active.pre_args, vec!["--settings", expected_cfg.as_str()]);
        assert_eq!(active.model.as_deref(), Some("zenpie/demo-model:high"));

        let final_args = build_final_args(
            &active.pre_args,
            active.model_flag.as_deref(),
            active.model.as_deref(),
            &user_args,
        );
        assert_eq!(
            final_args,
            vec![
                OsString::from("--settings"),
                OsString::from(&expected_cfg),
                OsString::from("--model"),
                OsString::from("zenpie/demo-model:high"),
                OsString::from("-p"),
                OsString::from("hi"),
            ]
        );

        // If user already passed --model / -model / --model=... / -model=..., do NOT duplicate.
        for already in [
            vec!["--model", "custom"],
            vec!["-model", "custom"],
            vec!["--model=custom"],
            vec!["-model=custom"],
        ] {
            let ua: Vec<OsString> = already.into_iter().map(OsString::from).collect();
            let built = build_final_args(
                &active.pre_args,
                active.model_flag.as_deref(),
                active.model.as_deref(),
                &ua,
            );
            assert_eq!(built.len(), 2 + ua.len());
            assert!(!built.contains(&OsString::from("zenpie/demo-model:high")));
        }
    }

    #[test]
    fn bypasses_injection_on_plain_args_missing_config_empty_model_or_missing_entry() {
        let (_tmp, dirs, user_home, bin_dir) = make_fixture();
        let path_env = std::env::join_paths([&bin_dir]).expect("join path");

        // 1. plain_args exact and --flag=value forms bypass injection.
        for bypass_arg in [
            "remote-control",
            "--remote-control",
            "-remote-control",
            "--remote-control=true",
            "-remote-control=1",
        ] {
            let ua = vec![OsString::from(bypass_arg)];
            let res = resolve_launch(
                &dirs,
                Some(&user_home),
                Some(path_env.as_os_str()),
                None,
                "acme",
                Some(&ua),
            );
            assert!(
                matches!(res, LaunchResolution::Passthrough { bin_path: Some(_) }),
                "expected passthrough for {bypass_arg}"
            );
        }

        // 2. Empty model in config bypasses injection.
        let cfg_path = user_home.join(".acme-cli/zenpie-settings.json");
        std::fs::write(&cfg_path, r#"{"model": "   "}"#).expect("empty model");
        assert!(matches!(
            resolve_launch(
                &dirs,
                Some(&user_home),
                Some(path_env.as_os_str()),
                None,
                "acme",
                Some(&[])
            ),
            LaunchResolution::Passthrough { bin_path: Some(_) }
        ));
        assert_eq!(
            format_agent_env(
                &dirs,
                Some(&user_home),
                Some(path_env.as_os_str()),
                None,
                "acme"
            ),
            ""
        );

        // 3. Deleted config file bypasses injection.
        std::fs::remove_file(&cfg_path).expect("remove cfg");
        assert!(matches!(
            resolve_launch(
                &dirs,
                Some(&user_home),
                Some(path_env.as_os_str()),
                None,
                "acme",
                Some(&[])
            ),
            LaunchResolution::Passthrough { bin_path: Some(_) }
        ));

        // 4. Missing launcher entry falls back transparently to binary named <id>.
        std::fs::remove_file(dirs.agent_launchers_path()).expect("remove launchers");
        assert!(matches!(
            resolve_launch(
                &dirs,
                Some(&user_home),
                Some(path_env.as_os_str()),
                None,
                "acme",
                Some(&[])
            ),
            LaunchResolution::Passthrough { bin_path: Some(_) }
        ));
    }

    #[test]
    fn format_agent_env_prints_structured_lines_when_active() {
        let (_tmp, dirs, user_home, bin_dir) = make_fixture();
        let path_env = std::env::join_paths([&bin_dir]).expect("join path");
        let text = format_agent_env(
            &dirs,
            Some(&user_home),
            Some(path_env.as_os_str()),
            None,
            "acme",
        );
        assert!(text.contains("ACME_API_KEY=zpk_test_secret_123\n"));
        assert!(text.contains("ACME_BASE_URL=http://127.0.0.1:3625\n"));
        assert!(text.contains("ACME_OPENAI_URL=http://127.0.0.1:3625/v1\n"));
        assert!(text.contains("arg=--settings\n"));
        assert!(text.contains("model_flag=--model\n"));
        assert!(text.contains("model=zenpie/demo-model:high\n"));
        assert!(text.contains("plain_arg=remote-control\n"));
    }

    #[test]
    fn strip_jsonc_preserves_urls_and_handles_comments_bom_and_trailing_commas() {
        let raw = "\u{feff}{\n  // line comment\n  \"url\": \"http://127.0.0.1:3625/*not-a-comment*/\",\n  /* block\n     comment */\n  \"nested\": { \"model\": \"zenpie/m1\", },\n}\n";
        let cleaned = strip_jsonc(raw);
        let parsed: Value = serde_json::from_str(&cleaned).expect("valid json");
        assert_eq!(
            parsed["url"].as_str(),
            Some("http://127.0.0.1:3625/*not-a-comment*/")
        );
        assert_eq!(
            read_json_string_path(&parsed, "nested.model").as_deref(),
            Some("zenpie/m1")
        );
    }

    #[test]
    fn single_pass_template_expansion_does_not_reexpand_values() {
        let out = expand_template(
            "{url}|{key}|{v1}|{config}",
            "http://127.0.0.1:3625",
            "http://127.0.0.1:3625/v1",
            "secret-{url}",
            "/tmp/{key}.json",
        );
        assert_eq!(
            out,
            "http://127.0.0.1:3625|secret-{url}|http://127.0.0.1:3625/v1|/tmp/{key}.json"
        );
    }
}
