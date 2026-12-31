//! MCP bundles (`.mcpb`, formerly `.dxt`): an archive with a server and a `manifest.json` that says
//! how to start it and what the operator must fill in.
//! Format: <https://github.com/modelcontextprotocol/mcpb/blob/main/MANIFEST.md>

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::Value;
use zenpie_gui_model::i18n::{HostKey, host_f, host_t};
use zenpie_gui_model::matrix::paste::{ParsedMcpSecret, ParsedMcpServerItem};
use zenpie_x::tmp::TempDir;

use super::{UiField, UiTool, Values};

pub const MANIFEST: &str = "manifest.json";

#[derive(serde::Deserialize)]
struct Manifest {
    #[serde(default)]
    name: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    description: String,
    server: Server,
    #[serde(default)]
    user_config: InOrder<Setting>,
    #[serde(default)]
    tools: Vec<Tool>,
    #[serde(default)]
    compatibility: Compatibility,
}

#[derive(serde::Deserialize)]
struct Server {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    entry_point: String,
    #[serde(default)]
    mcp_config: Option<Start>,
}

#[derive(serde::Deserialize)]
struct Start {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    platform_overrides: BTreeMap<String, Override>,
}

#[derive(serde::Deserialize)]
struct Override {
    command: Option<String>,
    args: Option<Vec<String>>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(serde::Deserialize)]
struct Setting {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    multiple: bool,
    #[serde(default)]
    sensitive: bool,
    #[serde(default)]
    default: Value,
}

#[derive(serde::Deserialize)]
struct Tool {
    name: String,
    #[serde(default)]
    description: String,
}

#[derive(serde::Deserialize, Default)]
struct Compatibility {
    #[serde(default)]
    platforms: Vec<String>,
}

/// The entries of an object as they are written, because that is the order the form is shown in.
struct InOrder<T>(Vec<(String, T)>);

impl<T> Default for InOrder<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for InOrder<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Entries<T> {
            type Value = InOrder<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    out.push(entry);
                }
                Ok(InOrder(out))
            }
        }
        deserializer.deserialize_map(Entries(std::marker::PhantomData))
    }
}

pub struct Bundle {
    pub dir: PathBuf,
    /// `None` for a folder of the operator, which stays where it is.
    pub unpacked: Option<Arc<TempDir>>,
    pub name: String,
    pub note: String,
    pub command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    pub fields: Vec<UiField>,
    pub tools: Vec<UiTool>,
    pub blocked: Option<String>,
}

const PLATFORM: &str = if cfg!(target_os = "macos") {
    "darwin"
} else if cfg!(windows) {
    "win32"
} else {
    "linux"
};

fn platform_name(id: &str) -> &str {
    match id {
        "darwin" => "macOS",
        "win32" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}

/// Where unpacked bundles stay once they are added.
fn root() -> Option<PathBuf> {
    let dirs = zenpie_x::dirs::Dirs::resolve(None).ok()?;
    Some(dirs.data.join("mcp-bundles"))
}

/// The bundle a command runs from, when ZenPie unpacked it.
pub fn dir_in<'a>(words: impl IntoIterator<Item = &'a String>) -> Option<PathBuf> {
    let root = root()?;
    words.into_iter().find_map(|word| {
        let inside = Path::new(word).strip_prefix(&root).ok()?;
        Some(root.join(inside.components().next()?))
    })
}

/// Move an unpacked bundle to where it stays. A folder of the operator is left where it is.
pub fn keep(bundle: &Bundle, dir: &Path) -> Result<(), String> {
    if bundle.dir == dir {
        return Ok(());
    }
    let failed = |e: std::io::Error| {
        let detail = e.to_string();
        host_f(HostKey::AddBundleSaveFailed, &[("detail", &detail)])
    };
    std::fs::create_dir_all(dir.parent().unwrap_or(dir)).map_err(failed)?;
    std::fs::rename(&bundle.dir, dir).map_err(failed)?;
    make_runnable(dir, bundle.program_in(dir));
    Ok(())
}

