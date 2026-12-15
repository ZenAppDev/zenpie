use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::Capabilities;
use crate::bus::PluginError;

use super::storage::io_err;

/// `host-local-probe` 的实现（仅 `zenpie-agent` 本地加载器注入，03-plugin-abi.md 的「WIT 接口分层」一节）。
pub trait LocalProbe: Send + Sync + 'static {
    /// 路径是否存在。
    fn path_exists(&self, caps: &Capabilities, virtual_path: &str) -> Result<bool, PluginError>;
    /// 读文本文件（截断到 `max_bytes`）；不存在返回 `None`。
    fn read_text_file(
        &self,
        caps: &Capabilities,
        virtual_path: &str,
        max_bytes: u32,
    ) -> Result<Option<String>, PluginError>;
    /// 列目录。
    fn list_dir(&self, caps: &Capabilities, virtual_path: &str)
    -> Result<Vec<String>, PluginError>;
    /// 在 `PATH` 里找二进制；找不到返回 `None`。
    fn probe_binary(&self, caps: &Capabilities, binary: &str)
    -> Result<Option<Value>, PluginError>;
}

/// 虚拟路径的根。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VirtualRoot {
    Home,
    Config,
    Workspace,
    /// 只读技能库根目录（`<data>/skills/`，仅 `skills` 槽位插件只读懒读使用）。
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

/// 以真实文件系统实现的只读探测，按 `agent_paths` 白名单与规范化后的真实路径守门（03-plugin-abi.md 的「加载器的七个阶段」一节）。
#[derive(Debug, Clone)]
pub struct FsLocalProbe {
    home: PathBuf,
    config_dir: PathBuf,
    local_app_data: PathBuf,
    allow_system_app_dirs: bool,
    workspace: Option<PathBuf>,
    skills_dir: Option<PathBuf>,
    path_env: Option<std::ffi::OsString>,
}

/// 平台配置目录：Windows `%APPDATA%`；其余平台 `$XDG_CONFIG_HOME` 或 `~/.config`
/// （opencode、zed 等 CLI 工具在 macOS 上同样使用 `~/.config`）。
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

impl FsLocalProbe {
    /// 以指定的 `$HOME` 构造（测试传沙箱目录，严禁触碰真实用户目录）。
    pub fn new(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        let skills_dir = home.join(".zenpie/data/skills");
        Self {
            config_dir: home.join(".config"),
            local_app_data: home.join("AppData").join("Local"),
            allow_system_app_dirs: false,
            home,
            workspace: None,
            skills_dir: Some(skills_dir),
            path_env: std::env::var_os("PATH"),
        }
    }

    /// 以当前用户真实目录构造（`$CONFIG_DIR` 按平台规则解析）。生产路径专用。
    pub fn for_current_user(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        let skills_dir = zenpie_x::dirs::Dirs::resolve(None)
            .map(|d| d.data.join("skills"))
            .unwrap_or_else(|_| home.join(".zenpie/data/skills"));
        Self {
            config_dir: default_config_dir(&home),
            local_app_data: default_local_app_data_dir(&home),
            allow_system_app_dirs: true,
            skills_dir: Some(skills_dir),
            ..Self::new(home)
        }
    }

    /// Generic convention-based non-PATH executable install locations for whitelisted binaries.
    ///
    /// Works automatically for any binary name with zero tool-specific hardcoding.
    /// Strictly checks executable binary files only — NEVER inspects config directories or
    /// config files so leftover/third-party configs can never trigger false positives.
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

        // Generic user bin & version-manager directories (all scoped strictly under `self.home`).
        for dir in zenpie_x::process::user_extra_bin_dirs(&self.home) {
            push_in(&mut out, dir);
        }

        // Generic tool-specific home directories.
        let dot_dir = self.home.join(format!(".{binary}"));
        push_in(&mut out, dot_dir.join("bin"));
        push_in(&mut out, dot_dir.join("agent").join("bin"));
        push_in(&mut out, dot_dir.join("local"));

