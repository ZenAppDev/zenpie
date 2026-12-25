use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::Capabilities;
use crate::bus::PluginError;

use super::storage::io_err;

const BIN_INDEX_TTL: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
struct BinIndex {
    built_at: Option<Instant>,
    entries: HashMap<String, PathBuf>,
}

#[cfg(windows)]
#[derive(Debug, Default)]
struct WinUninstallIndex {
    built_at: Option<Instant>,
    dirs: Vec<PathBuf>,
}

pub trait LocalProbe: Send + Sync + 'static {
    fn path_exists(&self, caps: &Capabilities, virtual_path: &str) -> Result<bool, PluginError>;
    fn read_text_file(
        &self,
        caps: &Capabilities,
        virtual_path: &str,
        max_bytes: u32,
    ) -> Result<Option<String>, PluginError>;
    fn list_dir(&self, caps: &Capabilities, virtual_path: &str)
    -> Result<Vec<String>, PluginError>;
    fn probe_binary(&self, caps: &Capabilities, binary: &str)
    -> Result<Option<Value>, PluginError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VirtualRoot {
    Home,
    Config,
    Workspace,
    ZenpieSkills,
}

pub(super) fn split_virtual(p: &str) -> Option<(VirtualRoot, &str)> {
    for (prefix, root) in [
        ("$HOME", VirtualRoot::Home),
        ("~", VirtualRoot::Home),
        ("$CONFIG_DIR", VirtualRoot::Config),
        ("$WORKSPACE", VirtualRoot::Workspace),
        ("$ZENPIE_SKILLS", VirtualRoot::ZenpieSkills),
    ] {
        if p == prefix {
            return Some((root, ""));
        }
        if let Some(rest) = p.strip_prefix(prefix).and_then(|r| r.strip_prefix('/')) {
            return Some((root, rest));
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct FsLocalProbe {
    home: PathBuf,
    config_dir: PathBuf,
    local_app_data: PathBuf,
    roaming_app_data: PathBuf,
    program_files: PathBuf,
    program_files_x86: Option<PathBuf>,
    allow_system_app_dirs: bool,
    workspace: Option<PathBuf>,
    skills_dir: Option<PathBuf>,
    path_env: Option<std::ffi::OsString>,
    bin_index: Arc<Mutex<BinIndex>>,
    #[cfg(windows)]
    win_uninstall_index: Arc<Mutex<WinUninstallIndex>>,
}

use zenpie_x::default_os_config_dir as default_config_dir;

fn title_case_ascii(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => {
            let mut out = String::with_capacity(s.len());
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
            out
        }
    }
}

fn default_local_app_data_dir(home: &Path) -> PathBuf {
    if cfg!(windows)
        && let Some(a) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())
    {
        return PathBuf::from(a);
    }
    home.join("AppData").join("Local")
}

fn default_roaming_app_data_dir(home: &Path) -> PathBuf {
    if cfg!(windows)
        && let Some(a) = std::env::var_os("APPDATA").filter(|v| !v.is_empty())
    {
        return PathBuf::from(a);
    }
    home.join("AppData").join("Roaming")
}

fn default_program_files_dir() -> PathBuf {
    if cfg!(windows)
        && let Some(p) = std::env::var_os("ProgramFiles").filter(|v| !v.is_empty())
    {
        return PathBuf::from(p);
    }
    PathBuf::from("C:\\Program Files")
}

fn default_program_files_x86_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("ProgramFiles(x86)")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
    }
    None
}

fn strip_prefix_ci<'a>(raw: &'a str, prefix: &str) -> Option<&'a str> {
    let n = prefix.len();
    (raw.len() >= n && raw.is_char_boundary(n) && raw[..n].eq_ignore_ascii_case(prefix))
        .then(|| &raw[n..])
}

fn is_safe_relative_probe(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.contains('\0')
        && !rel.chars().any(char::is_control)
        && rel
            .split(['/', '\\'])
            .all(|seg| !seg.is_empty() && seg != "..")
}

#[cfg(windows)]
fn extract_registry_path(raw: &str, expect_exe: bool) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split_once('"').map_or(rest, |(head, _)| head)
    } else if expect_exe {
        let lower = trimmed.to_ascii_lowercase();
        if let Some(pos) = lower.find(".exe") {
            &trimmed[..pos + 4]
        } else {
            trimmed.split(',').next().unwrap_or(trimmed)
        }
    } else {
        trimmed
    };
    let cleaned = candidate.trim().trim_end_matches(['\\', '/']);
    if cleaned.is_empty() {
        return None;
    }
    let path = PathBuf::from(cleaned);
    if !path.is_absolute() {
        return None;
    }
    if expect_exe {
        path.parent().map(Path::to_path_buf)
    } else {
        Some(path)
    }
}

