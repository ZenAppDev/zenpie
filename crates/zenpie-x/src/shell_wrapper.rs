//! Zero-C cross-platform Shell wrapper primitives:
//!
//! - Shell profile discovery confined within `$HOME` / `%USERPROFILE%`;
//! - Managed block editing (`# >>> zenpie <agent_id> >>>` / `# <<< zenpie <agent_id> <<<`) with
//!   SHA-256 drift detection and byte-preserving removal;
//! - Host-owned fixed shell function templates for POSIX (`zsh`/`bash`), `fish`, and PowerShell
//!   (plugins NEVER supply shell code);
//! - Self-excluding real binary resolution (`find_real_binary`) preventing wrapper recursion;
//! - Cross-platform process execution (`exec_or_run`: Unix `exec` in-place replacement, Windows
//!   child spawn with exit code forwarding).

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

const MARKER_BEGIN_PREFIX: &str = "# >>> zenpie ";
const MARKER_BEGIN_SUFFIX: &str = " >>>";
const MARKER_END_PREFIX: &str = "# <<< zenpie ";
const MARKER_END_SUFFIX: &str = " <<<";
const SHA256_HEADER_PREFIX: &str = "# zenpie-sha256: ";

/// Supported interactive shell families for host-managed wrapper installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShellKind {
    /// Zsh (`$ZDOTDIR/.zshrc` or `~/.zshrc`).
    Zsh,
    /// Bash (`~/.bashrc` / `~/.bash_profile`).
    Bash,
    /// Fish (`$XDG_CONFIG_HOME/fish/config.fish` or `~/.config/fish/config.fish`).
    Fish,
    /// Windows PowerShell 5.1 and PowerShell 7+ (`pwsh`) `$PROFILE`.
    PowerShell,
}

impl ShellKind {
    /// Stable lowercase identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Zsh => "zsh",
            Self::Bash => "bash",
            Self::Fish => "fish",
            Self::PowerShell => "powershell",
        }
    }
}

/// A discovered user shell profile file inside `$HOME` / `%USERPROFILE%`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellProfile {
    /// Shell family for template selection.
    pub shell: ShellKind,
    /// Absolute profile path confined within the user's home directory.
    pub path: PathBuf,
    /// Whether the profile file already exists on disk.
    pub exists: bool,
}

/// Errors produced when rendering or editing managed shell wrapper blocks.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ShellBlockError {
    /// Agent identifier is empty or contains unsafe characters.
    #[error("无效的 Agent 标识 `{0}`")]
    InvalidAgentId(String),
    /// Binary name is empty, contains path separators, or has unsafe shell characters.
    #[error("无效的可执行文件名 `{0}`")]
    InvalidBinary(String),
    /// ZenPie executable path is empty or contains NUL / control characters.
    #[error("无效的 ZenPie 可执行文件路径")]
    InvalidExecutablePath,
    /// Managed block markers are malformed, unclosed, nested, or duplicated.
    #[error("Shell 配置文件中的受管标记损坏、重复或未闭合")]
    InvalidMarkers,
    /// The managed block body was modified externally (SHA-256 mismatch).
    #[error("Shell 配置文件中的受管区块已被手动修改（SHA-256 漂移）")]
    Drift,
}

/// Inspection status of a specific agent's managed block inside a shell profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagedBlockStatus {
    /// No managed block for this agent exists in the file.
    Absent,
    /// A valid, unmodified managed block exists with the recorded body digest.
    Present { sha256: String },
    /// A block for this agent exists, but its body or digest line was manually modified.
    Drifted,
    /// Markers in the document are malformed, nested, unclosed, or duplicated.
    Malformed,
}