        // Platform-specific system package managers & application install conventions.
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
        } else if self.allow_system_app_dirs {
            for dir in zenpie_x::process::system_extra_bin_dirs() {
                push_in(&mut out, dir);
            }
            if cfg!(target_os = "macos") {
                out.push(PathBuf::from(format!(
                    "/Applications/{title}.app/Contents/MacOS/cli"
                )));
            }
        }

        out
    }

    /// 覆盖 `$ZENPIE_SKILLS` 技能库根目录（只读，供 `zenpie-agent` 按实际 `<data>/skills` 绑定）。
    #[must_use]
    pub fn with_skills_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.skills_dir = Some(dir.into());
        self
    }

    /// 覆盖 `$CONFIG_DIR`。
    #[must_use]
    pub fn with_config_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.config_dir = dir.into();
        self
    }

    /// 设置 `$WORKSPACE`（Project Profile 的项目根目录）；未设置时 `$WORKSPACE/...` 一律拒绝。
    #[must_use]
    pub fn with_workspace(mut self, dir: Option<PathBuf>) -> Self {
        self.workspace = dir;
        self
    }

    /// 覆盖 `PATH`（测试用）。
    #[must_use]
    pub fn with_path_env(mut self, path: Option<std::ffi::OsString>) -> Self {
        self.path_env = path;
        self
    }

    /// 把 `$HOME/` / `~/` / `$CONFIG_DIR/` / `$WORKSPACE/` / `$ZENPIE_SKILLS/` 开头的虚拟路径展开成真实路径；拒绝 `..` 与绝对路径。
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

    /// 白名单前缀：`$HOME/.codex/**` → `<home>/.codex`。
    fn allowed_roots(&self, caps: &Capabilities) -> Vec<PathBuf> {
        caps.agent_paths
            .iter()
            .filter_map(|p| {
                let trimmed = p.trim_end_matches("/**").trim_end_matches("/*");
                self.expand(trimmed).ok()
            })
            .collect()
    }

    /// 核验并返回规范化后的真实路径；不存在时返回 `Ok(None)`。
    ///
    /// 先在规范化之前比一次（防 `..`），再对存在的路径 `canonicalize` 后比一次（防符号链接逃逸）。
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

    /// 写入前的白名单复核：返回真实路径（目标或父目录可以尚不存在）。
    ///
    /// 与只读探测同样两次比较：展开后的字面路径必须在白名单前缀内（防 `..`），
    /// 已存在部分规范化后也必须在规范化的白名单前缀内（防符号链接逃逸）。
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
        // (根, 是否目录通配)：通配条目只放行其下的路径，精确条目只放行它自己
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

/// 规范化路径；不存在的尾段原样拼回（它们还不存在，不可能是符号链接）。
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
        // 只定位、不执行：执行外部二进制取版本号需要子进程回收与超时（属于 zenpie-x 的 `process` 模块），这里不做。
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
            for dir in std::env::split_paths(path_env) {
                for ext in &exts {
                    let candidate = dir.join(format!("{binary}{ext}"));
                    if candidate.is_file() {
                        return Ok(Some(serde_json::json!({
                            "name": binary,
                            "path": candidate.display().to_string(),
                        })));
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_binary_discovers_version_manager_bins_without_path_and_keeps_sandbox_isolated() {
        let home = tempfile::tempdir().expect("home");
        let ext = if cfg!(windows) { ".exe" } else { "" };

        let volta_bin = home
            .path()
            .join(".volta")
            .join("bin")
            .join(format!("pi{ext}"));
        let mise_bin = home
            .path()
            .join(".local")
            .join("share")
            .join("mise")
            .join("shims")
            .join(format!("claude{ext}"));
        let nvm_bin = home
            .path()
            .join(".nvm")
            .join("versions")
            .join("node")
            .join("v22.14.0")
            .join("bin")
            .join(format!("codex{ext}"));

        for p in [&volta_bin, &mise_bin, &nvm_bin] {
            std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
            std::fs::write(p, "bin").expect("write");
        }

        let caps = Capabilities {
            probe_binaries: vec!["pi".into(), "claude".into(), "codex".into(), "sh".into()],
            ..Capabilities::default()
        };
        let probe = FsLocalProbe::new(home.path()).with_path_env(None);

        let pi = probe
            .probe_binary(&caps, "pi")
            .expect("pi")
            .expect("pi found in volta");
        assert_eq!(pi["path"], volta_bin.display().to_string());

        let claude = probe
            .probe_binary(&caps, "claude")
            .expect("claude")
            .expect("claude found in mise");
        assert_eq!(claude["path"], mise_bin.display().to_string());

        let codex = probe
            .probe_binary(&caps, "codex")
            .expect("codex")
            .expect("codex found in nvm");
        assert_eq!(codex["path"], nvm_bin.display().to_string());

        // 沙箱 probe (allow_system_app_dirs = false) 绝不回退到宿主系统目录
        assert!(probe.probe_binary(&caps, "sh").expect("sh").is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn current_user_probe_candidates_include_homebrew_and_usr_local() {
        let home = tempfile::tempdir().expect("home");
        let probe = FsLocalProbe::for_current_user(home.path()).with_path_env(None);
        let candidates = probe.standard_binary_candidates("pi", &[String::new()]);
        assert!(candidates.contains(&PathBuf::from("/opt/homebrew/bin/pi")));
        assert!(candidates.contains(&PathBuf::from("/usr/local/bin/pi")));
    }
}