#[cfg(windows)]
fn query_windows_uninstall_dirs() -> Vec<PathBuf> {
    let roots = [
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall",
        r"HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall",
        r"HKLM\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ];
    let mut dirs = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for root in roots {
        let mut cmd = std::process::Command::new("reg.exe");
        zenpie_x::process::configure_no_window(&mut cmd);
        let Ok(output) = cmd.args(["query", root, "/s"]).output() else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            let trimmed = line.trim();
            let (expect_exe, rest) = if let Some(r) = trimmed.strip_prefix("InstallLocation") {
                (false, r)
            } else if let Some(r) = trimmed.strip_prefix("DisplayIcon") {
                (true, r)
            } else if let Some(r) = trimmed.strip_prefix("UninstallString") {
                (true, r)
            } else {
                continue;
            };
            let rest = rest.trim_start();
            let Some(after_type) = rest
                .strip_prefix("REG_SZ")
                .or_else(|| rest.strip_prefix("REG_EXPAND_SZ"))
            else {
                continue;
            };
            if let Some(dir) = extract_registry_path(after_type, expect_exe)
                && dir.is_dir()
            {
                let key = dir.to_string_lossy().to_ascii_lowercase();
                if seen.insert(key) {
                    dirs.push(dir);
                }
            }
        }
    }
    dirs
}

