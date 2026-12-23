use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zenpie_decl::{Assignment, LoadMode, Targets};
use zenpie_host::bus::PluginError;
use zenpie_host::wasm::{MemorySettings, SettingsProvider};
use zenpie_x::crypto::sha256_hex;

use crate::HostError;
use crate::skills_discovery::{MAX_BYTES, Metadata, Review, directory_digest, portable_part};

pub const LOCAL_SKILLS_SUBDIR: &str = "local";

const LOCK: &str = "skills-lock.json";
const MODULE: &str = "default";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Installed {
    plugin: String,
    initial_assignment: Assignment,
    path: String,
    #[serde(flatten)]
    source: Metadata,
}

impl Installed {
    fn rel_path(&self) -> Result<String, HostError> {
        normalize_skill_rel_path(&self.path)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
struct CachedLibrary {
    modified: Option<SystemTime>,
    len: u64,
    library: Arc<Library>,
}

#[derive(Debug)]
pub(super) struct LocalSettings {
    pub(super) memory: MemorySettings,
    active_skills: Mutex<Option<String>>,
    library_cache: Mutex<Option<CachedLibrary>>,
    data: PathBuf,
}

fn err(e: impl std::fmt::Display) -> HostError {
    HostError::Skill(e.to_string())
}

fn normalize_rel_path(raw: &str, max_depth: usize, label: &str) -> Result<String, HostError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || trimmed.contains(':')
    {
        return Err(err(format!("{label} `{raw}` 不合法")));
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.is_empty() || parts.len() > max_depth {
        return Err(err(format!("{label} `{raw}` 层级不合法")));
    }
    for part in &parts {
        if !portable_part(part) {
            return Err(err(format!("{label} `{raw}` 包含非法段 `{part}`")));
        }
    }
    Ok(parts.join("/"))
}

pub fn normalize_skill_rel_path(raw: &str) -> Result<String, HostError> {
    normalize_rel_path(raw, 8, "技能路径")
}

pub(crate) fn normalize_inner_rel_path(raw: &str) -> Result<String, HostError> {
    normalize_rel_path(raw, 16, "技能内部文件路径")
}

#[cfg(test)]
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

impl LocalSettings {
    pub(super) fn new(data: PathBuf) -> Self {
        Self {
            memory: MemorySettings::default(),
            active_skills: Mutex::default(),
            library_cache: Mutex::default(),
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

    fn invalidate_library_cache(&self) {
        *self
            .library_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    fn library_uncached(&self) -> Result<Library, HostError> {
        let lock = self.data.join(LOCK);
        let bytes = match fs::read(lock) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Library::default()),
            Err(e) => return Err(err(e)),
        };
        let library: Library = zenpie_x::json::from_slice(&bytes).map_err(err)?;
        if library.schema_version != 1 {
            return Err(err("技能锁文件版本不受支持"));
        }
        Ok(library)
    }

    fn library_cached(&self) -> Result<Arc<Library>, HostError> {
        let lock = self.data.join(LOCK);
        let meta = match fs::metadata(&lock) {
            Ok(meta) => Some((meta.modified().ok(), meta.len())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(err(e)),
        };
        if let Some((modified, len)) = meta
            && let Some(cached) = self
                .library_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
            && cached.modified == modified
            && cached.len == len
        {
            return Ok(Arc::clone(&cached.library));
        }
        let Some((modified, len)) = meta else {
            self.invalidate_library_cache();
            return Ok(Arc::new(Library::default()));
        };
        let bytes = match fs::read(&lock) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.invalidate_library_cache();
                return Ok(Arc::new(Library::default()));
            }
            Err(e) => return Err(err(e)),
        };
        let library: Library = zenpie_x::json::from_slice(&bytes).map_err(err)?;
        if library.schema_version != 1 {
            return Err(err("技能锁文件版本不受支持"));
        }
        let arc = Arc::new(library);
        *self
            .library_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(CachedLibrary {
            modified,
            len,
            library: Arc::clone(&arc),
        });
        Ok(arc)
    }

    pub(super) fn view(&self, plugin: &str, module: &str) -> Result<Value, HostError> {
        let value = self.memory.settings(plugin, module, None).map_err(err)?;
        if module != MODULE {
            return Ok(value);
        }
        let library = self.library_cached()?;
        self.merge(value, &library, plugin)
    }

    #[cfg(test)]
    pub(super) fn verify_installed(
        &self,
        id: &str,
    ) -> Result<BTreeMap<String, Vec<u8>>, HostError> {
        let library = self.library_cached()?;
        let installed = library
            .skills
            .get(id)
            .ok_or_else(|| err(format!("技能 {id} 未在锁文件中登记")))?;
        let rel_path = installed.rel_path()?;
        let dir = resolve_skill_dir(&self.skills_root(), &rel_path)?;
        read_verified(&dir, &installed.source)
    }

    fn merge(&self, mut value: Value, library: &Library, plugin: &str) -> Result<Value, HostError> {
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
                    obj.remove("files");
                }
            }
        }