/// Validate a logical `agent_id` suitable for shell markers and CLI arguments.
pub fn is_valid_agent_id(agent_id: &str) -> bool {
    let bytes = agent_id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Validate a bare executable name suitable for a shell function name.
pub fn is_valid_binary_name(binary: &str) -> bool {
    let bytes = binary.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn clean_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn path_within_home(home: &Path, candidate: &Path) -> bool {
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return false;
    }
    let clean_home = clean_lexical(&crate::strip_verbatim_prefix(home));
    let clean_cand = clean_lexical(&crate::strip_verbatim_prefix(candidate));
    if !clean_cand.starts_with(&clean_home) {
        return false;
    }
    // If both exist (or nearest existing ancestor exists), also confirm via canonicalize so
    // symlinks cannot escape `$HOME`.
    if let Ok(canon_home) = fs::canonicalize(&clean_home) {
        let mut ancestor = clean_cand.as_path();
        while !ancestor.exists() {
            match ancestor.parent() {
                Some(p) if !p.as_os_str().is_empty() => ancestor = p,
                _ => break,
            }
        }
        if ancestor.exists()
            && let Ok(canon_anc) = fs::canonicalize(ancestor)
            && !canon_anc.starts_with(&canon_home)
        {
            return false;
        }
    }
    true
}

fn shell_basename(shell_env: Option<&str>) -> Option<&str> {
    let raw = shell_env?.trim();
    if raw.is_empty() {
        return None;
    }
    raw.rsplit(['/', '\\']).next().filter(|s| !s.is_empty())
}

/// Discover user shell profile paths confined within `home` using the current process environment.
pub fn discover_shell_profiles(home: &Path) -> Vec<ShellProfile> {
    let zdotdir = std::env::var_os("ZDOTDIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let shell_env = std::env::var("SHELL").ok();
    let xdg_config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    discover_shell_profiles_with(
        home,
        zdotdir.as_deref(),
        shell_env.as_deref(),
        xdg_config.as_deref(),
        cfg!(windows),
    )
}

/// Deterministic shell profile discovery with explicit environment inputs (for cross-platform tests).
pub fn discover_shell_profiles_with(
    home: &Path,
    zdotdir: Option<&Path>,
    shell_env: Option<&str>,
    xdg_config_home: Option<&Path>,
    is_windows: bool,
) -> Vec<ShellProfile> {
    let home = crate::strip_verbatim_prefix(home);
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    fn push_profile(
        out: &mut Vec<ShellProfile>,
        seen: &mut BTreeSet<PathBuf>,
        home: &Path,
        shell: ShellKind,
        path: PathBuf,
    ) {
        if !path_within_home(home, &path) {
            return;
        }
        let clean = clean_lexical(&path);
        if seen.insert(clean.clone()) {
            let exists = clean.is_file();
            out.push(ShellProfile {
                shell,
                path: clean,
                exists,
            });
        }
    }

    if is_windows {
        let pwsh_profile = home
            .join("Documents")
            .join("PowerShell")
            .join("Microsoft.PowerShell_profile.ps1");
        let winps_profile = home
            .join("Documents")
            .join("WindowsPowerShell")
            .join("Microsoft.PowerShell_profile.ps1");
        let pwsh_exists = pwsh_profile.is_file();
        let winps_exists = winps_profile.is_file();
        if pwsh_exists || winps_exists {
            if pwsh_exists {
                push_profile(
                    &mut out,
                    &mut seen,
                    &home,
                    ShellKind::PowerShell,
                    pwsh_profile,
                );
            }
            if winps_exists {
                push_profile(
                    &mut out,
                    &mut seen,
                    &home,
                    ShellKind::PowerShell,
                    winps_profile,
                );
            }
        } else {
            // Neither exists yet: target both PowerShell 7+ and Windows PowerShell 5.1 profiles.
            push_profile(
                &mut out,
                &mut seen,
                &home,
                ShellKind::PowerShell,
                pwsh_profile,
            );
            push_profile(
                &mut out,
                &mut seen,
                &home,
                ShellKind::PowerShell,
                winps_profile,
            );
        }
        return out;
    }

    let active_shell = shell_basename(shell_env).map(str::to_ascii_lowercase);

    // 1. Zsh (`$ZDOTDIR/.zshrc` if confined inside `$HOME`, otherwise `~/.zshrc`).
    let zsh_dir = zdotdir
        .filter(|d| path_within_home(&home, d))
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.clone());
    let zshrc = zsh_dir.join(".zshrc");
    if zshrc.is_file() || active_shell.as_deref() == Some("zsh") {
        push_profile(&mut out, &mut seen, &home, ShellKind::Zsh, zshrc);
    }

    // 2. Bash (`~/.bashrc` and `~/.bash_profile`).
    let bashrc = home.join(".bashrc");
    let bash_profile = home.join(".bash_profile");
    let bashrc_exists = bashrc.is_file();
    let bash_profile_exists = bash_profile.is_file();
    if bashrc_exists {
        push_profile(&mut out, &mut seen, &home, ShellKind::Bash, bashrc.clone());
    }
    if bash_profile_exists {
        push_profile(
            &mut out,
            &mut seen,
            &home,
            ShellKind::Bash,
            bash_profile.clone(),
        );
    }
    if !bashrc_exists && !bash_profile_exists && active_shell.as_deref() == Some("bash") {
        if cfg!(target_os = "macos") {
            push_profile(&mut out, &mut seen, &home, ShellKind::Bash, bash_profile);
        } else {
            push_profile(&mut out, &mut seen, &home, ShellKind::Bash, bashrc);
        }
    }

    // 3. Fish (`$XDG_CONFIG_HOME/fish/config.fish` if inside `$HOME`, otherwise `~/.config/fish/config.fish`).
    let config_root = xdg_config_home
        .filter(|d| path_within_home(&home, d))
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.join(".config"));
    let fish_dir = config_root.join("fish");
    let fish_config = fish_dir.join("config.fish");
    if fish_config.is_file() || fish_dir.is_dir() || active_shell.as_deref() == Some("fish") {
        push_profile(&mut out, &mut seen, &home, ShellKind::Fish, fish_config);
    }

    // Fallback when `$HOME` has no shell profile files and `$SHELL` is unset/unrecognized.
    if out.is_empty() {
        if cfg!(target_os = "macos") {
            push_profile(
                &mut out,
                &mut seen,
                &home,
                ShellKind::Zsh,
                zsh_dir.join(".zshrc"),
            );
        } else {
            push_profile(
                &mut out,
                &mut seen,
                &home,
                ShellKind::Bash,
                home.join(".bashrc"),
            );
        }
    }

    out
}

