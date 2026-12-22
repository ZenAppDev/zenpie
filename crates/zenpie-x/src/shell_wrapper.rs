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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShellKind {
    Zsh,
    Bash,
    Fish,
    PowerShell,
}

impl ShellKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Zsh => "zsh",
            Self::Bash => "bash",
            Self::Fish => "fish",
            Self::PowerShell => "powershell",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellProfile {
    pub shell: ShellKind,
    pub path: PathBuf,
    pub exists: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ShellBlockError {
    #[error("无效的 Agent 标识 `{0}`")]
    InvalidAgentId(String),
    #[error("无效的可执行文件名 `{0}`")]
    InvalidBinary(String),
    #[error("无效的 ZenPie 可执行文件路径")]
    InvalidExecutablePath,
    #[error("Shell 配置文件中的受管标记损坏、重复或未闭合")]
    InvalidMarkers,
    #[error("Shell 配置文件中的受管区块已被手动修改（SHA-256 漂移）")]
    Drift,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagedBlockStatus {
    Absent,
    Present { sha256: String },
    Drifted,
    Malformed,
}

pub fn is_valid_agent_id(agent_id: &str) -> bool {
    is_valid_binary_name(agent_id) && !agent_id.contains('.')
}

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
        let mut docs_dirs: Vec<PathBuf> = vec![home.join("Documents")];
        for var in ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"] {
            if let Some(raw) = std::env::var_os(var).filter(|v| !v.is_empty()) {
                let candidate = PathBuf::from(raw).join("Documents");
                if path_within_home(&home, &candidate) && !docs_dirs.iter().any(|d| d == &candidate)
                {
                    docs_dirs.push(candidate);
                }
            }
        }
        let default_onedrive_docs = home.join("OneDrive").join("Documents");
        if default_onedrive_docs.is_dir() && !docs_dirs.iter().any(|d| d == &default_onedrive_docs)
        {
            docs_dirs.push(default_onedrive_docs);
        }

        let mut existing_profiles = Vec::new();
        for docs in &docs_dirs {
            for sub in ["PowerShell", "WindowsPowerShell"] {
                let p = docs.join(sub).join("Microsoft.PowerShell_profile.ps1");
                if p.is_file() {
                    existing_profiles.push(p);
                }
            }
        }
        if !existing_profiles.is_empty() {
            for p in existing_profiles {
                push_profile(&mut out, &mut seen, &home, ShellKind::PowerShell, p);
            }
        } else {
            let target_docs = docs_dirs
                .iter()
                .find(|d| d.join("PowerShell").is_dir() || d.join("WindowsPowerShell").is_dir())
                .or_else(|| docs_dirs.iter().skip(1).find(|d| d.is_dir()))
                .cloned()
                .unwrap_or_else(|| home.join("Documents"));
            for sub in ["PowerShell", "WindowsPowerShell"] {
                push_profile(
                    &mut out,
                    &mut seen,
                    &home,
                    ShellKind::PowerShell,
                    target_docs
                        .join(sub)
                        .join("Microsoft.PowerShell_profile.ps1"),
                );
            }
        }
        return out;
    }

    let active_shell = shell_basename(shell_env).map(str::to_ascii_lowercase);

    let zsh_dir = zdotdir
        .filter(|d| path_within_home(&home, d))
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.clone());
    let zshrc = zsh_dir.join(".zshrc");
    if zshrc.is_file() || active_shell.as_deref() == Some("zsh") {
        push_profile(&mut out, &mut seen, &home, ShellKind::Zsh, zshrc);
    }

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

    let config_root = xdg_config_home
        .filter(|d| path_within_home(&home, d))
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.join(".config"));
    let fish_dir = config_root.join("fish");
    let fish_config = fish_dir.join("config.fish");
    if fish_config.is_file() || fish_dir.is_dir() || active_shell.as_deref() == Some("fish") {
        push_profile(&mut out, &mut seen, &home, ShellKind::Fish, fish_config);
    }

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

