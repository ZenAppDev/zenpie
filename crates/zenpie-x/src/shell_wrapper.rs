use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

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

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ShellBlockError {
    InvalidAgentId(String),
    InvalidBinary(String),
    InvalidExecutablePath,
    InvalidMarkers,
    Drift,
}

impl std::fmt::Display for ShellBlockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidAgentId(v0) => write!(f, "无效的 Agent 标识 `{v0}`"),
            Self::InvalidBinary(v0) => write!(f, "无效的可执行文件名 `{v0}`"),
            Self::InvalidExecutablePath => f.write_str("无效的 ZenPie 可执行文件路径"),
            Self::InvalidMarkers => f.write_str("Shell 配置文件中的受管标记损坏、重复或未闭合"),
            Self::Drift => f.write_str("Shell 配置文件中的受管区块已被手动修改（SHA-256 漂移）"),
        }
    }
}

impl std::error::Error for ShellBlockError {}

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
        let mut anc = clean_cand.as_path();
        while !anc.exists() {
            match anc.parent() {
                Some(p) if !p.as_os_str().is_empty() => anc = p,
                _ => break,
            }
        }
        if anc.exists()
            && let Ok(canon_anc) = fs::canonicalize(anc)
            && !canon_anc.starts_with(&canon_home)
        {
            return false;
        }
    }
    true
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn discover_shell_profiles(home: &Path) -> Vec<ShellProfile> {
    let (zdotdir, xdg_config) = (env_dir("ZDOTDIR"), env_dir("XDG_CONFIG_HOME"));
    let shell_env = std::env::var("SHELL").ok();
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
    let mut push = |shell: ShellKind, path: PathBuf| {
        if !path_within_home(&home, &path) {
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
    };

    if is_windows {
        let mut docs_dirs = vec![home.join("Documents")];
        for var in ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"] {
            if let Some(d) = env_dir(var).map(|p| p.join("Documents"))
                && path_within_home(&home, &d)
                && !docs_dirs.contains(&d)
            {
                docs_dirs.push(d);
            }
        }
        let fallback_od = home.join("OneDrive").join("Documents");
        if fallback_od.is_dir() && !docs_dirs.contains(&fallback_od) {
            docs_dirs.push(fallback_od);
        }
        let subs = ["PowerShell", "WindowsPowerShell"];
        let existing: Vec<PathBuf> = docs_dirs
            .iter()
            .flat_map(|d| {
                subs.iter()
                    .map(move |s| d.join(s).join("Microsoft.PowerShell_profile.ps1"))
            })
            .filter(|p| p.is_file())
            .collect();
        if !existing.is_empty() {
            for p in existing {
                push(ShellKind::PowerShell, p);
            }
        } else {
            let target = docs_dirs
                .iter()
                .find(|d| subs.iter().any(|s| d.join(s).is_dir()))
                .or_else(|| docs_dirs.iter().skip(1).find(|d| d.is_dir()))
                .cloned()
                .unwrap_or_else(|| home.join("Documents"));
            for s in subs {
                push(
                    ShellKind::PowerShell,
                    target.join(s).join("Microsoft.PowerShell_profile.ps1"),
                );
            }
        }
        return out;
    }

    let active_shell = shell_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.rsplit(['/', '\\']).next())
        .map(str::to_ascii_lowercase);
    let in_home = |opt: Option<&Path>, fallback: PathBuf| {
        opt.filter(|d| path_within_home(&home, d))
            .map_or(fallback, Path::to_path_buf)
    };
    let zsh_dir = in_home(zdotdir, home.clone());
    let zshrc = zsh_dir.join(".zshrc");
    if zshrc.is_file() || active_shell.as_deref() == Some("zsh") {
        push(ShellKind::Zsh, zshrc);
    }
    let (bashrc, bash_profile) = (home.join(".bashrc"), home.join(".bash_profile"));
    let (rc_ok, prof_ok) = (bashrc.is_file(), bash_profile.is_file());
    if rc_ok {
        push(ShellKind::Bash, bashrc.clone());
    }
    if prof_ok {
        push(ShellKind::Bash, bash_profile.clone());
    }
    if !rc_ok && !prof_ok && active_shell.as_deref() == Some("bash") {
        push(
            ShellKind::Bash,
            if cfg!(target_os = "macos") {
                bash_profile
            } else {
                bashrc
            },
        );
    }
    let fish_dir = in_home(xdg_config_home, home.join(".config")).join("fish");
    let fish_config = fish_dir.join("config.fish");
    if fish_config.is_file() || fish_dir.is_dir() || active_shell.as_deref() == Some("fish") {
        push(ShellKind::Fish, fish_config);
    }
    drop(push);
    if out.is_empty() {
        let (shell, raw) = if cfg!(target_os = "macos") {
            (ShellKind::Zsh, zsh_dir.join(".zshrc"))
        } else {
            (ShellKind::Bash, home.join(".bashrc"))
        };
        if path_within_home(&home, &raw) {
            let path = clean_lexical(&raw);
            let exists = path.is_file();
            out.push(ShellProfile {
                shell,
                path,
                exists,
            });
        }
    }
    out
}