impl FsLocalProbe {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        let skills_dir = home.join(".zenpie/data/skills");
        Self {
            config_dir: home.join(".config"),
            local_app_data: home.join("AppData").join("Local"),
            roaming_app_data: home.join("AppData").join("Roaming"),
            program_files: PathBuf::from("C:\\Program Files"),
            program_files_x86: None,
            allow_system_app_dirs: false,
            home,
            workspace: None,
            skills_dir: Some(skills_dir),
            path_env: std::env::var_os("PATH"),
            bin_index: Arc::new(Mutex::new(BinIndex::default())),
            #[cfg(windows)]
            win_uninstall_index: Arc::new(Mutex::new(WinUninstallIndex::default())),
        }
    }

    pub fn for_current_user(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        let skills_dir = zenpie_x::dirs::Dirs::resolve(None)
            .map(|d| d.data.join("skills"))
            .unwrap_or_else(|_| home.join(".zenpie/data/skills"));
        Self {
            config_dir: default_config_dir(&home),
            local_app_data: default_local_app_data_dir(&home),
            roaming_app_data: default_roaming_app_data_dir(&home),
            program_files: default_program_files_dir(),
            program_files_x86: default_program_files_x86_dir(),
            allow_system_app_dirs: true,
            skills_dir: Some(skills_dir),
            ..Self::new(home)
        }
    }

    pub fn invalidate_cache(&self) {
        let mut guard = self
            .bin_index
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.built_at = None;
        guard.entries.clear();
        #[cfg(windows)]
        {
            let mut win_guard = self
                .win_uninstall_index
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            win_guard.built_at = None;
            win_guard.dirs.clear();
        }
    }

    fn expand_probe_path(&self, raw: &str) -> Option<PathBuf> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.contains('\0') || trimmed.chars().any(char::is_control) {
            return None;
        }
        let user_prefixes: [(&[&str], &Path); 3] = [
            (&["~", "$HOME", "%USERPROFILE%", "$USERPROFILE"], &self.home),
            (&["%LOCALAPPDATA%", "$LOCALAPPDATA"], &self.local_app_data),
            (&["%APPDATA%", "$APPDATA"], &self.roaming_app_data),
        ];
        for (vars, base) in user_prefixes {
            for var in vars {
                if let Some(rest) = strip_prefix_ci(trimmed, var)
                    && let Some(rel) = rest.strip_prefix('/').or_else(|| rest.strip_prefix('\\'))
                {
                    if !is_safe_relative_probe(rel) {
                        return None;
                    }
                    let mut out = base.to_path_buf();
                    for seg in rel.split(['/', '\\']) {
                        out.push(seg);
                    }
                    return Some(out);
                }
            }
        }
        if !self.allow_system_app_dirs {
            return None;
        }
        for var in ["%ProgramFiles%", "$PROGRAMFILES"] {
            if let Some(rest) = strip_prefix_ci(trimmed, var)
                && let Some(rel) = rest.strip_prefix('/').or_else(|| rest.strip_prefix('\\'))
            {
                if !is_safe_relative_probe(rel) {
                    return None;
                }
                let mut out = self.program_files.clone();
                for seg in rel.split(['/', '\\']) {
                    out.push(seg);
                }
                return Some(out);
            }
        }
        if let Some(pf86) = &self.program_files_x86 {
            for var in ["%ProgramFiles(x86)%", "$PROGRAMFILES_X86"] {
                if let Some(rest) = strip_prefix_ci(trimmed, var)
                    && let Some(rel) = rest.strip_prefix('/').or_else(|| rest.strip_prefix('\\'))
                {
                    if !is_safe_relative_probe(rel) {
                        return None;
                    }
                    let mut out = pf86.clone();
                    for seg in rel.split(['/', '\\']) {
                        out.push(seg);
                    }
                    return Some(out);
                }
            }
        }
        if cfg!(unix)
            && ["/Applications/", "/opt/", "/usr/"]
                .iter()
                .any(|prefix| trimmed.starts_with(prefix))
            && !trimmed.split('/').any(|seg| seg == "..")
        {
            return Some(PathBuf::from(trimmed));
        }
        None
    }

    #[cfg(windows)]
    fn windows_uninstall_dirs(&self) -> Vec<PathBuf> {
        let now = Instant::now();
        let mut guard = self
            .win_uninstall_index
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard
            .built_at
            .is_none_or(|t| now.duration_since(t) >= BIN_INDEX_TTL)
        {
            guard.dirs = query_windows_uninstall_dirs();
            guard.built_at = Some(now);
        }
        guard.dirs.clone()
    }

    #[cfg(windows)]
    fn probe_windows_uninstall(&self, probe_paths: &[String]) -> Option<PathBuf> {
        if !self.allow_system_app_dirs {
            return None;
        }
        let mut exe_names: Vec<String> = Vec::new();
        for raw in probe_paths {
            let trimmed = raw.trim();
            let Some(name) = trimmed.rsplit(['/', '\\']).next() else {
                continue;
            };
            if name.to_ascii_lowercase().ends_with(".exe")
                && !name.contains(['*', '?'])
                && !exe_names.iter().any(|e| e.eq_ignore_ascii_case(name))
            {
                exe_names.push(name.to_string());
            }
        }
        if exe_names.is_empty() {
            return None;
        }
        for dir in self.windows_uninstall_dirs() {
            for exe in &exe_names {
                let direct = dir.join(exe);
                if direct.is_file() {
                    return Some(direct);
                }
                let in_resources = dir.join("resources").join(exe);
                if in_resources.is_file() {
                    return Some(in_resources);
                }
            }
        }
        None
    }

    pub fn probe_path_candidates(&self, probe_paths: &[String]) -> Option<PathBuf> {
        for raw in probe_paths {
            if let Some(candidate) = self.expand_probe_path(raw)
                && candidate.is_file()
            {
                return Some(candidate);
            }
        }
        #[cfg(windows)]
        if let Some(found) = self.probe_windows_uninstall(probe_paths) {
            return Some(found);
        }
        None
    }

    fn standard_binary_candidates(&self, binary: &str, exts: &[String]) -> Vec<PathBuf> {
        if binary.is_empty() || binary == "." || binary == ".." || binary.contains(['/', '\\']) {
            return Vec::new();
        }
        let mut out = Vec::new();
        let push_in = |out: &mut Vec<PathBuf>, dir: PathBuf| {
            for ext in exts {
                out.push(dir.join(format!("{binary}{ext}")));
            }
        };

        for dir in zenpie_x::process::user_extra_bin_dirs(&self.home) {
            push_in(&mut out, dir);
        }

        let dot_dir = self.home.join(format!(".{binary}"));
        push_in(&mut out, dot_dir.join("bin"));
        push_in(&mut out, dot_dir.join("agent").join("bin"));
        push_in(&mut out, dot_dir.join("local"));

        let title = title_case_ascii(binary);
        if cfg!(windows) {
            out.push(
                self.local_app_data
                    .join(binary)
                    .join(format!("{binary}.exe")),
            );
            out.push(
                self.local_app_data
                    .join("Programs")
                    .join(&title)
                    .join("bin")
                    .join(format!("{title}.exe")),
            );
            out.push(
                self.local_app_data
                    .join("Programs")
                    .join(&title)
                    .join(format!("{title}.exe")),
            );
            if self.allow_system_app_dirs {
                out.push(self.program_files.join(&title).join(format!("{title}.exe")));
            }
        } else if self.allow_system_app_dirs {
            for dir in zenpie_x::process::system_extra_bin_dirs() {
                push_in(&mut out, dir);
            }
            if cfg!(target_os = "macos") {
                out.push(PathBuf::from(format!(
                    "/Applications/{title}.app/Contents/MacOS/cli"
                )));
                out.push(
                    self.home
                        .join("Applications")
                        .join(format!("{title}.app/Contents/MacOS/cli")),
                );
            }
        }

        out
    }

    #[must_use]
    pub fn with_skills_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.skills_dir = Some(dir.into());
        self
    }

    #[must_use]
    pub fn with_config_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.config_dir = dir.into();
        self
    }

    #[must_use]
    pub fn with_workspace(mut self, dir: Option<PathBuf>) -> Self {
        self.workspace = dir;
        self
    }

    #[must_use]
    pub fn with_path_env(mut self, path: Option<std::ffi::OsString>) -> Self {
        self.path_env = path;
        self
    }

    fn expand(&self, virtual_path: &str) -> Result<PathBuf, PluginError> {
        let (base, rest) = split_virtual(virtual_path).ok_or_else(|| {
            PluginError::invalid_input(
                "虚拟路径必须以 $HOME/、~/、$CONFIG_DIR/、$WORKSPACE/ 或 $ZENPIE_SKILLS/ 开头",
            )
        })?;
        let base = match base {
            VirtualRoot::Home => self.home.clone(),
            VirtualRoot::Config => self.config_dir.clone(),
            VirtualRoot::Workspace => self.workspace.clone().ok_or_else(|| {
                PluginError::capability_denied("当前没有打开项目（$WORKSPACE 未设置）")
            })?,
            VirtualRoot::ZenpieSkills => self.skills_dir.clone().ok_or_else(|| {
                PluginError::capability_denied("技能库只读目录（$ZENPIE_SKILLS）未配置")
            })?,
        };
        let rel = Path::new(rest);
        if rel
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err(PluginError::invalid_input("虚拟路径不允许 .. 或绝对路径"));
        }
        Ok(base.join(rel))
    }

    fn allowed_roots(&self, caps: &Capabilities) -> Vec<PathBuf> {
        caps.agent_paths
            .iter()
            .filter_map(|p| {
                let trimmed = p.trim_end_matches("/**").trim_end_matches("/*");
                self.expand(trimmed).ok()
            })
            .collect()
    }

    fn resolve(
        &self,
        caps: &Capabilities,
        virtual_path: &str,
    ) -> Result<Option<PathBuf>, PluginError> {
        let path = self.expand(virtual_path)?;
        let roots = self.allowed_roots(caps);
        if !roots.iter().any(|r| path.starts_with(r)) {
            return Err(PluginError::capability_denied(format!(
                "`{virtual_path}` 不在 agent_paths 白名单内"
            )));
        }
        let real = match std::fs::canonicalize(&path) {
            Ok(p) => p,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_err(&e)),
        };
        let real_roots: Vec<PathBuf> = roots
            .iter()
            .filter_map(|r| std::fs::canonicalize(r).ok())
            .collect();
        if real_roots.iter().any(|r| real.starts_with(r)) {
            Ok(Some(real))
        } else {
            Err(PluginError::capability_denied(format!(
                "`{virtual_path}` 解析到白名单之外（符号链接逃逸）"
            )))
        }
    }

    pub fn resolve_for_write(
        &self,
        caps: &Capabilities,
        virtual_path: &str,
    ) -> Result<PathBuf, PluginError> {
        if matches!(
            split_virtual(virtual_path),
            Some((VirtualRoot::ZenpieSkills, _))
        ) {
            return Err(PluginError::capability_denied(
                "`$ZENPIE_SKILLS/` 仅允许只读访问，禁止写入",
            ));
        }
        let path = self.expand(virtual_path)?;
        let entries: Vec<(PathBuf, bool)> = caps
            .agent_paths
            .iter()
            .filter_map(|p| {
                let glob = p.ends_with("/**") || p.ends_with("/*");
                let trimmed = p.trim_end_matches("/**").trim_end_matches("/*");
                self.expand(trimmed).ok().map(|r| (r, glob))
            })
            .collect();
        let allowed = |p: &Path, r: &Path, glob: bool| {
            if glob {
                p.starts_with(r) && p != r
            } else {
                p == r
            }
        };
        if !entries.iter().any(|(r, g)| allowed(&path, r, *g)) {
            return Err(PluginError::capability_denied(format!(
                "`{virtual_path}` 不在 agent_paths 白名单内"
            )));
        }
        let real = canonical_lenient(&path).map_err(|e| io_err(&e))?;
        let real_entries: Vec<(PathBuf, bool)> = entries
            .iter()
            .filter_map(|(r, g)| canonical_lenient(r).ok().map(|r| (r, *g)))
            .collect();
        if real_entries.iter().any(|(r, g)| allowed(&real, r, *g)) {
            Ok(real)
        } else {
            Err(PluginError::capability_denied(format!(
                "`{virtual_path}` 解析到白名单之外（符号链接逃逸）"
            )))
        }
    }
}

