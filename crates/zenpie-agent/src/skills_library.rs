//! 本机受管技能库。锁文件的原子发布是安装提交点，技能正文与附件一律保存在 `<data>/skills/` 下，
//! 通过规范化 POSIX 相对 `path` 按需从磁盘读取，严禁将文件内容内联持久化进 `agent-settings.json`。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zenpie_decl::{Assignment, LoadMode, Targets, assignments_of};
use zenpie_host::bus::PluginError;
use zenpie_host::package::sha256_hex;
use zenpie_host::wasm::{MemorySettings, SettingsProvider};

use crate::HostError;
use crate::skills_discovery::{MAX_BYTES, Metadata, Review, directory_digest, portable_part};

/// Built-in Skills Hub identifier used when no external `skills` plugin overrides it.
pub const BUILTIN_SKILLS_HUB_ID: &str = "skills-hub";

/// POSIX relative subdirectory under `<data>/skills/` holding user-owned local/private skills.
pub const LOCAL_SKILLS_SUBDIR: &str = "local";

const LOCK: &str = "skills-lock.json";
const MODULE: &str = "default";

#[derive(Debug, Serialize, Deserialize)]
struct Installed {
    plugin: String,
    initial_assignment: Assignment,
    /// Normalized POSIX relative path under `<data>/skills/` (defaults to `<id>` for legacy lock entries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(flatten)]
    source: Metadata,
}