pub fn posix_single_quote(raw: &str) -> String {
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

pub fn powershell_single_quote(raw: &str) -> String {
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

pub fn preview_remove_wrapper(doc: &str, agent_id: &str) -> Result<String, ShellBlockError> {
    edit_managed_block(doc, agent_id, None)
}

pub fn apply_profile_edit(path: &Path, new_content: &str) -> io::Result<()> {
    crate::atomic_write(path, new_content.as_bytes())
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file() && has_exec_bit(&meta)
}

#[cfg(unix)]
fn has_exec_bit(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn has_exec_bit(_meta: &fs::Metadata) -> bool {
    true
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

fn strip_env_prefix_ci<'a>(raw: &'a str, prefix: &str) -> Option<&'a str> {
    let n = prefix.len();
    if raw.len() >= n && raw.is_char_boundary(n) && raw[..n].eq_ignore_ascii_case(prefix) {
        Some(&raw[n..])
    } else {
        None
    }
}

fn expand_home_prefix(raw: &str, home: Option<&Path>) -> PathBuf {
    let local_appdata = std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join("AppData").join("Local")));
    let appdata = std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join("AppData").join("Roaming")));

    for (prefixes, base) in [
        (
            &[
                "%LOCALAPPDATA%/",
                "%LOCALAPPDATA%\\",
                "$LOCALAPPDATA/",
                "$LOCALAPPDATA\\",
            ][..],
            local_appdata.as_deref(),
        ),
        (
            &["%APPDATA%/", "%APPDATA%\\", "$APPDATA/", "$APPDATA\\"][..],
            appdata.as_deref(),
        ),
        (
            &[
                "~/",
                "~\\",
                "$HOME/",
                "$HOME\\",
                "%USERPROFILE%/",
                "%USERPROFILE%\\",
                "$USERPROFILE/",
                "$USERPROFILE\\",
            ][..],
            home,
        ),
    ] {
        if let Some(dir) = base {
            for prefix in prefixes {
                if let Some(rest) = strip_env_prefix_ci(raw, prefix) {
                    return dir.join(rest);
                }
            }
        }
    }
    if let Some(h) = home
        && (raw == "~"
            || raw.eq_ignore_ascii_case("$HOME")
            || raw.eq_ignore_ascii_case("%USERPROFILE%")
            || raw.eq_ignore_ascii_case("$USERPROFILE"))
    {
        return h.to_path_buf();
    }
    if let Some(dir) = local_appdata
        && (raw.eq_ignore_ascii_case("%LOCALAPPDATA%") || raw.eq_ignore_ascii_case("$LOCALAPPDATA"))
    {
        return dir;
    }
    if let Some(dir) = appdata
        && (raw.eq_ignore_ascii_case("%APPDATA%") || raw.eq_ignore_ascii_case("$APPDATA"))
    {
        return dir;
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

    let mut fallback_dirs = Vec::new();
    if let Some(h) = home {
        fallback_dirs.extend(crate::process::user_extra_bin_dirs(h));
        #[cfg(windows)]
        {
            let appdata = std::env::var_os("APPDATA")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| h.join("AppData").join("Roaming"));
            let local_appdata = std::env::var_os("LOCALAPPDATA")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| h.join("AppData").join("Local"));
            fallback_dirs.push(appdata.join("npm"));
            fallback_dirs.push(local_appdata.join("pnpm"));
            fallback_dirs.push(local_appdata.join("Programs"));
            fallback_dirs.push(h.join("scoop").join("shims"));
        }
    }
    fallback_dirs.extend(crate::process::system_extra_bin_dirs());
    for dir in fallback_dirs {
        for cand in candidate_files_in_dir(&dir, bin) {
            if check_candidate(&cand) {
                return Some(cand);
            }
        }
    }

    None
}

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