fn digest(body: &str) -> String {
    crate::crypto::sha256_hex(body.as_bytes())
}

fn parse_begin_marker(line: &str) -> Option<&str> {
    let id = line
        .strip_prefix(MARKER_BEGIN_PREFIX)?
        .strip_suffix(MARKER_BEGIN_SUFFIX)?;
    is_valid_agent_id(id).then_some(id)
}

fn parse_end_marker(line: &str) -> Option<&str> {
    let id = line
        .strip_prefix(MARKER_END_PREFIX)?
        .strip_suffix(MARKER_END_SUFFIX)?;
    is_valid_agent_id(id).then_some(id)
}

fn parse_sha256_line(line: &str) -> Option<&str> {
    let hex = line.strip_prefix(SHA256_HEADER_PREFIX)?;
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hex)
}

struct LocatedBlock {
    range: Range<usize>,
    sha256: String,
}

fn locate_block(doc: &str, agent_id: &str) -> Result<Option<LocatedBlock>, ShellBlockError> {
    let mut found: Option<LocatedBlock> = None;
    let mut current: Option<(&str, usize, usize)> = None;
    let mut pos = doc.len() - doc.trim_start_matches('\u{feff}').len();

    for line in doc[pos..].split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.starts_with(MARKER_BEGIN_PREFIX) {
            let id = parse_begin_marker(trimmed).ok_or(ShellBlockError::InvalidMarkers)?;
            if current.is_some() {
                return Err(ShellBlockError::InvalidMarkers);
            }
            current = Some((id, pos, pos + line.len()));
        } else if trimmed.starts_with(MARKER_END_PREFIX) {
            let end_id = parse_end_marker(trimmed).ok_or(ShellBlockError::InvalidMarkers)?;
            let (open_id, start, content_start) =
                current.take().ok_or(ShellBlockError::InvalidMarkers)?;
            if open_id != end_id {
                return Err(ShellBlockError::InvalidMarkers);
            }
            if open_id == agent_id {
                if found.is_some() {
                    return Err(ShellBlockError::InvalidMarkers);
                }
                let inner = &doc[content_start..pos];
                let first_line_end = inner.find('\n').map_or(inner.len(), |idx| idx + 1);
                let first_line = inner[..first_line_end].trim_end_matches(['\r', '\n']);
                let Some(expected_sha) = parse_sha256_line(first_line) else {
                    return Err(ShellBlockError::Drift);
                };
                let body = &inner[first_line_end..];
                if !digest(body).eq_ignore_ascii_case(expected_sha) {
                    return Err(ShellBlockError::Drift);
                }
                found = Some(LocatedBlock {
                    range: start..pos + line.len(),
                    sha256: expected_sha.to_ascii_lowercase(),
                });
            }
        }
        pos += line.len();
    }

    if current.is_some() {
        return Err(ShellBlockError::InvalidMarkers);
    }
    Ok(found)
}