impl Installed {
    fn rel_path(&self, id: &str) -> Result<String, HostError> {
        match self.path.as_deref() {
            Some(p) => normalize_skill_rel_path(p),
            None => normalize_skill_rel_path(id),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Library {
    schema_version: u32,
    skills: BTreeMap<String, Installed>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            schema_version: 1,
            skills: BTreeMap::new(),
        }
    }
}

#[derive(Debug)]
pub(super) struct LocalSettings {
    pub(super) memory: MemorySettings,
    active_skills: Mutex<Option<String>>,
    data: PathBuf,
}

fn err(e: impl std::fmt::Display) -> HostError {
    HostError::Skill(e.to_string())
}

/// Normalize and strictly validate a POSIX relative skill path under `<data>/skills/`
/// (e.g. `"my-skill"` or `"local/my-skill"`). Rejects absolute paths, Windows drive prefixes,
/// backslashes, traversal (`..` / `.`), and non-portable segments.
pub fn normalize_skill_rel_path(raw: &str) -> Result<String, HostError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || trimmed.contains(':')
    {
        return Err(err(format!(
            "技能路径 `{raw}` 必须是相对于 skills 根目录的 POSIX 相对路径"
        )));
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.is_empty() || parts.len() > 8 {
        return Err(err(format!("技能路径 `{raw}` 层级不合法")));
    }
    for part in &parts {
        if !portable_part(part) {
            return Err(err(format!("技能路径 `{raw}` 包含非法段 `{part}`")));
        }
    }
    Ok(parts.join("/"))
}

/// Normalize and strictly validate a POSIX relative file path inside a skill directory
/// (e.g. `"SKILL.md"` or `"scripts/run.sh"`).
fn normalize_inner_rel_path(raw: &str) -> Result<String, HostError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || trimmed.contains(':')
    {
        return Err(err(format!("技能内部文件路径 `{raw}` 不合法")));
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.is_empty() || parts.len() > 16 {
        return Err(err(format!("技能内部文件路径 `{raw}` 层级不合法")));
    }
    for part in &parts {
        if !portable_part(part) {
            return Err(err(format!("技能内部文件路径 `{raw}` 包含非法段 `{part}`")));
        }
    }
    Ok(parts.join("/"))
}

fn resolve_skill_dir(skills_root: &Path, rel_path: &str) -> Result<PathBuf, HostError> {
    let norm = normalize_skill_rel_path(rel_path)?;
    ensure_directory(skills_root)?;
    let mut current = skills_root.to_owned();
    for part in norm.split('/') {
        current.push(part);
        ensure_directory(&current)?;
    }
    Ok(current)
}

fn write_local_skill_files(
    skills_root: &Path,
    rel_path: &str,
    files: &serde_json::Map<String, Value>,
) -> Result<(), HostError> {
    let norm = normalize_skill_rel_path(rel_path)?;
    fs::create_dir_all(skills_root).map_err(err)?;
    ensure_directory(skills_root)?;

    let mut dest = skills_root.to_owned();
    let mut validated: Vec<(String, String)> = Vec::with_capacity(files.len());
    let mut total_bytes = 0usize;
    for (k, v) in files {
        let Some(text) = v.as_str() else {
            return Err(err(format!("技能文件 `{k}` 内容必须是 UTF-8 文本")));
        };
        let norm_file = normalize_inner_rel_path(k)?;
        total_bytes = total_bytes.saturating_add(text.len());
        if total_bytes > MAX_BYTES {
            return Err(err("单个本地技能文件总大小超过上限"));
        }
        validated.push((norm_file, text.to_string()));
    }

    for part in norm.split('/') {
        dest.push(part);
        if dest.exists() {
            ensure_directory(&dest)?;
        } else {
            fs::create_dir(&dest).map_err(err)?;
        }
    }

    for (rel_file, content) in validated {
        let mut target = dest.clone();
        let mut parts = rel_file.split('/').peekable();
        while let Some(part) = parts.next() {
            target.push(part);
            if parts.peek().is_some() {
                if target.exists() {
                    ensure_directory(&target)?;
                } else {
                    fs::create_dir(&target).map_err(err)?;
                }
            }
        }
        if target.exists()
            && !fs::symlink_metadata(&target)
                .map_err(err)?
                .file_type()
                .is_file()
        {
            return Err(err(format!("技能路径 `{rel_file}` 不是普通文件")));
        }
        zenpie_x::atomic_write(&target, content.as_bytes()).map_err(err)?;
    }
    Ok(())
}

fn read_local_skill_dir(root: &Path) -> Result<BTreeMap<String, String>, HostError> {
    let mut out = BTreeMap::new();
    let mut remaining = MAX_BYTES;
    collect_dir_files(root, "", &mut remaining, &mut out)?;
    Ok(out)
}

fn collect_dir_files(
    dir: &Path,
    prefix: &str,
    remaining: &mut usize,
    out: &mut BTreeMap<String, String>,
) -> Result<(), HostError> {
    ensure_directory(dir)?;
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !portable_part(name_str) {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(err)?;
        if meta.file_type().is_symlink() {
            return Err(err(format!("受管技能目录包含符号链接 `{name_str}`")));
        }
        let rel = if prefix.is_empty() {
            name_str.to_string()
        } else {
            format!("{prefix}/{name_str}")
        };
        if meta.file_type().is_dir() {
            collect_dir_files(&path, &rel, remaining, out)?;
        } else if meta.file_type().is_file() {
            if out.len() >= 256 {
                return Err(err("技能文件数超过 256 上限"));
            }
            let mut bytes = Vec::new();
            File::open(&path)
                .map_err(err)?
                .take(*remaining as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(err)?;
            if bytes.len() > *remaining {
                return Err(err("技能内容总大小超过上限"));
            }
            *remaining -= bytes.len();
            if let Ok(text) = String::from_utf8(bytes) {
                out.insert(rel, text);
            }
        }
    }
    Ok(())
}

fn read_single_file_from_dir(root: &Path, rel: &str) -> Result<Vec<u8>, HostError> {
    let norm = normalize_inner_rel_path(rel)?;
    let mut path = root.to_owned();
    let mut parts = norm.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        if parts.peek().is_some() {
            ensure_directory(&path)?;
        }
    }
    let meta = fs::symlink_metadata(&path).map_err(|_| err(format!("文件 `{norm}` 不存在")))?;
    if !meta.file_type().is_file() {
        return Err(err(format!("技能文件 `{norm}` 不是普通文件")));
    }
    let mut bytes = Vec::new();
    File::open(&path)
        .map_err(err)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if bytes.len() > MAX_BYTES {
        return Err(err(format!("技能文件 `{norm}` 超过大小上限")));
    }
    Ok(bytes)
}

impl LocalSettings {
    pub(super) fn new(data: PathBuf) -> Self {
        Self {
            memory: MemorySettings::default(),
            active_skills: Mutex::default(),
            data,
        }
    }