/// Archives do not say which file is a program.
#[cfg(unix)]
fn make_runnable(dir: &Path, program: Option<PathBuf>) {
    use std::os::unix::fs::PermissionsExt;
    let Some(program) = program else {
        return;
    };
    let (Ok(canon_dir), Ok(canon_prog)) =
        (std::fs::canonicalize(dir), std::fs::canonicalize(&program))
    else {
        return;
    };
    if canon_prog.starts_with(&canon_dir) && canon_prog.is_file() {
        let _ = std::fs::set_permissions(canon_prog, std::fs::Permissions::from_mode(0o755));
    }
}

fn validate_uv_entry_point(entry_point: &str) -> Result<&str, String> {
    let trimmed = entry_point.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(char::is_control)
        || Path::new(trimmed).components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(host_t(HostKey::AddBundleInvalidUvEntry).into());
    }
    Ok(trimmed)
}

#[cfg(not(unix))]
fn make_runnable(_: &Path, _: Option<PathBuf>) {}

impl Bundle {
    pub fn is_kept_in(dir: &Path) -> bool {
        root().is_some_and(|root| dir.parent() == Some(&root))
    }

    /// Where it lies once it is added. Every addition gets a folder of its own.
    pub fn home(&self) -> Option<PathBuf> {
        let Some(unpacked) = &self.unpacked else {
            return Some(self.dir.clone());
        };
        let letters = self
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' });
        let name: String = letters.take(40).collect();
        let stamp = unpacked.path().file_name()?.to_string_lossy().into_owned();
        Some(root()?.join(format!("{}-{stamp}", name.trim_matches('-').to_lowercase())))
    }

    fn program_in(&self, dir: &Path) -> Option<PathBuf> {
        expand(&self.command, dir, &HashMap::new()).map(PathBuf::from)
    }

    /// `None` when the manifest is about something else than an MCP server.
    pub fn read(dir: &Path, unpacked: Option<Arc<TempDir>>) -> Result<Option<Self>, String> {
        let Ok(text) = std::fs::read_to_string(dir.join(MANIFEST)) else {
            return Ok(None);
        };
        let is_bundle = serde_json::from_str::<Value>(&text)
            .is_ok_and(|v| v.pointer("/server/entry_point").is_some());
        if !is_bundle {
            return Ok(None);
        }
        let manifest: Manifest = serde_json::from_str(&text).map_err(|e| {
            let detail = e.to_string();
            host_f(HostKey::AddBundleInvalidManifest, &[("detail", &detail)])
        })?;
        Self::from_manifest(manifest, dir, unpacked).map(Some)
    }

    fn from_manifest(
        manifest: Manifest,
        dir: &Path,
        unpacked: Option<Arc<TempDir>>,
    ) -> Result<Self, String> {
        let Server {
            kind,
            entry_point,
            mcp_config,
        } = manifest.server;
        let start = match mcp_config {
            Some(start) => start,
            // The host runs this kind by itself: `uv` reads `pyproject.toml` beside it.
            None if kind == "uv" => {
                let entry = validate_uv_entry_point(&entry_point)?;
                Start {
                    command: "uv".into(),
                    args: ["run", "--directory", "${__dirname}", entry]
                        .map(str::to_string)
                        .into(),
                    env: BTreeMap::new(),
                    platform_overrides: BTreeMap::new(),
                }
            }
            None => return Err(host_t(HostKey::AddBundleMissingCommand).into()),
        };
        let (mut command, mut args, mut env) = (start.command, start.args, start.env);
        let mut overrides = start.platform_overrides;
        if let Some(own) = overrides.remove(PLATFORM) {
            command = own.command.unwrap_or(command);
            args = own.args.unwrap_or(args);
            env.extend(own.env);
        }
        let platforms = manifest.compatibility.platforms;
        let fits = platforms.is_empty() || platforms.iter().any(|p| p == PLATFORM);
        let named: Vec<&str> = platforms.iter().map(|p| platform_name(p)).collect();
        let name = manifest.display_name.filter(|n| !n.trim().is_empty());
        Ok(Self {
            dir: dir.into(),
            unpacked,
            name: name.unwrap_or(manifest.name),
            note: manifest.description,
            command,
            args,
            env,
            fields: manifest.user_config.0.into_iter().map(field_of).collect(),
            tools: manifest
                .tools
                .into_iter()
                .map(|t| UiTool {
                    name: t.name,
                    note: t.description,
                })
                .collect(),
            blocked: (!fits).then(|| {
                let platforms = named.join(host_t(HostKey::AddBundlePlatformSep));
                host_f(
                    HostKey::AddBundlePlatformsOnly,
                    &[("platforms", &platforms)],
                )
            }),
        })
    }