/// Inspect the managed block status for `agent_id` in `doc` without modifying text.
pub fn inspect_managed_block(doc: &str, agent_id: &str) -> ManagedBlockStatus {
    if !is_valid_agent_id(agent_id) {
        return ManagedBlockStatus::Malformed;
    }
    match locate_block(doc, agent_id) {
        Ok(Some(block)) => ManagedBlockStatus::Present {
            sha256: block.sha256,
        },
        Ok(None) => ManagedBlockStatus::Absent,
        Err(ShellBlockError::Drift) => ManagedBlockStatus::Drifted,
        Err(_) => ManagedBlockStatus::Malformed,
    }
}

/// Preview inserting, updating, or removing (`body = None`) a managed block for `agent_id`.
///
/// Preserves UTF-8 BOM, CRLF vs LF line endings, and all surrounding user bytes. Fails closed
/// with [`ShellBlockError::Drift`] if an existing block was edited by the user.
pub fn edit_managed_block(
    doc: &str,
    agent_id: &str,
    body: Option<&str>,
) -> Result<String, ShellBlockError> {
    if !is_valid_agent_id(agent_id) {
        return Err(ShellBlockError::InvalidAgentId(agent_id.to_string()));
    }
    let existing = locate_block(doc, agent_id)?;
    let mut result = doc.to_owned();

    let Some(body) = body else {
        if let Some(block) = existing {
            result.replace_range(block.range, "");
            // If only whitespace/newlines remain (no user content), clean trailing empty lines.
            let has_bom = result.starts_with('\u{feff}');
            let without_bom = result.trim_start_matches('\u{feff}');
            if without_bom.bytes().all(|b| b == b'\n' || b == b'\r') {
                result.clear();
                if has_bom {
                    result.push('\u{feff}');
                }
            }
        }
        return Ok(result);
    };

    if body.lines().any(|line| {
        let t = line.trim_end_matches(['\r', '\n']);
        t.starts_with(MARKER_BEGIN_PREFIX) || t.starts_with(MARKER_END_PREFIX)
    }) {
        return Err(ShellBlockError::InvalidMarkers);
    }

    let newline = if doc
        .split_once('\n')
        .is_some_and(|(prefix, _)| prefix.ends_with('\r'))
    {
        "\r\n"
    } else {
        "\n"
    };

    let mut normalized_body = body.replace("\r\n", "\n").replace('\n', newline);
    if !normalized_body.is_empty() && !normalized_body.ends_with(newline) {
        normalized_body.push_str(newline);
    }
    let sha = digest(&normalized_body);
    let mut block_text = format!(
        "{MARKER_BEGIN_PREFIX}{agent_id}{MARKER_BEGIN_SUFFIX}{newline}\
         {SHA256_HEADER_PREFIX}{sha}{newline}\
         {normalized_body}\
         {MARKER_END_PREFIX}{agent_id}{MARKER_END_SUFFIX}"
    );

    if let Some(block) = existing {
        if doc[block.range.clone()].ends_with('\n') {
            block_text.push_str(newline);
        }
        result.replace_range(block.range, &block_text);
    } else {
        if !result.trim_start_matches('\u{feff}').is_empty() && !result.ends_with('\n') {
            result.push_str(newline);
        }
        result.push_str(&block_text);
        result.push_str(newline);
    }

    Ok(result)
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

fn fish_single_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            _ => out.push(ch),
        }
    }
    out.push('\'');
    out
}