    pub(super) fn set_active_skills(&self, id: Option<String>) {
        *self
            .active_skills
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = id;
    }

    fn skills_root(&self) -> PathBuf {
        self.data.join("skills")
    }

    /// Whether `skills-lock.json` contains at least one installed remote skill.
    pub(super) fn has_locked_skills(&self) -> bool {
        self.library().is_ok_and(|lib| !lib.skills.is_empty())
    }

    /// Whether `<data>/skills/local/` contains at least one local skill directory.
    pub(super) fn has_local_skills(&self) -> bool {
        let local_root = self.skills_root().join(LOCAL_SKILLS_SUBDIR);
        let Ok(entries) = fs::read_dir(local_root) else {
            return false;
        };
        entries.flatten().any(|entry| {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                return false;
            };
            portable_part(name_str)
                && fs::symlink_metadata(entry.path()).is_ok_and(|m| m.file_type().is_dir())
        })
    }

    fn library(&self) -> Result<Library, HostError> {
        let lock = self.data.join(LOCK);
        let bytes = match fs::read(lock) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Library::default()),
            Err(e) => return Err(err(e)),
        };
        let library: Library = serde_json::from_slice(&bytes).map_err(err)?;
        if library.schema_version != 1 {
            return Err(err("技能锁文件版本不受支持"));
        }
        Ok(library)
    }

    /// Return merged settings for `plugin`/`module`.
    ///
    /// When `include_files == false` (UI metadata & built-in lazy index), ZERO skill file contents
    /// are read from disk; each entry carries only lightweight metadata (`id`, `name`, `summary`,
    /// `origin`, normalized POSIX relative `path`, `source`, and `content_sha256` for locked remote
    /// skills). When `include_files == true` (legacy external Wasm `skills-hub` plugins), files are
    /// loaded on demand from disk without persisting them back into `agent-settings.json`.
    pub(super) fn view(
        &self,
        plugin: &str,
        module: &str,
        include_files: bool,
    ) -> Result<Value, HostError> {
        let value = self.memory.settings(plugin, module, None).map_err(err)?;
        if module != MODULE {
            return Ok(value);
        }
        self.merge(value, self.library()?, plugin, include_files)
    }

    fn merge(
        &self,
        mut value: Value,
        library: Library,
        plugin: &str,
        include_files: bool,
    ) -> Result<Value, HostError> {
        let skills_root = self.skills_root();
        // Normalize existing local/private skill entries in memory (attaching origin/path/source,
        // and lazily reading files from disk ONLY when `include_files == true`).
        if let Some(arr) = value.get_mut("skills").and_then(Value::as_array_mut) {
            for entry in arr.iter_mut() {
                let Some(id) = entry.get("id").and_then(Value::as_str).map(str::to_string) else {
                    continue;
                };
                if !valid_skill_id(&id) {
                    continue;
                }
                let rel_path = entry
                    .get("path")
                    .and_then(Value::as_str)
                    .and_then(|p| normalize_skill_rel_path(p).ok())
                    .unwrap_or_else(|| format!("{LOCAL_SKILLS_SUBDIR}/{id}"));
                if let Some(obj) = entry.as_object_mut() {
                    obj.entry("origin".to_string())
                        .or_insert_with(|| json!("local"));
                    obj.insert("path".to_string(), json!(rel_path));
                    obj.entry("source".to_string())
                        .or_insert_with(|| json!({"kind": "local"}));
                    if include_files {
                        if !obj.contains_key("files")
                            && let Ok(dir) = resolve_skill_dir(&skills_root, &rel_path)
                            && let Ok(files) = read_local_skill_dir(&dir)
                        {
                            obj.insert("files".to_string(), json!(files));
                        }
                    } else {
                        obj.remove("files");
                    }
                }
            }
        }

        // Merge locked remote/registry/git skills from `skills-lock.json`.
        for (id, installed) in library
            .skills
            .into_iter()
            .filter(|(_, s)| s.plugin == plugin)
        {
            let rel_path = installed.rel_path(&id)?;
            let source = installed.source;
            if !portable_part(&id) || id != source.name {
                return Err(err("技能锁文件包含非法 ID"));
            }
            let mut skill = json!({
                "id": id,
                "name": source.name,
                "summary": source.summary,
                "origin": "remote",
                "path": rel_path,
                "source": {
                    "kind": if source.from_skills_sh { "skills_sh" } else { "github" },
                    "repository": source.repository,
                    "subpath": source.subpath,
                    "commit_sha": source.commit_sha,
                },
                "content_sha256": source.content_sha256,
            });
            if include_files {
                let dir = resolve_skill_dir(&skills_root, &rel_path)?;
                skill["files"] = json!(read_verified(&dir, &source)?);
            }
            let skills = list(&mut value, "skills")?;
            skills.retain(|s| s["id"] != id);
            skills.push(skill);
            let assignments = list(&mut value, "assignments")?;
            if !assignments.iter().any(|a| a["id"] == id) {
                assignments.push(json!(installed.initial_assignment));
            }
        }
        Ok(value)
    }

    /// Compact and sanitize `skills-hub` settings BEFORE persisting to `agent-settings.json`:
    ///
    /// 1. Strips all locked remote skills (single source of truth is `skills-lock.json` + disk).
    /// 2. For any local/private skill carrying inline `"files"` blobs (e.g. from legacy bloated
    ///    `agent-settings.json` or UI/API creation), writes those files safely to
    ///    `<data>/skills/<rel_path>/` (defaulting to `local/<id>`) and strips `"files"` completely
    ///    so `agent-settings.json` NEVER stores file contents.
    /// 3. Ensures every remaining local skill metadata entry uses a validated POSIX relative `path`
    ///    and explicit `origin: "local"` / `source: { "kind": "local" }`.
    ///
    /// Returns `Ok(true)` if `value` was modified (compacted/migrated).
    pub(super) fn compact_for_persistence(
        &self,
        plugin: &str,
        module: &str,
        value: &mut Value,
    ) -> Result<bool, HostError> {
        if module != MODULE {
            return Ok(false);
        }
        let Some(obj) = value.as_object_mut() else {
            return Ok(false);
        };
        let Some(skills) = obj.get_mut("skills").and_then(Value::as_array_mut) else {
            return Ok(false);
        };
        let library = self.library()?;
        let skills_root = self.skills_root();
        let before_snapshot = Value::Array(skills.clone());

        let mut kept: Vec<Value> = Vec::with_capacity(skills.len());
        for mut skill in std::mem::take(skills) {
            let Some(id) = skill
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
            else {
                continue;
            };
            // Locked remote skills live solely in `skills-lock.json` + `<data>/skills/<rel_path>/`.
            if library.skills.get(&id).is_some_and(|s| s.plugin == plugin) {
                continue;
            }
            // Strip legacy remote entries whose files already live on disk under `<data>/skills/<id>/`.
            if skill.get("origin").and_then(Value::as_str) == Some("remote") {
                continue;
            }
            if !valid_skill_id(&id) || !portable_part(&id) {
                continue;
            }
            let rel_path = skill
                .get("path")
                .and_then(Value::as_str)
                .and_then(|p| normalize_skill_rel_path(p).ok())
                .unwrap_or_else(|| format!("{LOCAL_SKILLS_SUBDIR}/{id}"));

            if let Some(files_map) = skill.get("files").and_then(Value::as_object)
                && !files_map.is_empty()
            {
                write_local_skill_files(&skills_root, &rel_path, files_map)?;
            }

            let name = skill
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let summary = skill
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            // Always strip `files` and normalize lightweight local metadata only.
            if let Some(map) = skill.as_object_mut() {
                map.remove("files");
            }
            kept.push(json!({
                "id": id,
                "name": name,
                "summary": summary,
                "origin": "local",
                "path": rel_path,
                "source": {"kind": "local"},
            }));
        }

        let changed = before_snapshot != Value::Array(kept.clone());
        if kept.is_empty() {
            obj.remove("skills");
            return Ok(true);
        }
        obj.insert("skills".to_string(), Value::Array(kept));
        Ok(changed)
    }

    pub(super) fn install(
        &self,
        plugin: &str,
        review: &Review,
        mut agents: Vec<String>,
    ) -> Result<String, HostError> {
        if agents.len() > 64
            || agents
                .iter()
                .any(|agent| agent.len() > 64 || !portable_part(agent))
        {
            return Err(err("Agent 选择不合法"));
        }
        agents.sort_unstable();
        agents.dedup();
        let id = &review.metadata.name;
        let rel_path = normalize_skill_rel_path(id)?;
        let root = self.skills_root();
        fs::create_dir_all(&root).map_err(err)?;
        ensure_directory(&root)?;
        let install_lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(".install.lock"))
            .map_err(err)?;
        install_lock.lock().map_err(err)?;
        let mut library = self.library()?;
        let current = self.view(plugin, MODULE, false)?;
        let local_conflict = root.join(LOCAL_SKILLS_SUBDIR).join(id).exists();
        if local_conflict
            || library.skills.contains_key(id)
            || ["skills", "assignments"].iter().any(|key| {
                current[key].as_array().is_some_and(|items| {
                    items.iter().any(|item| {
                        item["id"]
                            .as_str()
                            .is_some_and(|old| old.eq_ignore_ascii_case(id))
                    })
                })
            })
        {
            return Err(err(format!("技能 {id} 已存在，请保留现有版本")));
        }
        let review_bytes = serde_json::to_vec(&review.files).map_err(err)?.len();
        if review_bytes > MAX_BYTES - 32 * 1024 {
            return Err(err("单个技能内容超过 16 MiB 上限"));
        }
        let installed = Installed {
            plugin: plugin.into(),
            path: Some(rel_path),
            source: review.metadata.clone(),
            initial_assignment: Assignment {
                id: id.clone(),
                label: id.clone(),
                enabled: true,
                targets: Targets::Specific { agents },
                load_mode: LoadMode::Static,
            },
        };
        library.skills.insert(id.clone(), installed);
        let bytes = serde_json::to_vec_pretty(&library).map_err(err)?;
        let dest = root.join(id);
        match fs::symlink_metadata(&dest) {
            // 若上次在发布锁文件前终止，只有与本次审阅完全一致的文件才可继续提交。
            Ok(_) if read_verified(&dest, &review.metadata).is_ok() => (),
            Ok(_) => return Err(err(format!("受管目录 {id} 已存在且与审阅内容不同"))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let staged = tempfile::Builder::new()
                    .prefix(".skill-")
                    .tempdir_in(&root)
                    .map_err(err)?;
                for (name, text) in &review.files {
                    let path = staged.path().join(name);
                    if let Some(parent) = path.parent() {
                        fs::create_dir_all(parent).map_err(err)?;
                    }
                    let mut file = File::options()
                        .write(true)
                        .create_new(true)
                        .open(path)
                        .map_err(err)?;
                    file.write_all(text.as_bytes())
                        .and_then(|()| file.sync_all())
                        .map_err(err)?;
                }
                fs::rename(staged.path(), &dest).map_err(err)?;
                #[cfg(unix)]
                File::open(&root)
                    .and_then(|dir| dir.sync_all())
                    .map_err(err)?;
            }
            Err(e) => return Err(err(e)),
        }
        zenpie_x::atomic_write_restricted(&self.data.join(LOCK), &bytes).map_err(err)?;
        Ok(id.clone())
    }

    /// Execute a built-in Skills Hub operation (`list-index` / `load-skill` / `load-asset`)
    /// directly in-process with lazy on-disk reads via POSIX relative `path`.
    pub(super) fn builtin_call(
        &self,
        plugin: &str,
        function: &str,
        args: &Value,
    ) -> Result<Value, HostError> {
        let library = self.library()?;
        let settings = self.view(plugin, MODULE, false)?;
        let skills_root = self.skills_root();
        match function {
            "list-index" => {
                Ok(self.builtin_list_index(&settings, &library, &skills_root, &args["scope"]))
            }
            "load-skill" => self.builtin_load_skill(
                &settings,
                &library,
                &skills_root,
                args["skill-id"].as_str().unwrap_or_default(),
            ),
            "load-asset" => self.builtin_load_asset(
                &settings,
                &library,
                &skills_root,
                args["skill-id"].as_str().unwrap_or_default(),
                args["rel-path"].as_str().unwrap_or_default(),
            ),
            other => Err(HostError::Plugin(format!(
                "内置 Skills Hub 不支持方法 `{other}`"
            ))),
        }
    }

    fn read_skill_files(
        &self,
        entry: &SkillMeta,
        library: &Library,
        skills_root: &Path,
    ) -> Result<BTreeMap<String, String>, HostError> {
        let dir = resolve_skill_dir(skills_root, &entry.path)?;
        if let Some(installed) = library.skills.get(&entry.id) {
            read_verified(&dir, &installed.source)
        } else {
            read_local_skill_dir(&dir)
        }
    }

    fn builtin_list_index(
        &self,
        settings: &Value,
        library: &Library,
        skills_root: &Path,
        scope: &Value,
    ) -> Value {
        let agent = scope.get("agent").and_then(Value::as_str);
        let assigned = assignments_of(settings);
        let items: Vec<Value> = parse_skill_metas(settings)
            .into_iter()
            .filter_map(|s| {
                let (visible, mode) = match assigned.iter().find(|a| a.id == s.id) {
                    Some(a) => (a.visible_to(agent), a.load_mode),
                    None => (true, LoadMode::Static),
                };
                if !visible {
                    return None;
                }
                let mut item = json!({
                    "id": s.id,
                    "name": s.name,
                    "summary": s.summary,
                    "origin": s.origin,
                    "path": s.path,
                    "source": s.source,
                    "load_mode": mode,
                });
                if mode == LoadMode::Static
                    && let Ok(files) = self.read_skill_files(&s, library, skills_root)
                {
                    item["files"] = json!(files);
                }
                Some(item)
            })
            .collect();
        json!({"skills": items})
    }

    fn builtin_load_skill(
        &self,
        settings: &Value,
        library: &Library,
        skills_root: &Path,
        id: &str,
    ) -> Result<Value, HostError> {
        let s = parse_skill_metas(settings)
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| HostError::Skill(format!("技能 {id} 不存在")))?;
        let dir = resolve_skill_dir(skills_root, &s.path)?;
        let body = if let Some(installed) = library.skills.get(&s.id) {
            let files = read_verified(&dir, &installed.source)?;
            files.get("SKILL.md").cloned().unwrap_or_default()
        } else {
            let bytes = read_single_file_from_dir(&dir, "SKILL.md")?;
            String::from_utf8(bytes).map_err(err)?
        };
        Ok(json!({
            "id": s.id,
            "name": s.name,
            "origin": s.origin,
            "path": s.path,
            "body": body,
        }))
    }

    fn builtin_load_asset(
        &self,
        settings: &Value,
        library: &Library,
        skills_root: &Path,
        id: &str,
        rel: &str,
    ) -> Result<Value, HostError> {
        let s = parse_skill_metas(settings)
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| HostError::Skill(format!("技能 {id} 不存在")))?;
        let norm_rel = normalize_inner_rel_path(rel)?;
        let dir = resolve_skill_dir(skills_root, &s.path)?;
        let bytes = if let Some(installed) = library.skills.get(&s.id) {
            let files = read_verified(&dir, &installed.source)?;
            files
                .get(&norm_rel)
                .ok_or_else(|| HostError::Skill(format!("技能 {id} 没有文件 {norm_rel}")))?
                .as_bytes()
                .to_vec()
        } else {
            read_single_file_from_dir(&dir, &norm_rel)?
        };
        Ok(json!(encode_base64(&bytes)))
    }
}