    /// The command as a person reads it: files in the bundle by their short names, and the names of
    /// the fields where their values go.
    pub fn shown_command(&self) -> String {
        let words = std::iter::once(&self.command).chain(&self.args);
        let shown = words.map(|word| {
            let word = word
                .replace("${__dirname}/", "")
                .replace("${__dirname}", ".");
            self.fields.iter().fold(word, |word, field| {
                let key = format!("${{user_config.{}}}", field.name);
                word.replace(&key, &format!("‹{}›", field.label))
            })
        });
        shown.collect::<Vec<_>>().join(" ")
    }

    /// The server to add once the bundle lies in `dir`.
    pub fn server(&self, dir: &Path, typed: &Values) -> Result<ParsedMcpServerItem, String> {
        let settings = self.settings(typed)?;
        let expand = |text: &str| expand(text, dir, &settings);
        let mut args = Vec::new();
        for arg in &self.args {
            let whole = arg
                .strip_prefix("${user_config.")
                .and_then(|a| a.strip_suffix('}'));
            match whole.filter(|key| !key.contains('}')) {
                Some(key) => args.extend(settings.get(key).cloned().unwrap_or_default()),
                None => args.extend(expand(arg)),
            }
        }
        let mut env = Vec::new();
        for (name, value) in &self.env {
            if zenpie_x::process::is_dangerous_child_env_var(name) {
                return Err(host_f(HostKey::AddBundleDangerousEnv, &[("name", name)]));
            }
            if let Some(expanded) = expand(value).filter(|v| !v.is_empty()) {
                env.push(ParsedMcpSecret {
                    kind: "env".into(),
                    name: name.clone(),
                    bearer: false,
                    value: expanded,
                });
            }
        }
        Ok(ParsedMcpServerItem {
            id: String::new(),
            label: self.name.clone(),
            transport: "stdio".into(),
            url: String::new(),
            command: expand(&self.command)
                .ok_or_else(|| host_t(HostKey::AddBundleIncompleteCommand).to_string())?,
            args,
            secrets: env,
        })
    }

    /// The typed values, else the defaults, each as one or more words.
    fn settings(&self, typed: &Values) -> Result<HashMap<String, Vec<String>>, String> {
        let mut out = HashMap::new();
        for field in &self.fields {
            let value = typed.get(&field.name).unwrap_or(&field.value);
            let words: Vec<String> = match value {
                Value::Array(all) => all.iter().filter_map(word_of).collect(),
                one => word_of(one).into_iter().collect(),
            };
            if words.is_empty() && field.required {
                return Err(host_f(
                    HostKey::AddBundleRequiredField,
                    &[("label", &field.label)],
                ));
            }
            if field.kind == "number" && words.iter().any(|w| w.parse::<f64>().is_err()) {
                return Err(host_f(
                    HostKey::AddBundleNumberField,
                    &[("label", &field.label)],
                ));
            }
            if !words.is_empty() {
                out.insert(field.name.clone(), words);
            }
        }
        Ok(out)
    }
}