fn digest(body: &str) -> String {
    crate::crypto::sha256_hex(body.as_bytes())
}

fn parse_marker<'a>(line: &'a str, prefix: &str, suffix: &str) -> Option<&'a str> {
    let id = line.strip_prefix(prefix)?.strip_suffix(suffix)?;
    is_valid_agent_id(id).then_some(id)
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
            let id = parse_marker(trimmed, MARKER_BEGIN_PREFIX, MARKER_BEGIN_SUFFIX)
                .ok_or(ShellBlockError::InvalidMarkers)?;
            if current.is_some() {
                return Err(ShellBlockError::InvalidMarkers);
            }
            current = Some((id, pos, pos + line.len()));
        } else if trimmed.starts_with(MARKER_END_PREFIX) {
            let end_id = parse_marker(trimmed, MARKER_END_PREFIX, MARKER_END_SUFFIX)
                .ok_or(ShellBlockError::InvalidMarkers)?;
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
                let first_end = inner.find('\n').map_or(inner.len(), |i| i + 1);
                let first_line = inner[..first_end].trim_end_matches(['\r', '\n']);
                let Some(expected) = first_line
                    .strip_prefix(SHA256_HEADER_PREFIX)
                    .filter(|h| crate::is_sha256_hex(h))
                else {
                    return Err(ShellBlockError::Drift);
                };
                if !digest(&inner[first_end..]).eq_ignore_ascii_case(expected) {
                    return Err(ShellBlockError::Drift);
                }
                found = Some(LocatedBlock {
                    range: start..pos + line.len(),
                    sha256: expected.to_ascii_lowercase(),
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
        Ok(Some(b)) => ManagedBlockStatus::Present { sha256: b.sha256 },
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
            if result
                .trim_start_matches('\u{feff}')
                .bytes()
                .all(|b| b == b'\n' || b == b'\r')
            {
                result = if has_bom {
                    "\u{feff}".into()
                } else {
                    String::new()
                };
            }
        }
        return Ok(result);
    };
    if body.lines().any(|l| {
        let t = l.trim_end_matches(['\r', '\n']);
        t.starts_with(MARKER_BEGIN_PREFIX) || t.starts_with(MARKER_END_PREFIX)
    }) {
        return Err(ShellBlockError::InvalidMarkers);
    }
    let nl = if doc.split_once('\n').is_some_and(|(p, _)| p.ends_with('\r')) {
        "\r\n"
    } else {
        "\n"
    };
    let mut norm = body.replace("\r\n", "\n").replace('\n', nl);
    if !norm.is_empty() && !norm.ends_with(nl) {
        norm.push_str(nl);
    }
    let sha = digest(&norm);
    let mut block_text = format!(
        "{MARKER_BEGIN_PREFIX}{agent_id}{MARKER_BEGIN_SUFFIX}{nl}{SHA256_HEADER_PREFIX}{sha}{nl}{norm}{MARKER_END_PREFIX}{agent_id}{MARKER_END_SUFFIX}"
    );
    if let Some(block) = existing {
        if doc[block.range.clone()].ends_with('\n') {
            block_text.push_str(nl);
        }
        result.replace_range(block.range, &block_text);
    } else {
        if !result.trim_start_matches('\u{feff}').is_empty() && !result.ends_with('\n') {
            result.push_str(nl);
        }
        result.push_str(&block_text);
        result.push_str(nl);
    }
    Ok(result)
}

pub fn posix_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

fn fish_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\\', "\\\\").replace('\'', "\\'"))
}

