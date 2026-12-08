//! 本机受管技能库。锁文件的原子发布是安装提交点，已审阅文本由固定文件清单按需读取。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zenpie_decl::{Assignment, LoadMode, Targets};
use zenpie_host::bus::PluginError;
use zenpie_host::package::sha256_hex;
use zenpie_host::wasm::{MemorySettings, SettingsProvider};

use crate::HostError;
use crate::skills_discovery::{MAX_BYTES, Metadata, Review, directory_digest, portable_part};

const LOCK: &str = "skills-lock.json";
const MODULE: &str = "default";

#[derive(Debug, Serialize, Deserialize)]
struct Installed {
    plugin: String,
    initial_assignment: Assignment,
    #[serde(flatten)]
    source: Metadata,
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
        for (id, installed) in library
            .skills
            .into_iter()
            .filter(|(_, s)| s.plugin == plugin)
        {
            let source = installed.source;
            if !portable_part(&id) || id != source.name {
                return Err(err("技能锁文件包含非法 ID"));
            }
            let mut skill = json!({"id": id, "name": source.name, "summary": source.summary,
                "source": {"kind": if source.from_skills_sh { "skills_sh" } else { "github" }, "repository": source.repository, "subpath": source.subpath, "commit_sha": source.commit_sha},
                "content_sha256": source.content_sha256});
            if include_files {
                skill["files"] =
                    json!(read_verified(&self.data.join("skills").join(&id), &source)?);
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

    pub(super) fn strip_view_entries(
        &self,
        plugin: &str,
        module: &str,
        value: &mut Value,
    ) -> Result<(), HostError> {
        if module == MODULE
            && let Some(skills) = value.get_mut("skills").and_then(Value::as_array_mut)
        {
            let library = self.library()?;
            skills.retain(|skill| {
                !skill["id"]
                    .as_str()
                    .and_then(|id| library.skills.get(id))
                    .is_some_and(|s| s.plugin == plugin)
            });
        }
        Ok(())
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
        let root = self.data.join("skills");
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
        let current = self.view(plugin, MODULE, true)?;
        if library.skills.contains_key(id)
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
        let size = serde_json::to_vec(&current).map_err(err)?.len()
            + serde_json::to_vec(&review.files).map_err(err)?.len();
        if size > MAX_BYTES - 32 * 1024 {
            return Err(err("技能库将超过当前 Wasm 设置的 16 MiB 消息上限"));
        }
        let installed = Installed {
            plugin: plugin.into(),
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
        self.view(plugin, module, true)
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