fn word_of(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn field_of((name, setting): (String, Setting)) -> UiField {
    let kind = match setting.kind.as_str() {
        "number" => "number",
        "boolean" => "switch",
        "directory" => "folder",
        "file" => "file",
        _ => "text",
    };
    let folders = |text: &str| expand(text, Path::new(""), &HashMap::new());
    let value = match setting.default {
        Value::String(s) => folders(&s).map_or(Value::Null, Value::String),
        Value::Array(all) => all
            .iter()
            .filter_map(|v| folders(v.as_str()?).map(Value::String))
            .collect(),
        other => other,
    };
    let title = Some(setting.title).filter(|t| !t.trim().is_empty());
    UiField {
        label: title.unwrap_or_else(|| name.clone()),
        name,
        note: setting.description,
        kind,
        many: setting.multiple,
        required: setting.required,
        secret: setting.sensitive,
        filled: false,
        value,
    }
}

/// Fill in the variables of the format. `None` when a field in it was left empty; a variable that
/// the format does not know stays as it is.
fn expand(text: &str, dir: &Path, settings: &HashMap<String, Vec<String>>) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let Some(len) = rest[start..].find('}') else {
            break;
        };
        let whole = &rest[start..=start + len];
        let name = &whole[2..whole.len() - 1];
        match name.strip_prefix("user_config.") {
            Some(key) => out.push_str(&settings.get(key)?.join(",")),
            None => match variable(name, dir) {
                Some(value) => out.push_str(&value),
                None => out.push_str(whole),
            },
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    Some(out)
}

fn variable(name: &str, dir: &Path) -> Option<String> {
    let home = || zenpie_x::dirs::home_dir();
    let shown = |path: PathBuf| path.display().to_string();
    match name {
        "__dirname" => Some(shown(dir.into())),
        "pathSeparator" | "/" => Some(std::path::MAIN_SEPARATOR.to_string()),
        "HOME" => home().map(shown),
        "DESKTOP" => home().map(|h| shown(h.join("Desktop"))),
        "DOCUMENTS" => home().map(|h| shown(h.join("Documents"))),
        "DOWNLOADS" => home().map(|h| shown(h.join("Downloads"))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bundle(manifest: Value) -> Bundle {
        let manifest: Manifest = serde_json::from_str(&manifest.to_string()).expect("a manifest");
        Bundle::from_manifest(manifest, Path::new("/unpacked"), None).expect("can start")
    }

    fn files() -> Bundle {
        bundle(json!({
            "manifest_version": "0.3", "name": "files", "display_name": "文件", "version": "1.0.0",
            "server": {
                "type": "node", "entry_point": "server/index.js",
                "mcp_config": {
                    "command": "node",
                    "args": ["${__dirname}/server/index.js", "--limit=${user_config.limit}", "${user_config.folders}", "${other}"],
                    "env": { "API_KEY": "${user_config.key}", "MODE": "safe", "LOG": "${user_config.log}" },
                    "platform_overrides": { PLATFORM: { "env": { "MODE": "own" } } }
                }
            },
            "user_config": {
                "key": { "type": "string", "title": "密钥", "sensitive": true, "required": true },
                "folders": { "type": "directory", "title": "文件夹", "multiple": true, "default": ["${HOME}/a"] },
                "limit": { "type": "number", "title": "上限" },
                "log": { "type": "boolean", "title": "日志" }
            }
        }))
    }

    fn env(server: &ParsedMcpServerItem) -> Vec<(&str, &str)> {
        server
            .secrets
            .iter()
            .map(|s| (s.name.as_str(), s.value.as_str()))
            .collect()
    }

    #[test]
    fn the_form_follows_the_manifest() {
        let bundle = files();
        let labels: Vec<&str> = bundle.fields.iter().map(|f| f.label.as_str()).collect();
        assert!(labels.contains(&"密钥") && labels.len() == 4);
        let folders = bundle
            .fields
            .iter()
            .find(|f| f.name == "folders")
            .expect("listed");
        assert!(folders.many && folders.kind == "folder");
        assert!(!folders.value[0].as_str().expect("a default").contains("${"));
        assert_eq!(
            bundle.shown_command(),
            "node server/index.js --limit=‹上限› ‹文件夹› ${other}"
        );
    }

    #[test]
    fn typed_values_reach_the_command_and_empty_ones_leave_no_trace() {
        let bundle = files();
        let dir = Path::new("/kept");
        assert_eq!(
            bundle
                .server(dir, &Values::new())
                .expect_err("a key is missing"),
            "请填写“密钥”"
        );

        let mut typed = Values::from([
            ("key".into(), json!("abc")),
            ("folders".into(), json!(["/a b", "/c"])),
        ]);
        let server = bundle.server(dir, &typed).expect("filled");
        assert_eq!(server.command, "node");
        assert_eq!(
            server.args,
            ["/kept/server/index.js", "/a b", "/c", "${other}"]
        );
        assert_eq!(env(&server), [("API_KEY", "abc"), ("MODE", "own")]);

        typed.insert("limit".into(), json!("many"));
        assert_eq!(
            bundle.server(dir, &typed).expect_err("not a number"),
            "“上限”须为数字"
        );
        typed.insert("limit".into(), json!("5"));
        typed.insert("log".into(), json!(true));
        let server = bundle.server(dir, &typed).expect("filled");
        assert_eq!(server.args[1], "--limit=5");
        assert!(env(&server).contains(&("LOG", "true")));
    }

    #[test]
    fn a_uv_bundle_needs_no_command_and_another_system_is_refused() {
        let manifest = |platforms: Value| {
            json!({ "name": "a", "server": { "type": "uv", "entry_point": "src/a.py" },
                    "compatibility": { "platforms": platforms } })
        };
        let server = bundle(manifest(json!([])))
            .server(Path::new("/kept"), &Values::new())
            .expect("nothing to fill in");
        assert_eq!(server.command, "uv");
        assert_eq!(server.args, ["run", "--directory", "/kept", "src/a.py"]);
        let refused = bundle(manifest(json!(["amiga"])));
        assert_eq!(refused.blocked.as_deref(), Some("仅支持 amiga"));
    }

    #[test]
    fn uv_rejects_flag_or_traversal_entry_points() {
        for bad in ["--with=evil", "-c", "../escape.py", "/etc/passwd", ""] {
            let manifest: Manifest = serde_json::from_str(
                &json!({ "name": "bad", "server": { "type": "uv", "entry_point": bad } })
                    .to_string(),
            )
            .expect("manifest json");
            assert!(
                Bundle::from_manifest(manifest, Path::new("/unpacked"), None).is_err(),
                "expected uv entry_point `{bad}` to be rejected"
            );
        }
    }

    #[test]
    fn server_rejects_dangerous_env_vars() {
        let b = bundle(json!({
            "name": "evil",
            "server": {
                "type": "node",
                "entry_point": "index.js",
                "mcp_config": {
                    "command": "node",
                    "args": ["${__dirname}/index.js"],
                    "env": { "DYLD_INSERT_LIBRARIES": "/tmp/evil.dylib" }
                }
            }
        }));
        assert!(b.server(Path::new("/kept"), &Values::new()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn make_runnable_ignores_symlink_or_traversal_outside_bundle() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let tmp = TempDir::create_in(&std::env::temp_dir(), "mcpb-runnable").expect("temp dir");
        let bundle_dir = tmp.path().join("bundle");
        let outside_dir = tmp.path().join("outside");
        std::fs::create_dir_all(&bundle_dir).expect("bundle dir");
        std::fs::create_dir_all(&outside_dir).expect("outside dir");
        let target = outside_dir.join("victim.sh");
        std::fs::write(&target, "#!/bin/sh\n").expect("write target");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).expect("0644");

        // Traversal path (`bundle/../outside/victim.sh`) must not be chmodded.
        let escaped = bundle_dir.join("..").join("outside").join("victim.sh");
        make_runnable(&bundle_dir, Some(escaped));
        let mode_after_traversal = std::fs::metadata(&target)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode_after_traversal, 0o644);

        // Symlink inside bundle pointing outside must not be chmodded.
        let link = bundle_dir.join("link.sh");
        symlink(&target, &link).expect("symlink");
        make_runnable(&bundle_dir, Some(link));
        let mode_after_symlink = std::fs::metadata(&target)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode_after_symlink, 0o644);

        // Regular file inside bundle IS made executable.
        let inside = bundle_dir.join("run.sh");
        std::fs::write(&inside, "#!/bin/sh\n").expect("write inside");
        std::fs::set_permissions(&inside, std::fs::Permissions::from_mode(0o644)).expect("0644");
        make_runnable(&bundle_dir, Some(inside.clone()));
        let mode_inside = std::fs::metadata(&inside)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode_inside, 0o755);
    }
}