fn powershell_single_quote(raw: &str) -> String {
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

/// Render the host-owned fixed shell wrapper function body for `shell`.
///
/// Plugins never supply shell code: only validated `agent_id`, `binary`, and `zenpie_exe` are
/// interpolated using shell-specific single-quote escaping.
pub fn render_wrapper_body(
    shell: ShellKind,
    agent_id: &str,
    binary: &str,
    zenpie_exe: &Path,
) -> Result<String, ShellBlockError> {
    if !is_valid_agent_id(agent_id) {
        return Err(ShellBlockError::InvalidAgentId(agent_id.to_string()));
    }
    if !is_valid_binary_name(binary) {
        return Err(ShellBlockError::InvalidBinary(binary.to_string()));
    }
    let clean_exe = crate::strip_verbatim_prefix(zenpie_exe);
    let exe_str = clean_exe
        .to_str()
        .filter(|s| !s.is_empty() && !s.chars().any(|c| c == '\0' || c.is_control()))
        .ok_or(ShellBlockError::InvalidExecutablePath)?;

    let body = match shell {
        ShellKind::Zsh | ShellKind::Bash => {
            let quoted = posix_single_quote(exe_str);
            format!(
                "unalias {binary} 2>/dev/null || true\n\
                 {binary}() {{\n\
                   if [ -x {quoted} ]; then {quoted} agent run {agent_id} \"$@\"; else command {binary} \"$@\"; fi\n\
                 }}\n"
            )
        }
        ShellKind::Fish => {
            let quoted = fish_single_quote(exe_str);
            format!(
                "function {binary} --wraps={binary}\n\
                     if test -x {quoted}\n\
                         {quoted} agent run {agent_id} $argv\n\
                     else\n\
                         command {binary} $argv\n\
                     end\n\
                 end\n"
            )
        }
        ShellKind::PowerShell => {
            let quoted = powershell_single_quote(exe_str);
            let quoted_bin = powershell_single_quote(binary);
            format!(
                "function {binary} {{\n\
                     $zpExe = {quoted}\n\
                     $zpBin = (Get-Command -Name {quoted_bin} -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source\n\
                     if (-not $zpBin) {{ $zpBin = {quoted_bin} }}\n\
                     if (-not (Test-Path -LiteralPath $zpExe)) {{\n\
                         & $zpBin @args\n\
                         return\n\
                     }}\n\
                     $zpLines = & $zpExe agent env {agent_id}\n\
                     if (-not $zpLines) {{\n\
                         & $zpBin @args\n\
                         return\n\
                     }}\n\
                     $zpEnv = @{{}}\n\
                     $zpPreArgs = New-Object System.Collections.Generic.List[string]\n\
                     $zpPlain = New-Object System.Collections.Generic.List[string]\n\
                     $zpModelFlag = $null\n\
                     $zpModel = $null\n\
                     $zpLines | ForEach-Object {{\n\
                         $idx = $_.IndexOf('=')\n\
                         if ($idx -le 0) {{ return }}\n\
                         $k = $_.Substring(0, $idx)\n\
                         $v = $_.Substring($idx + 1)\n\
                         switch ($k) {{\n\
                             'arg' {{ $zpPreArgs.Add($v) }}\n\
                             'model_flag' {{ $zpModelFlag = $v }}\n\
                             'model' {{ $zpModel = $v }}\n\
                             'plain_arg' {{ $zpPlain.Add($v) }}\n\
                             'binary' {{ if (Test-Path -LiteralPath $v) {{ $zpBin = $v }} }}\n\
                             default {{\n\
                                 if ($k -cmatch '^[A-Z][A-Z0-9_]*$') {{ $zpEnv[$k] = $v }}\n\
                             }}\n\
                         }}\n\
                     }}\n\
                     $zpBypass = $false\n\
                     foreach ($ua in $args) {{\n\
                         $uas = [string]$ua\n\
                         foreach ($pa in $zpPlain) {{\n\
                             if ($uas -eq $pa -or ($pa.StartsWith('-') -and $uas.StartsWith(\"$pa=\"))) {{\n\
                                 $zpBypass = $true\n\
                                 break\n\
                             }}\n\
                         }}\n\
                         if ($zpBypass) {{ break }}\n\
                     }}\n\
                     if ($zpBypass) {{\n\
                         & $zpBin @args\n\
                         return\n\
                     }}\n\
                     $zpFinalArgs = New-Object System.Collections.Generic.List[string]\n\
                     foreach ($a in $zpPreArgs) {{ $zpFinalArgs.Add($a) }}\n\
                     if ($zpModelFlag -and $zpModel) {{\n\
                         $zpHasModel = $false\n\
                         $zpAltFlag = if ($zpModelFlag.StartsWith('--')) {{ $zpModelFlag.Substring(1) }} elseif ($zpModelFlag.StartsWith('-')) {{ \"-$zpModelFlag\" }} else {{ $zpModelFlag }}\n\
                         foreach ($ua in $args) {{\n\
                             $uas = [string]$ua\n\
                             if ($uas -eq '--') {{ break }}\n\
                             if ($uas -eq $zpModelFlag -or $uas -eq $zpAltFlag -or $uas.StartsWith(\"$zpModelFlag=\") -or $uas.StartsWith(\"$zpAltFlag=\")) {{\n\
                                 $zpHasModel = $true\n\
                                 break\n\
                             }}\n\
                         }}\n\
                         if (-not $zpHasModel) {{\n\
                             $zpFinalArgs.Add($zpModelFlag)\n\
                             $zpFinalArgs.Add($zpModel)\n\
                         }}\n\
                     }}\n\
                     foreach ($ua in $args) {{ $zpFinalArgs.Add([string]$ua) }}\n\
                     $zpSaved = @{{}}\n\
                     try {{\n\
                         foreach ($k in $zpEnv.Keys) {{\n\
                             $zpSaved[$k] = [System.Environment]::GetEnvironmentVariable($k, 'Process')\n\
                             [System.Environment]::SetEnvironmentVariable($k, $zpEnv[$k], 'Process')\n\
                         }}\n\
                         & $zpBin @zpFinalArgs\n\
                     }} finally {{\n\
                         foreach ($k in $zpSaved.Keys) {{\n\
                             [System.Environment]::SetEnvironmentVariable($k, $zpSaved[$k], 'Process')\n\
                         }}\n\
                     }}\n\
                 }}\n"
            )
        }
    };

    Ok(body)
}

/// Pure-text preview of installing or updating the managed wrapper block in a shell profile.
pub fn preview_install_wrapper(
    doc: &str,
    shell: ShellKind,
    agent_id: &str,
    binary: &str,
    zenpie_exe: &Path,
) -> Result<String, ShellBlockError> {
    let body = render_wrapper_body(shell, agent_id, binary, zenpie_exe)?;
    edit_managed_block(doc, agent_id, Some(&body))
}

/// Pure-text preview of removing the managed wrapper block from a shell profile.
pub fn preview_remove_wrapper(doc: &str, agent_id: &str) -> Result<String, ShellBlockError> {
    edit_managed_block(doc, agent_id, None)
}

/// Atomically persist a previewed shell profile edit to disk.
pub fn apply_profile_edit(path: &Path, new_content: &str) -> io::Result<()> {
    crate::atomic_write(path, new_content.as_bytes())
}

// ------------------------------------------------------------------ Binary lookup & exec

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b))
            && ma.dev() == mb.dev()
            && ma.ino() == mb.ino()
        {
            return true;
        }
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => crate::strip_verbatim_prefix(a) == crate::strip_verbatim_prefix(b),
    }
}