struct SkillMeta {
    id: String,
    name: String,
    summary: String,
    origin: String,
    path: String,
    source: Value,
}

fn valid_skill_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn parse_skill_metas(settings: &Value) -> Vec<SkillMeta> {
    settings
        .get("skills")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let id = s.get("id")?.as_str()?.to_string();
            if !valid_skill_id(&id) {
                return None;
            }
            let path = s
                .get("path")
                .and_then(Value::as_str)
                .and_then(|p| normalize_skill_rel_path(p).ok())
                .unwrap_or_else(|| format!("{LOCAL_SKILLS_SUBDIR}/{id}"));
            let origin = s
                .get("origin")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| "local".to_string());
            let source = s
                .get("source")
                .cloned()
                .filter(|v| !v.is_null())
                .unwrap_or_else(|| json!({"kind": origin}));
            Some(SkillMeta {
                name: s
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_string(),
                summary: s
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                id,
                origin,
                path,
                source,
            })
        })
        .collect()
}

/// Minimal standard RFC 4648 Base64 encoder (zero extra dependencies).
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

impl SettingsProvider for LocalSettings {
    fn settings(
        &self,
        plugin: &str,
        module: &str,
        scope: Option<&str>,
    ) -> Result<Value, PluginError> {
        let is_skills = self
            .active_skills
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_deref()
            == Some(plugin);
        if !is_skills {
            return self.memory.settings(plugin, module, scope);
        }
        // 仅向外部 `Slot::Skills` Wasm 插件传递轻量元数据（不含内联 `files`），
        // 技能正文与附件由插件通过只读 `$ZENPIE_SKILLS/**` 虚拟根按需懒读，避免触发 16 MiB ABI 上限。
        self.view(plugin, module, false)
            .map_err(|e| PluginError::internal(e.to_string()))
    }
}

