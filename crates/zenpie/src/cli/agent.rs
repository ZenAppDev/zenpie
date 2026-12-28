use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use deser::Deserialize;
use zenpie_api::{AgentLauncherEntry, AgentLaunchersFile};
use zenpie_x::dirs::Dirs;
use zenpie_x::json::Value;
use zenpie_x::shell_wrapper::{exec_or_run, find_real_binary_with};

const AGENT_KEYS_FILE: &str = "desktop-agent-keys.json";
const EXIT_COMMAND_NOT_FOUND: u8 = 127;

#[derive(Debug)]
pub(crate) enum AgentCommand {
    Run { id: String, args: Vec<OsString> },
    Env { id: String },
}

#[derive(Debug, Default, Deserialize)]
struct StoredAgentKey {
    #[deser(default)]
    secret: String,
}

#[derive(Debug, Default, Deserialize)]
struct AgentKeyStoreFile {
    #[deser(default)]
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
    let (bin_path, args, env) = match resolution {
        LaunchResolution::Active(active) => (
            active.bin_path,
            build_final_args(
                &active.pre_args,
                active.model_flag.as_deref(),
                active.model.as_deref(),
                user_args,
            ),
            active.env,
        ),
        LaunchResolution::Passthrough { bin_path } => (bin_path, user_args.to_vec(), Vec::new()),
    };
    let Some(bin_path) = bin_path else {
        eprintln!("zenpie: 未找到可执行文件 `{id}`");
        return ExitCode::from(EXIT_COMMAND_NOT_FOUND);
    };
    exec_with_exit_code(&bin_path, &args, &env)
}

fn exec_with_exit_code(
    bin_path: &Path,
    args: &[OsString],
    env_overrides: &[(String, String)],
) -> ExitCode {
    match exec_or_run(bin_path, args, env_overrides) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1).max(1)),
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
    let mut kv = |k: &str, v: &str| {
        out.push_str(k);
        out.push('=');
        out.push_str(v);
        out.push('\n');
    };
    for (k, v) in &active.env {
        kv(k, v);
    }
    for arg in &active.pre_args {
        kv("arg", arg);
    }
    if let Some(flag) = &active.model_flag {
        kv("model_flag", flag);
    }
    if let Some(model) = &active.model {
        kv("model", model);
    }
    for plain in &active.plain_args {
        kv("plain_arg", plain);
    }
    if let Some(bin_str) = active.bin_path.as_deref().and_then(Path::to_str) {
        kv("binary", bin_str);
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
    let file: AgentLaunchersFile = zenpie_x::json::from_slice(&bytes).ok()?;
    file.find_case_insensitive(id).cloned()
}

fn load_agent_secret(dirs: &Dirs, agent_key_id: &str) -> Option<String> {
    if agent_key_id.is_empty() {
        return None;
    }
    let bytes = std::fs::read(dirs.data.join(AGENT_KEYS_FILE)).ok()?;
    let store: AgentKeyStoreFile = zenpie_x::json::from_slice(&bytes).ok()?;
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
    let parsed: Value = zenpie_x::json::from_str(&cleaned).ok()?;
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

fn strip_var_prefix<'a>(raw: &'a str, name: &str) -> Option<&'a str> {
    let rest = raw.strip_prefix(name)?;
    rest.strip_prefix('/').or_else(|| rest.strip_prefix('\\'))
}

fn expand_virtual_path(raw: &str, dirs: &Dirs, user_home: Option<&Path>) -> Option<PathBuf> {
    if let Some(rest) = strip_var_prefix(raw, "~").or_else(|| strip_var_prefix(raw, "$HOME")) {
        return Some(user_home?.join(rest));
    }
    if let Some(rest) = strip_var_prefix(raw, "$CONFIG_DIR") {
        return Some(zenpie_x::default_os_config_dir(user_home?).join(rest));
    }
    if let Some(rest) = strip_var_prefix(raw, "$DATA_DIR") {
        return Some(dirs.data.join(rest));
    }
    for (prefix, env_key, fallback) in [
        ("$APPDATA", "APPDATA", "AppData/Roaming"),
        ("$LOCALAPPDATA", "LOCALAPPDATA", "AppData/Local"),
    ] {
        if let Some(rest) = strip_var_prefix(raw, prefix) {
            let base = std::env::var_os(env_key)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| user_home.map(|h| h.join(fallback)))?;
            return Some(base.join(rest));
        }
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
    user_args.iter().filter_map(|a| a.to_str()).any(|s| {
        plain_args.iter().any(|plain| {
            if plain.starts_with('-') {
                matches_flag_token(s, plain)
            } else {
                s == plain
            }
        })
    })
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

use zenpie_x::strip_jsonc;