        for (id, installed) in library.skills.iter().filter(|(_, s)| s.plugin == plugin) {
            let rel_path = installed.rel_path()?;
            let source = &installed.source;
            if !portable_part(id) || id != &source.name {
                return Err(err("技能锁文件包含非法 ID"));
            }
            let source_kind = source
                .source_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("github");
            let mut source_obj = serde_json::Map::new();
            source_obj.insert("kind".into(), json!(source_kind));
            if let Some(lbl) = source
                .source_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                source_obj.insert("label".into(), json!(lbl));
            }
            source_obj.insert("repository".into(), json!(source.repository));
            source_obj.insert("subpath".into(), json!(source.subpath));
            source_obj.insert("commit_sha".into(), json!(source.commit_sha));
            let skill = json!({
                "id": id,
                "name": source.name,
                "summary": source.summary,
                "origin": "remote",
                "path": rel_path,
                "source": Value::Object(source_obj),
                "content_sha256": source.content_sha256,
            });
            let skills = list(&mut value, "skills")?;
            skills.retain(|s| s["id"] != id.as_str());
            skills.push(skill);
            let assignments = list(&mut value, "assignments")?;
            if !assignments.iter().any(|a| a["id"] == id.as_str()) {
                assignments.push(json!(&installed.initial_assignment));
            }
        }
        Ok(value)
    }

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
        let library = self.library_cached()?;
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
            if library.skills.get(&id).is_some_and(|s| s.plugin == plugin) {
                continue;
            }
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
            if let Some(map) = skill.as_object_mut() {
                map.remove("files");
            }
            let source = match skill
                .get("source")
                .and_then(|s| s.get("adopted_from"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(adopted_from) => json!({"kind": "local", "adopted_from": adopted_from}),
                None => json!({"kind": "local"}),
            };
            kept.push(json!({
                "id": id,
                "name": name,
                "summary": summary,
                "origin": "local",
                "path": rel_path,
                "source": source,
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
        if !portable_part(id) {
            return Err(err(format!("技能标识 `{id}` 不合法")));
        }
        let rel_path = id.clone();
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
        let mut library = self.library_uncached()?;
        let mem_current = self.memory.settings(plugin, MODULE, None).map_err(err)?;
        let local_conflict = root.join(LOCAL_SKILLS_SUBDIR).join(id).exists();
        if local_conflict
            || library.skills.keys().any(|k| k.eq_ignore_ascii_case(id))
            || ["skills", "assignments"].iter().any(|key| {
                mem_current[key].as_array().is_some_and(|items| {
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
        let review_bytes: usize = review
            .files
            .values()
            .fold(0usize, |acc, b| acc.saturating_add(b.len()));
        if review_bytes > MAX_BYTES - 32 * 1024 {
            return Err(err("单个技能内容超过 16 MiB 上限"));
        }
        let installed = Installed {
            plugin: plugin.into(),
            path: rel_path,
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
        let bytes = zenpie_x::json::to_vec_pretty(&library).map_err(err)?;
        let dest = root.join(id);
        match fs::symlink_metadata(&dest) {
            Ok(_) if read_verified(&dest, &review.metadata).is_ok() => (),
            Ok(_) => return Err(err(format!("受管目录 {id} 已存在且与审阅内容不同"))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let staged = tempfile::Builder::new()
                    .prefix(".skill-")
                    .tempdir_in(&root)
                    .map_err(err)?;
                for (name, content) in &review.files {
                    let path = staged.path().join(name);
                    if let Some(parent) = path.parent() {
                        fs::create_dir_all(parent).map_err(err)?;
                    }
                    let mut file = File::options()
                        .write(true)
                        .create_new(true)
                        .open(path)
                        .map_err(err)?;
                    file.write_all(content)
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
        self.invalidate_library_cache();
        Ok(id.clone())
    }

    pub(crate) fn delete_remote_skill(&self, id: &str) -> Result<bool, HostError> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let root = self.skills_root();
        if !root.exists() {
            return Ok(false);
        }
        ensure_directory(&root)?;
        let install_lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(".install.lock"))
            .map_err(err)?;
        install_lock.lock().map_err(err)?;

        let mut library = self.library_uncached()?;
        let Some(matched_key) = library
            .skills
            .keys()
            .find(|k| k.eq_ignore_ascii_case(trimmed))
            .cloned()
        else {
            return Ok(false);
        };
        let removed = library
            .skills
            .remove(&matched_key)
            .ok_or_else(|| err(format!("技能 {trimmed} 不存在")))?;
        let bytes = zenpie_x::json::to_vec_pretty(&library).map_err(err)?;
        zenpie_x::atomic_write_restricted(&self.data.join(LOCK), &bytes).map_err(err)?;
        self.invalidate_library_cache();

        if let Ok(rel_path) = removed.rel_path() {
            let _ = remove_managed_skill_dir(&root, &rel_path);
        }
        Ok(true)
    }

    pub(crate) fn delete_skill(
        &self,
        id: &str,
        rel_path_hint: Option<&str>,
    ) -> Result<bool, HostError> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        if !portable_part(trimmed) {
            return Err(err(format!("技能标识 `{id}` 不合法")));
        }
        let root = self.skills_root();
        if !root.exists() {
            return Ok(false);
        }
        ensure_directory(&root)?;
        let install_lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(".install.lock"))
            .map_err(err)?;
        install_lock.lock().map_err(err)?;

        let mut deleted = false;
        let mut library = self.library_uncached()?;
        if let Some(matched_key) = library
            .skills
            .keys()
            .find(|k| k.eq_ignore_ascii_case(trimmed))
            .cloned()
            && let Some(removed) = library.skills.remove(&matched_key)
        {
            let bytes = zenpie_x::json::to_vec_pretty(&library).map_err(err)?;
            zenpie_x::atomic_write_restricted(&self.data.join(LOCK), &bytes).map_err(err)?;
            self.invalidate_library_cache();
            if let Ok(rel_path) = removed.rel_path() {
                let _ = remove_managed_skill_dir(&root, &rel_path)?;
            }
            deleted = true;
        }

        let mut candidates: Vec<String> = Vec::new();
        if let Some(hint) = rel_path_hint {
            let mut stripped = hint.trim();
            while let Some(rest) = stripped.strip_prefix("./") {
                stripped = rest;
            }
            if let Some(rest) = stripped.strip_prefix("skills/") {
                stripped = rest;
            }
            if let Ok(norm) = normalize_skill_rel_path(stripped)
                && norm != LOCAL_SKILLS_SUBDIR
            {
                candidates.push(norm);
            }
        }
        if let Ok(local_rel) = normalize_skill_rel_path(&format!("{LOCAL_SKILLS_SUBDIR}/{trimmed}"))
            && !candidates.contains(&local_rel)
        {
            candidates.push(local_rel);
        }
        for rel in candidates {
            if remove_managed_skill_dir(&root, &rel)? {
                deleted = true;
            }
        }
        Ok(deleted)
    }

    pub(crate) fn read_skill_markdown(
        &self,
        skill_id: &str,
        rel_path_hint: Option<&str>,
    ) -> Result<Option<String>, HostError> {
        let root = self.skills_root();
        let mut candidates: Vec<String> = Vec::new();
        if let Some(hint) = rel_path_hint
            && let Ok(norm) = normalize_skill_rel_path(hint)
        {
            candidates.push(norm);
        }
        if let Ok(library) = self.library_cached()
            && let Some(entry) = library
                .skills
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(skill_id))
                .map(|(_, v)| v)
            && let Ok(norm) = entry.rel_path()
            && !candidates.contains(&norm)
        {
            candidates.push(norm);
        }
        if let Ok(norm) = normalize_skill_rel_path(&format!("{LOCAL_SKILLS_SUBDIR}/{skill_id}"))
            && !candidates.contains(&norm)
        {
            candidates.push(norm);
        }
        if let Ok(norm) = normalize_skill_rel_path(skill_id)
            && !candidates.contains(&norm)
        {
            candidates.push(norm);
        }
        for rel in candidates {
            let mut dir = root.clone();
            for part in rel.split('/') {
                dir.push(part);
            }
            let md = dir.join("SKILL.md");
            if let Ok(meta) = fs::symlink_metadata(&md)
                && meta.file_type().is_file()
            {
                let mut buf = Vec::new();
                if let Ok(file) = File::open(&md)
                    && file
                        .take(MAX_BYTES as u64 + 1)
                        .read_to_end(&mut buf)
                        .is_ok()
                    && buf.len() <= MAX_BYTES
                    && let Ok(text) = String::from_utf8(buf)
                {
                    return Ok(Some(text));
                }
            }
        }
        Ok(None)
    }

    pub(crate) fn is_remote_locked(&self, id: &str) -> Result<bool, HostError> {
        let library = self.library_cached()?;
        Ok(library
            .skills
            .keys()
            .any(|existing| existing.eq_ignore_ascii_case(id)))
    }

    pub(crate) fn registered_ids(
        &self,
        plugin: &str,
    ) -> Result<std::collections::BTreeSet<String>, HostError> {
        let mut ids = std::collections::BTreeSet::new();
        let library = self.library_cached()?;
        for key in library.skills.keys() {
            ids.insert(key.to_ascii_lowercase());
        }
        let current = self.memory.settings(plugin, MODULE, None).map_err(err)?;
        for section in ["skills", "assignments"] {
            if let Some(items) = current.get(section).and_then(Value::as_array) {
                for item in items {
                    if let Some(id) = item.get("id").and_then(Value::as_str)
                        && !id.is_empty()
                    {
                        ids.insert(id.to_ascii_lowercase());
                    }
                }
            }
        }
        Ok(ids)
    }
}

pub(crate) fn valid_skill_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && !id.ends_with('.')
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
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
        self.view(plugin, module)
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

fn remove_managed_skill_dir(root: &Path, rel_path: &str) -> Result<bool, HostError> {
    let norm = normalize_skill_rel_path(rel_path)?;
    if norm == LOCAL_SKILLS_SUBDIR {
        return Err(err("拒绝删除本地技能根目录"));
    }
    ensure_directory(root)?;
    let mut target = root.to_owned();
    let mut parts = norm.split('/').peekable();
    while let Some(part) = parts.next() {
        target.push(part);
        if parts.peek().is_some() {
            match fs::symlink_metadata(&target) {
                Ok(meta) if meta.file_type().is_dir() => {}
                Ok(_) => return Err(err("受管技能目录包含符号链接或特殊文件")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(err(e)),
            }
        }
    }
    let meta = match fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(err(e)),
    };
    if meta.file_type().is_symlink() {
        fs::remove_dir(&target)
            .or_else(|_| fs::remove_file(&target))
            .map_err(err)?;
    } else if meta.file_type().is_dir() {
        zenpie_x::remove_dir_all_resilient(&target).map_err(err)?;
    } else {
        fs::remove_file(&target).map_err(err)?;
    }
    Ok(true)
}

fn read_verified(root: &Path, source: &Metadata) -> Result<BTreeMap<String, Vec<u8>>, HostError> {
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
        files.insert(name.clone(), bytes);
    }
    Ok(files)
}