fn list<'a>(value: &'a mut Value, key: &str) -> Result<&'a mut Vec<Value>, HostError> {
    if !value.is_object() {
        return Err(err("本机插件设置不是 JSON 对象"));
    }
    if value.get(key).is_none() {
        value[key] = json!([]);
    }
    value[key]
        .as_array_mut()
        .ok_or_else(|| err(format!("设置 {key} 不是数组")))
}

fn ensure_directory(path: &Path) -> Result<(), HostError> {
    if !fs::symlink_metadata(path)
        .map_err(err)?
        .file_type()
        .is_dir()
    {
        return Err(err("受管技能目录包含符号链接或特殊文件"));
    }
    Ok(())
}

fn read_verified(root: &Path, source: &Metadata) -> Result<BTreeMap<String, String>, HostError> {
    let mut remaining = MAX_BYTES;
    let mut files = BTreeMap::new();
    ensure_directory(root.parent().ok_or_else(|| err("受管技能缺少父目录"))?)?;
    ensure_directory(root)?;
    if source.file_hashes.len() > 256
        || !source.file_hashes.contains_key("SKILL.md")
        || directory_digest(&source.file_hashes) != source.content_sha256
    {
        return Err(err("技能锁文件的内容摘要无效"));
    }
    for (name, hash) in &source.file_hashes {
        let mut path = root.to_owned();
        let mut parts = name.split('/').peekable();
        while let Some(part) = parts.next() {
            if !portable_part(part) {
                return Err(err("技能锁文件包含越界路径"));
            }
            path.push(part);
            if parts.peek().is_some() {
                ensure_directory(&path)?;
            }
        }
        if !fs::symlink_metadata(&path)
            .map_err(err)?
            .file_type()
            .is_file()
        {
            return Err(err(format!("受管技能文件 {name} 不再是普通文件")));
        }
        let mut bytes = Vec::new();
        File::open(&path)
            .map_err(err)?
            .take(remaining as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(err)?;
        if bytes.len() > remaining || sha256_hex(&bytes) != *hash {
            return Err(err(format!(
                "技能 {} 的 {name} 已修改，需要重新审阅",
                source.name
            )));
        }
        remaining -= bytes.len();
        files.insert(name.clone(), String::from_utf8(bytes).map_err(err)?);
    }
    Ok(files)
}