fn expand_home_prefix(raw: &str, home: Option<&Path>) -> PathBuf {
    if let Some(h) = home {
        if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
            return h.join(rest);
        }
        if let Some(rest) = raw
            .strip_prefix("$HOME/")
            .or_else(|| raw.strip_prefix("$HOME\\"))
        {
            return h.join(rest);
        }
        if raw == "~" || raw == "$HOME" {
            return h.to_path_buf();
        }
    }
    PathBuf::from(raw)
}

fn candidate_files_in_dir(dir: &Path, bin: &str) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut out = Vec::new();
        let direct = dir.join(bin);
        if direct.extension().is_some() {
            out.push(direct);
            return out;
        }
        let pathext =
            std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        for ext in pathext.split(';').filter(|s| !s.is_empty()) {
            let ext = if ext.starts_with('.') {
                ext.to_ascii_lowercase()
            } else {
                format!(".{}", ext.to_ascii_lowercase())
            };
            out.push(dir.join(format!("{bin}{ext}")));
        }
        out.push(direct);
        out
    }
    #[cfg(not(windows))]
    {
        vec![dir.join(bin)]
    }
}

/// Find the real executable for `bin`, skipping `zenpie` itself to prevent recursion.
///
/// Search order:
/// 1. Current `PATH` directories (in user order);
/// 2. Explicit `probe_paths` (expanding `~/` and `$HOME/`);
/// 3. Standard Unix user & system fallback directories (`zenpie_x::process`).
pub fn find_real_binary(bin: &str, probe_paths: &[String]) -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH");
    let home = crate::dirs::home_dir();
    let self_exe = std::env::current_exe().ok();
    find_real_binary_with(
        bin,
        probe_paths,
        path_env.as_deref(),
        home.as_deref(),
        self_exe.as_deref(),
    )
}