pub fn powershell_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "''"))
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
    Ok(match shell {
        ShellKind::Zsh | ShellKind::Bash => {
            let q = posix_single_quote(exe_str);
            format!(
                "unalias {binary} 2>/dev/null || true\n{binary}() {{ if [ -x {q} ]; then {q} agent run {agent_id} \"$@\"; else command {binary} \"$@\"; fi; }}\n"
            )
        }
        ShellKind::Fish => {
            let q = fish_single_quote(exe_str);
            format!(
                "function {binary} --wraps={binary}\n    if test -x {q}; {q} agent run {agent_id} $argv; else; command {binary} $argv; end\nend\n"
            )
        }
        ShellKind::PowerShell => {
            let (q, qb) = (
                powershell_single_quote(exe_str),
                powershell_single_quote(binary),
            );
            format!(
                "function {binary} {{\n\
  $zpExe = {q}; $zpBin = (Get-Command -Name {qb} -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source\n\
  if (-not $zpBin) {{ $zpBin = {qb} }}\n\
  if (-not (Test-Path -LiteralPath $zpExe)) {{ & $zpBin @args; return }}\n\
  $zpLines = & $zpExe agent env {agent_id}\n\
  if (-not $zpLines) {{ & $zpBin @args; return }}\n\
  $zpEnv = @{{}}; $zpPreArgs = [System.Collections.Generic.List[string]]::new(); $zpPlain = [System.Collections.Generic.List[string]]::new(); $zpModelFlag = $null; $zpModel = $null\n\
  $zpLines | ForEach-Object {{ $idx = $_.IndexOf('='); if ($idx -le 0) {{ return }}; $k = $_.Substring(0, $idx); $v = $_.Substring($idx + 1)\n\
    switch ($k) {{ 'arg' {{ $zpPreArgs.Add($v) }} 'model_flag' {{ $zpModelFlag = $v }} 'model' {{ $zpModel = $v }} 'plain_arg' {{ $zpPlain.Add($v) }} 'binary' {{ if (Test-Path -LiteralPath $v) {{ $zpBin = $v }} }} default {{ if ($k -cmatch '^[A-Z][A-Z0-9_]*$') {{ $zpEnv[$k] = $v }} }} }} }}\n\
  $zpBypass = $false\n\
  foreach ($ua in $args) {{ $uas = [string]$ua; foreach ($pa in $zpPlain) {{ if ($uas -eq $pa -or ($pa.StartsWith('-') -and $uas.StartsWith(\"$pa=\"))) {{ $zpBypass = $true; break }} }}; if ($zpBypass) {{ break }} }}\n\
  if ($zpBypass) {{ & $zpBin @args; return }}\n\
  $zpFinalArgs = [System.Collections.Generic.List[string]]::new(); foreach ($a in $zpPreArgs) {{ $zpFinalArgs.Add($a) }}\n\
  if ($zpModelFlag -and $zpModel) {{ $zpHasModel = $false; $zpAltFlag = if ($zpModelFlag.StartsWith('--')) {{ $zpModelFlag.Substring(1) }} elseif ($zpModelFlag.StartsWith('-')) {{ \"-$zpModelFlag\" }} else {{ $zpModelFlag }}\n\
    foreach ($ua in $args) {{ $uas = [string]$ua; if ($uas -eq '--') {{ break }}; if ($uas -eq $zpModelFlag -or $uas -eq $zpAltFlag -or $uas.StartsWith(\"$zpModelFlag=\") -or $uas.StartsWith(\"$zpAltFlag=\")) {{ $zpHasModel = $true; break }} }}\n\
    if (-not $zpHasModel) {{ $zpFinalArgs.Add($zpModelFlag); $zpFinalArgs.Add($zpModel) }} }}\n\
  foreach ($ua in $args) {{ $zpFinalArgs.Add([string]$ua) }}\n\
  $zpSaved = @{{}}; try {{ foreach ($k in $zpEnv.Keys) {{ $zpSaved[$k] = [System.Environment]::GetEnvironmentVariable($k, 'Process'); [System.Environment]::SetEnvironmentVariable($k, $zpEnv[$k], 'Process') }}; & $zpBin @zpFinalArgs }} finally {{ foreach ($k in $zpSaved.Keys) {{ [System.Environment]::SetEnvironmentVariable($k, $zpSaved[$k], 'Process') }} }}\n\
}}\n"
            )
        }
    })
}

pub fn preview_install_wrapper(
    doc: &str,
    shell: ShellKind,
    agent_id: &str,
    binary: &str,
    zenpie_exe: &Path,
) -> Result<String, ShellBlockError> {
    edit_managed_block(
        doc,
        agent_id,
        Some(&render_wrapper_body(shell, agent_id, binary, zenpie_exe)?),
    )
}

