use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zenpie_decl::{AgentLaunchSpec, AgentLauncherEntry, AgentLaunchersFile};
use zenpie_host::Capabilities;
use zenpie_x::shell_wrapper::{
    ManagedBlockStatus, ShellBlockError, discover_shell_profiles, inspect_managed_block,
    is_valid_agent_id, is_valid_binary_name, preview_install_wrapper, preview_remove_wrapper,
};

use super::types::{FileChange, Preview, SyncError, digest_of};
use super::{SyncExecutor, io, read_text};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum LauncherPlanOp {
    Upsert(Box<AgentLauncherEntry>),
    Remove { agent_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherRollbackRecord {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<AgentLauncherEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShellWrapperStatus {
    pub installed_profiles: Vec<String>,
    pub drifted_profiles: Vec<String>,
    pub launcher_active: bool,
    pub capability_granted: bool,
    pub probe_binaries: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct ShellWrapperPlanRequest<'a> {
    pub plugin_id: &'a str,
    pub agent_id: &'a str,
    pub binary: &'a str,
    pub probe_paths: &'a [String],
    pub agent_key_id: &'a str,
    pub gateway_url: Option<&'a str>,
    pub spec: Option<&'a AgentLaunchSpec>,
    pub enable: bool,
}

pub fn display_profile_path(home: &Path, profile_path: &Path) -> String {
    let clean_home = zenpie_x::strip_verbatim_prefix(home);
    let clean_path = zenpie_x::strip_verbatim_prefix(profile_path);
    if let Ok(rel) = clean_path.strip_prefix(&clean_home) {
        let joined = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if joined.is_empty() {
            "~".to_string()
        } else {
            format!("~/{joined}")
        }
    } else {
        clean_path.display().to_string()
    }
}

fn map_shell_block_err(display_path: &str, err: ShellBlockError) -> SyncError {
    match err {
        ShellBlockError::Drift => SyncError::Drift(display_path.to_string()),
        other => SyncError::Edit {
            path: display_path.to_string(),
            reason: other.to_string(),
        },
    }
}

pub fn load_launchers_file(path: &Path) -> AgentLaunchersFile {
    let (file, _): (AgentLaunchersFile, _) = zenpie_x::load_json_or_quarantine(path);
    file
}

pub fn save_launchers_file(path: &Path, file: &AgentLaunchersFile) -> Result<(), SyncError> {
    let bytes = zenpie_x::json::to_vec_pretty(file).map_err(io)?;
    zenpie_x::atomic_write_restricted(path, &bytes).map_err(io)
}

fn retain_excluding_agent(file: &mut AgentLaunchersFile, agent_id: &str, plugin_id: &str) {
    file.launchers.retain(|k, existing| {
        !k.eq_ignore_ascii_case(agent_id)
            && !existing.agent_id.eq_ignore_ascii_case(agent_id)
            && (plugin_id.is_empty() || existing.plugin_id != plugin_id)
    });
}

pub fn apply_launcher_op(
    path: &Path,
    op: &LauncherPlanOp,
) -> Result<LauncherRollbackRecord, SyncError> {
    let mut file = load_launchers_file(path);
    let (agent_id, previous) = match op {
        LauncherPlanOp::Upsert(entry) => {
            entry
                .validate()
                .map_err(|e| SyncError::Denied(e.to_string()))?;
            let prev = file.find_case_insensitive(&entry.agent_id).cloned();
            let id = entry.agent_id.clone();
            retain_excluding_agent(&mut file, &id, &entry.plugin_id);
            file.launchers.insert(id.clone(), (**entry).clone());
            (id, prev)
        }
        LauncherPlanOp::Remove { agent_id } => {
            let prev = file.find_case_insensitive(agent_id).cloned();
            retain_excluding_agent(&mut file, agent_id, "");
            (agent_id.clone(), prev)
        }
    };
    save_launchers_file(path, &file)?;
    Ok(LauncherRollbackRecord { agent_id, previous })
}

pub fn rollback_launcher_record(
    path: &Path,
    record: &LauncherRollbackRecord,
) -> Result<(), SyncError> {
    let mut file = load_launchers_file(path);
    retain_excluding_agent(&mut file, &record.agent_id, "");
    if let Some(prev) = &record.previous {
        file.launchers.insert(prev.agent_id.clone(), prev.clone());
    }
    save_launchers_file(path, &file)
}

pub fn cleanup_plugin_launchers_on_uninstall(
    launchers_path: &Path,
    home: &Path,
    plugin_id: &str,
    fallback_agent_ids: &[String],
) -> Result<(), SyncError> {
    let mut file = load_launchers_file(launchers_path);
    let mut removed_agent_ids: Vec<String> = file
        .launchers
        .values()
        .filter(|e| e.plugin_id == plugin_id)
        .map(|e| e.agent_id.clone())
        .collect();
    if !removed_agent_ids.is_empty() {
        file.launchers.retain(|_, e| e.plugin_id != plugin_id);
        save_launchers_file(launchers_path, &file)?;
    }
    for id in fallback_agent_ids {
        if !removed_agent_ids
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(id))
        {
            removed_agent_ids.push(id.clone());
        }
    }
    if removed_agent_ids.is_empty() {
        return Ok(());
    }
    let profiles = discover_shell_profiles(home);
    for profile in profiles {
        if !profile.exists {
            continue;
        }
        let Ok(mut doc) = std::fs::read_to_string(&profile.path) else {
            continue;
        };
        let original = doc.clone();
        for agent_id in &removed_agent_ids {
            if !is_valid_agent_id(agent_id) {
                continue;
            }
            if let Ok(next) = preview_remove_wrapper(&doc, agent_id) {
                doc = next;
            }
        }
        if doc != original {
            let _ = zenpie_x::shell_wrapper::apply_profile_edit(&profile.path, &doc);
        }
    }
    Ok(())
}

pub fn inspect_shell_wrapper(
    home: &Path,
    launchers_path: &Path,
    agent_id: &str,
    capability_granted: bool,
    probe_binaries: Vec<String>,
) -> ShellWrapperStatus {
    let mut installed_profiles = Vec::new();
    let mut drifted_profiles = Vec::new();

    if is_valid_agent_id(agent_id) {
        for profile in discover_shell_profiles(home) {
            if !profile.exists {
                continue;
            }
            let Ok(doc) = std::fs::read_to_string(&profile.path) else {
                continue;
            };
            let display = display_profile_path(home, &profile.path);
            match inspect_managed_block(&doc, agent_id) {
                ManagedBlockStatus::Present { .. } => installed_profiles.push(display),
                ManagedBlockStatus::Drifted | ManagedBlockStatus::Malformed => {
                    drifted_profiles.push(display);
                }
                ManagedBlockStatus::Absent => {}
            }
        }
    }

    let launchers = load_launchers_file(launchers_path);
    let launcher_active = launchers.find_case_insensitive(agent_id).is_some();

    ShellWrapperStatus {
        installed_profiles,
        drifted_profiles,
        launcher_active,
        capability_granted,
        probe_binaries,
    }
}

impl SyncExecutor {
    pub(crate) fn probe_home_dir(&self) -> Result<PathBuf, SyncError> {
        let probe_caps = Capabilities {
            agent_paths: vec!["$HOME/**".into()],
            ..Capabilities::default()
        };
        self.resolve(&probe_caps, "$HOME/.zenpie-home-probe")
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .or_else(zenpie_x::dirs::home_dir)
            .ok_or_else(|| SyncError::Io("未找到用户主目录".into()))
    }

    pub fn plan_shell_wrapper(
        &self,
        preview: &mut Preview,
        caps: &Capabilities,
        req: ShellWrapperPlanRequest<'_>,
        existing_launchers: &AgentLaunchersFile,
    ) -> Result<(), SyncError> {
        let home = self.probe_home_dir()?;
        let profiles = discover_shell_profiles(&home);

        if req.enable {
            if !caps.shell_wrapper {
                return Err(SyncError::Denied(
                    "插件未声明或未确认 shell_wrapper 权限，禁止写入 Shell 启动函数".into(),
                ));
            }
            let Some(spec) = req.spec else {
                return Ok(());
            };
            spec.validate()
                .map_err(|e| SyncError::Denied(format!("声明式启动配置无效：{e}")))?;
            if !is_valid_agent_id(req.agent_id) {
                return Err(SyncError::Denied(format!(
                    "无效的 Agent 标识 `{}`",
                    req.agent_id
                )));
            }
            if !is_valid_binary_name(req.binary) {
                return Err(SyncError::Denied(format!(
                    "无效的可执行文件名 `{}`",
                    req.binary
                )));
            }
            if !caps.probe_binaries.iter().any(|b| b == req.binary) {
                return Err(SyncError::Denied(format!(
                    "可执行文件 `{}` 不在已确认的 probe_binaries 白名单内",
                    req.binary
                )));
            }
            if let Some(cfg_path) = spec.config_path.as_deref() {
                self.resolve(caps, cfg_path)?;
            }

            let zenpie_exe = self
                .zenpie_exe
                .clone()
                .or_else(|| std::env::current_exe().ok())
                .ok_or_else(|| SyncError::Io("无法解析当前 zenpie 可执行文件路径".into()))?;

            let gateway_url = req
                .gateway_url
                .map(str::trim)
                .map(|s| s.trim_end_matches('/'))
                .unwrap_or_default();
            let entry = AgentLauncherEntry::from_spec(
                req.plugin_id,
                req.agent_id,
                req.binary,
                req.probe_paths.to_vec(),
                req.agent_key_id,
                gateway_url,
                spec.clone(),
            );
            entry
                .validate()
                .map_err(|e| SyncError::Denied(format!("启动器配置校验失败：{e}")))?;

            for profile in profiles {
                let display_path = display_profile_path(&home, &profile.path);
                let before = read_text(&profile.path, &display_path)?;
                let doc = before.as_deref().unwrap_or("");
                let after = preview_install_wrapper(
                    doc,
                    profile.shell,
                    req.agent_id,
                    req.binary,
                    &zenpie_exe,
                )
                .map_err(|e| map_shell_block_err(&display_path, e))?;

                if before.as_deref() != Some(after.as_str()) {
                    let change =
                        FileChange::inline(display_path, profile.path, before, Some(after));
                    upsert_preview_change(preview, change);
                }
            }

            let launcher_changed = existing_launchers
                .find_case_insensitive(req.agent_id)
                .is_none_or(|cur| cur != &entry);
            preview.launcher = launcher_changed.then(|| LauncherPlanOp::Upsert(Box::new(entry)));
        } else {
            if !is_valid_agent_id(req.agent_id) {
                return Ok(());
            }
            for profile in profiles {
                if !profile.exists {
                    continue;
                }
                let display_path = display_profile_path(&home, &profile.path);
                let Some(before) = read_text(&profile.path, &display_path)? else {
                    continue;
                };
                let after = preview_remove_wrapper(&before, req.agent_id)
                    .map_err(|e| map_shell_block_err(&display_path, e))?;
                if after != before {
                    let change =
                        FileChange::inline(display_path, profile.path, Some(before), Some(after));
                    upsert_preview_change(preview, change);
                }
            }

            let has_launcher = existing_launchers
                .find_case_insensitive(req.agent_id)
                .is_some()
                || existing_launchers
                    .launchers
                    .values()
                    .any(|e| e.plugin_id == req.plugin_id);
            preview.launcher = has_launcher.then(|| LauncherPlanOp::Remove {
                agent_id: req.agent_id.to_string(),
            });
        }

        preview.digest = digest_of(
            &preview.changes,
            &preview.keychain,
            preview.launcher.as_ref(),
        );
        Ok(())
    }
}

fn upsert_preview_change(preview: &mut Preview, change: FileChange) {
    if let Some(existing) = preview.changes.iter_mut().find(|c| c.real == change.real) {
        *existing = change;
    } else {
        preview.changes.push(change);
    }
}