fn canonical_lenient(path: &Path) -> std::io::Result<PathBuf> {
    let mut rest = Vec::new();
    let mut cur = path;
    loop {
        match std::fs::canonicalize(cur) {
            Ok(base) => {
                let mut out = base;
                for seg in rest.iter().rev() {
                    out.push(seg);
                }
                return Ok(out);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let name = cur
                    .file_name()
                    .ok_or_else(|| std::io::Error::other("路径没有可规范化的祖先"))?;
                rest.push(name.to_os_string());
                cur = cur
                    .parent()
                    .ok_or_else(|| std::io::Error::other("路径没有可规范化的祖先"))?;
            }
            Err(e) => return Err(e),
        }
    }
}

impl LocalProbe for FsLocalProbe {
    fn path_exists(&self, caps: &Capabilities, virtual_path: &str) -> Result<bool, PluginError> {
        Ok(self.resolve(caps, virtual_path)?.is_some())
    }

    fn read_text_file(
        &self,
        caps: &Capabilities,
        virtual_path: &str,
        max_bytes: u32,
    ) -> Result<Option<String>, PluginError> {
        use std::io::Read as _;
        let Some(real) = self.resolve(caps, virtual_path)? else {
            return Ok(None);
        };
        let file = std::fs::File::open(&real).map_err(|e| io_err(&e))?;
        let mut bytes = Vec::with_capacity((max_bytes as usize).min(64 * 1024));
        file.take(u64::from(max_bytes))
            .read_to_end(&mut bytes)
            .map_err(|e| io_err(&e))?;
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    fn list_dir(
        &self,
        caps: &Capabilities,
        virtual_path: &str,
    ) -> Result<Vec<String>, PluginError> {
        let Some(real) = self.resolve(caps, virtual_path)? else {
            return Ok(Vec::new());
        };
        let mut names: Vec<String> = std::fs::read_dir(&real)
            .map_err(|e| io_err(&e))?
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        Ok(names)
    }

    fn probe_binary(
        &self,
        caps: &Capabilities,
        binary: &str,
    ) -> Result<Option<Value>, PluginError> {
        if !caps.probe_binaries.iter().any(|b| b == binary) {
            return Err(PluginError::capability_denied(format!(
                "`{binary}` 不在 probe_binaries 白名单内"
            )));
        }
        let exts: Vec<String> = if cfg!(windows) {
            std::env::var("PATHEXT")
                .unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_string())
                .split(';')
                .map(str::to_ascii_lowercase)
                .filter(|s| !s.is_empty())
                .collect()
        } else {
            vec![String::new()]
        };
        if let Some(path_env) = &self.path_env {
            let now = Instant::now();
            let mut guard = self
                .bin_index
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if guard
                .built_at
                .is_none_or(|t| now.duration_since(t) >= BIN_INDEX_TTL)
            {
                let mut entries = HashMap::new();
                for dir in std::env::split_paths(path_env) {
                    let Ok(rd) = std::fs::read_dir(&dir) else {
                        continue;
                    };
                    for entry in rd.flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        let key = if cfg!(windows) {
                            name.to_ascii_lowercase()
                        } else {
                            name
                        };
                        entries.entry(key).or_insert_with(|| entry.path());
                    }
                }
                guard.entries = entries;
                guard.built_at = Some(now);
            }
            for ext in &exts {
                let target = if cfg!(windows) {
                    format!("{binary}{ext}").to_ascii_lowercase()
                } else {
                    format!("{binary}{ext}")
                };
                if let Some(candidate) = guard.entries.get(&target)
                    && candidate.is_file()
                {
                    return Ok(Some(serde_json::json!({
                        "name": binary,
                        "path": candidate.display().to_string(),
                    })));
                }
            }
        }
        for candidate in self.standard_binary_candidates(binary, &exts) {
            if candidate.is_file() {
                return Ok(Some(serde_json::json!({
                    "name": binary,
                    "path": candidate.display().to_string(),
                })));
            }
        }
        Ok(None)
    }
}