pub fn preview_remove_wrapper(doc: &str, agent_id: &str) -> Result<String, ShellBlockError> {
    edit_managed_block(doc, agent_id, None)
}

pub fn apply_profile_edit(path: &Path, new_content: &str) -> io::Result<()> {
    crate::atomic_write(path, new_content.as_bytes())
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && has_exec_bit(&m))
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
    (raw.len() >= n && raw.is_char_boundary(n) && raw[..n].eq_ignore_ascii_case(prefix))
        .then(|| &raw[n..])
}

fn resolve_appdata(var: &str, home: Option<&Path>, sub: &str) -> Option<PathBuf> {
    env_dir(var).or_else(|| home.map(|h| h.join("AppData").join(sub)))
}

fn expand_home_prefix(raw: &str, home: Option<&Path>) -> PathBuf {
    let local = resolve_appdata("LOCALAPPDATA", home, "Local");
    let roaming = resolve_appdata("APPDATA", home, "Roaming");
    let program_files = env_dir("ProgramFiles");
    let program_files_x86 = env_dir("ProgramFiles(x86)");
    let table: [(&[&str], Option<&Path>); 5] = [
        (&["%LOCALAPPDATA%", "$LOCALAPPDATA"], local.as_deref()),
        (&["%APPDATA%", "$APPDATA"], roaming.as_deref()),
        (
            &["%ProgramFiles%", "$PROGRAMFILES"],
            program_files.as_deref(),
        ),
        (
            &["%ProgramFiles(x86)%", "$PROGRAMFILES_X86"],
            program_files_x86.as_deref(),
        ),
        (&["~", "$HOME", "%USERPROFILE%", "$USERPROFILE"], home),
    ];
    for (vars, base) in table {
        let Some(dir) = base else { continue };
        for v in vars {
            if raw.eq_ignore_ascii_case(v) {
                return dir.to_path_buf();
            }
            if let Some(rest) = strip_env_prefix_ci(raw, v)
                && let Some(tail) = rest.strip_prefix('/').or_else(|| rest.strip_prefix('\\'))
            {
                return dir.join(tail);
            }
        }
    }
    PathBuf::from(raw)
}

fn candidate_files_in_dir(dir: &Path, bin: &str) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let direct = dir.join(bin);
        if direct.extension().is_some() {
            return vec![direct];
        }
        let pathext =
            std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        let mut out: Vec<PathBuf> = pathext
            .split(';')
            .filter(|s| !s.is_empty())
            .map(|e| {
                let low = e.to_ascii_lowercase();
                let ext = if low.starts_with('.') {
                    low
                } else {
                    format!(".{low}")
                };
                dir.join(format!("{bin}{ext}"))
            })
            .collect();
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
    let ok =
        |cand: &Path| is_executable_file(cand) && self_exe.is_none_or(|me| !is_same_file(cand, me));
    let find_in_dir = |dir: &Path| candidate_files_in_dir(dir, bin).into_iter().find(|c| ok(c));

    if let Some(raw_path) = path_env
        && let Some(found) = std::env::split_paths(raw_path)
            .filter(|d| !d.as_os_str().is_empty())
            .find_map(|d| find_in_dir(&d))
    {
        return Some(found);
    }
    for raw in probe_paths
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        let expanded = expand_home_prefix(raw, home);
        if expanded.is_dir() {
            if let Some(found) = find_in_dir(&expanded) {
                return Some(found);
            }
        } else if ok(&expanded) {
            return Some(expanded);
        }
    }
    let mut fallback = Vec::new();
    if let Some(h) = home {
        fallback.extend(crate::process::user_extra_bin_dirs(h));
        #[cfg(windows)]
        {
            if let Some(a) = resolve_appdata("APPDATA", Some(h), "Roaming") {
                fallback.push(a.join("npm"));
            }
            if let Some(l) = resolve_appdata("LOCALAPPDATA", Some(h), "Local") {
                fallback.push(l.join("pnpm"));
                fallback.push(l.join("Programs"));
            }
            fallback.push(h.join("scoop").join("shims"));
        }
    }
    fallback.extend(crate::process::system_extra_bin_dirs());
    fallback.into_iter().find_map(|d| find_in_dir(&d))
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
        Ok(cmd.status()?.code().unwrap_or(1))
    }
}