/// Deterministic real-binary lookup with injectable `PATH`, `HOME`, and current executable path.
pub fn find_real_binary_with(
    bin: &str,
    probe_paths: &[String],
    path_env: Option<&OsStr>,
    home: Option<&Path>,
    self_exe: Option<&Path>,
) -> Option<PathBuf> {
    if !is_valid_binary_name(bin) {
        return None;
    }

    let check_candidate = |cand: &Path| -> bool {
        if !is_executable_file(cand) {
            return false;
        }
        if let Some(me) = self_exe
            && is_same_file(cand, me)
        {
            return false;
        }
        true
    };

    // 1. Search current PATH entries in order.
    if let Some(raw_path) = path_env {
        for dir in std::env::split_paths(raw_path) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            for cand in candidate_files_in_dir(&dir, bin) {
                if check_candidate(&cand) {
                    return Some(cand);
                }
            }
        }
    }

    // 2. Search explicit probe_paths (either file paths or directories containing `bin`).
    for raw in probe_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let expanded = expand_home_prefix(trimmed, home);
        if expanded.is_dir() {
            for cand in candidate_files_in_dir(&expanded, bin) {
                if check_candidate(&cand) {
                    return Some(cand);
                }
            }
        } else if check_candidate(&expanded) {
            return Some(expanded);
        }
    }

    // 3. Fallback to standard Unix user/system executable directories.
    #[cfg(unix)]
    {
        let mut fallback_dirs = Vec::new();
        if let Some(h) = home {
            fallback_dirs.extend(crate::process::user_extra_bin_dirs(h));
        }
        fallback_dirs.extend(crate::process::system_extra_bin_dirs());
        for dir in fallback_dirs {
            for cand in candidate_files_in_dir(&dir, bin) {
                if check_candidate(&cand) {
                    return Some(cand);
                }
            }
        }
    }

    None
}

/// Execute `bin_path` with `args` and `env_overrides`.
///
/// - On Unix: uses `CommandExt::exec` for zero-overhead in-place process replacement (never
///   returns `Ok` on success).
/// - On Windows: spawns child process inheriting console stdio and forwards its exit code.
pub fn exec_or_run<S, K, V>(
    bin_path: &Path,
    args: &[S],
    env_overrides: &[(K, V)],
) -> io::Result<i32>
where
    S: AsRef<OsStr>,
    K: AsRef<OsStr>,
    V: AsRef<OsStr>,
{
    let mut cmd = std::process::Command::new(bin_path);
    cmd.args(args);
    for (k, v) in env_overrides {
        cmd.env(k, v);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(cmd.exec())
    }

    #[cfg(not(unix))]
    {
        let status = cmd.status()?;
        Ok(status.code().unwrap_or(1))
    }
}

#[cfg(test)]
mod tests;
