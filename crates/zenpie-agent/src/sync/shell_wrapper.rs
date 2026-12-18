//! Declarative Shell wrapper planning and `<data-dir>/agent-launchers.json` (`0600`) helpers.
//!
//! Host-owned managed blocks (`# >>> zenpie <agent_id> >>> ... # <<< zenpie <agent_id> <<<`) are
//! planned as ordinary [`FileChange`] items inside [`Preview`] so they automatically inherit
//! inline diff preview, pre-write snapshots, SHA-256 drift/stale checks, and byte-exact rollback.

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

/// Planned atomic update to `<data-dir>/agent-launchers.json` (`0600`, zero plaintext secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum LauncherPlanOp {
    /// Insert or update the launcher entry for `entry.agent_id`.
    Upsert(Box<AgentLauncherEntry>),
    /// Remove the launcher entry for `agent_id`.
    Remove {
        /// Logical agent identifier to remove from `agent-launchers.json`.
        agent_id: String,
    },
}

/// Previous state of a single agent entry in `agent-launchers.json` for atomic rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherRollbackRecord {
    /// Canonical agent identifier modified by the snapshot.
    pub agent_id: String,
    /// Previous entry prior to `apply()` (`None` means the entry did not exist before).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<AgentLauncherEntry>,
}

/// Read-only inspection snapshot of an agent's Shell wrapper & launcher state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShellWrapperStatus {
    /// Display paths of Shell profiles currently containing a valid managed block (e.g. `"~/.zshrc"`).
    pub installed_profiles: Vec<String>,
    /// Display paths of Shell profiles whose managed block drifted or became malformed.
    pub drifted_profiles: Vec<String>,
    /// Whether `<data-dir>/agent-launchers.json` currently has an entry for this agent.
    pub launcher_active: bool,
    /// Whether the plugin's manifest grants `capabilities.shell_wrapper == true`.
    pub capability_granted: bool,
    /// Confirmed `capabilities.probe_binaries` from the plugin manifest.
    pub probe_binaries: Vec<String>,
}

/// Parameters for planning host-managed Shell wrapper blocks + `agent-launchers.json` updates.
#[derive(Debug, Clone, Copy)]
pub struct ShellWrapperPlanRequest<'a> {
    /// Owning plugin id (e.g. `"agent-acme"`).
    pub plugin_id: &'a str,
    /// Logical agent id used in markers and `zenpie agent run <agent_id>`.
    pub agent_id: &'a str,
    /// Bare executable name (must appear in confirmed `capabilities.probe_binaries`).
    pub binary: &'a str,
    /// Optional fallback binary probe paths.
    pub probe_paths: &'a [String],
    /// Key id in `<data-dir>/desktop-agent-keys.json` (never a plaintext secret).
    pub agent_key_id: &'a str,
    /// Active gateway base URL (required when `enable == true`).
    pub gateway_url: Option<&'a str>,
    /// Validated declarative launch specification.
    pub spec: Option<&'a AgentLaunchSpec>,
    /// `true` to install/update wrapper & launcher; `false` to remove them.
    pub enable: bool,
}

/// Format an absolute profile path under `home` into a clean display path (e.g. `~/.zshrc`).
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

/// Load `<data-dir>/agent-launchers.json` (defaults cleanly if missing or corrupted).
pub fn load_launchers_file(path: &Path) -> AgentLaunchersFile {
    let (file, _): (AgentLaunchersFile, _) = zenpie_x::load_json_or_quarantine(path);
    file
}

/// Atomically persist `<data-dir>/agent-launchers.json` as a `0600` regular file.
pub fn save_launchers_file(path: &Path, file: &AgentLaunchersFile) -> Result<(), SyncError> {
    let bytes = serde_json::to_vec_pretty(file).map_err(io)?;
    zenpie_x::atomic_write_restricted(path, &bytes).map_err(io)
}

/// Apply a [`LauncherPlanOp`] to `<data-dir>/agent-launchers.json` atomically (`0600`) and return
/// a [`LauncherRollbackRecord`] capturing the previous entry for rollback.
pub fn apply_launcher_op(
    path: &Path,
    op: &LauncherPlanOp,
) -> Result<LauncherRollbackRecord, SyncError> {
    let mut file = load_launchers_file(path);
    match op {
        LauncherPlanOp::Upsert(entry) => {
            entry
                .validate()
                .map_err(|e| SyncError::Denied(e.to_string()))?;
            let previous = file.find_case_insensitive(&entry.agent_id).cloned();
            let target_id = entry.agent_id.clone();
            let target_plugin = entry.plugin_id.clone();
            file.launchers.retain(|k, existing| {
                !k.eq_ignore_ascii_case(&target_id)
                    && !existing.agent_id.eq_ignore_ascii_case(&target_id)
                    && (target_plugin.is_empty() || existing.plugin_id != target_plugin)
            });
            file.launchers.insert(target_id.clone(), (**entry).clone());
            save_launchers_file(path, &file)?;
            Ok(LauncherRollbackRecord {
                agent_id: target_id,
                previous,
            })
        }
        LauncherPlanOp::Remove { agent_id } => {
            let previous = file.find_case_insensitive(agent_id).cloned();
            file.launchers.retain(|k, existing| {
                !k.eq_ignore_ascii_case(agent_id)
                    && !existing.agent_id.eq_ignore_ascii_case(agent_id)
            });
            save_launchers_file(path, &file)?;
            Ok(LauncherRollbackRecord {
                agent_id: agent_id.clone(),
                previous,
            })
        }
    }
}

/// Restore `<data-dir>/agent-launchers.json` for the single agent recorded in `record`.
pub fn rollback_launcher_record(
    path: &Path,
    record: &LauncherRollbackRecord,
) -> Result<(), SyncError> {
    let mut file = load_launchers_file(path);
    file.launchers.retain(|k, existing| {
        !k.eq_ignore_ascii_case(&record.agent_id)
            && !existing.agent_id.eq_ignore_ascii_case(&record.agent_id)
    });
    if let Some(prev) = &record.previous {
        file.launchers.insert(prev.agent_id.clone(), prev.clone());
    }
    save_launchers_file(path, &file)
}

/// Remove any launcher entries owned by `plugin_id` from `agent-launchers.json` and best-effort
/// remove their managed blocks from Shell profiles under `home` (skipping drifted profiles so
/// user hand-edits are never overwritten).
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

/// Inspect Shell profile managed blocks under `home` and `<data-dir>/agent-launchers.json`.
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
    /// Resolve the `$HOME` directory bound to this executor's [`FsLocalProbe`].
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

    /// Plan host-managed Shell wrapper block edits and `<data-dir>/agent-launchers.json` updates
    /// onto an existing [`Preview`], recomputing `preview.digest`.
    ///
    /// Security invariants when `req.enable == true`:
    /// - Confirmed `caps.shell_wrapper` MUST be `true`;
    /// - `req.spec` MUST pass [`AgentLaunchSpec::validate`];
    /// - `req.binary` MUST be a safe executable name in `caps.probe_binaries`;
    /// - `req.spec.config_path` (if set) MUST resolve within `caps.agent_paths`.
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use zenpie_host::wasm::FsLocalProbe;

    use super::*;
    #[cfg(unix)]
    use crate::LocalHost;

    fn sample_spec() -> AgentLaunchSpec {
        let mut env = BTreeMap::new();
        env.insert("ACME_API_KEY".into(), "{key}".into());
        env.insert("ACME_BASE_URL".into(), "{url}".into());
        AgentLaunchSpec {
            env,
            args: vec!["--settings".into(), "{config}".into()],
            config_path: Some("~/.acme/zenpie-settings.json".into()),
            model_field: Some("model".into()),
            model_flag: Some("--model".into()),
            plain_args: vec!["remote-control".into(), "--remote-control".into()],
        }
    }

    fn allowed_caps() -> Capabilities {
        Capabilities {
            shell_wrapper: true,
            probe_binaries: vec!["acme".into()],
            agent_paths: vec!["~/.acme/**".into()],
            ..Capabilities::default()
        }
    }

    #[test]
    fn shell_wrapper_enforces_capability_binary_and_config_path_gates() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).expect("mkdir home");
        std::fs::write(home.join(".zshrc"), "# user zshrc\n").expect("write zshrc");

        let exec = SyncExecutor::new(
            FsLocalProbe::new(&home).with_path_env(None),
            tmp.path().join("snaps"),
        )
        .with_zenpie_exe("/usr/local/bin/zenpie");
        let spec = sample_spec();
        let empty = AgentLaunchersFile::default();

        // 1) capabilities.shell_wrapper == false -> Denied
        let mut no_cap = allowed_caps();
        no_cap.shell_wrapper = false;
        let mut p1 = Preview {
            agent: "agent-acme".into(),
            changes: vec![],
            keychain: vec![],
            launcher: None,
            digest: String::new(),
        };
        let err1 = exec
            .plan_shell_wrapper(
                &mut p1,
                &no_cap,
                ShellWrapperPlanRequest {
                    plugin_id: "agent-acme",
                    agent_id: "acme",
                    binary: "acme",
                    probe_paths: &[],
                    agent_key_id: "acme",
                    gateway_url: Some("http://127.0.0.1:3625"),
                    spec: Some(&spec),
                    enable: true,
                },
                &empty,
            )
            .expect_err("must reject without shell_wrapper capability");
        assert!(matches!(err1, SyncError::Denied(_)));

        // 2) binary not in probe_binaries -> Denied
        let mut bad_bin_caps = allowed_caps();
        bad_bin_caps.probe_binaries = vec!["other".into()];
        let err2 = exec
            .plan_shell_wrapper(
                &mut p1,
                &bad_bin_caps,
                ShellWrapperPlanRequest {
                    plugin_id: "agent-acme",
                    agent_id: "acme",
                    binary: "acme",
                    probe_paths: &[],
                    agent_key_id: "acme",
                    gateway_url: Some("http://127.0.0.1:3625"),
                    spec: Some(&spec),
                    enable: true,
                },
                &empty,
            )
            .expect_err("must reject binary outside probe_binaries");
        assert!(matches!(err2, SyncError::Denied(_)));

        // 3) config_path outside agent_paths -> Denied
        let mut bad_path_caps = allowed_caps();
        bad_path_caps.agent_paths = vec!["~/.other/**".into()];
        let err3 = exec
            .plan_shell_wrapper(
                &mut p1,
                &bad_path_caps,
                ShellWrapperPlanRequest {
                    plugin_id: "agent-acme",
                    agent_id: "acme",
                    binary: "acme",
                    probe_paths: &[],
                    agent_key_id: "acme",
                    gateway_url: Some("http://127.0.0.1:3625"),
                    spec: Some(&spec),
                    enable: true,
                },
                &empty,
            )
            .expect_err("must reject config_path outside agent_paths");
        assert!(matches!(err3, SyncError::Denied(_)));
    }

    #[cfg(unix)]
    #[test]
    fn shell_wrapper_install_apply_drift_rollback_and_remove_cycle() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let dirs = zenpie_x::dirs::Dirs::under(&tmp.path().join("zenpie"));
        dirs.ensure().expect("dirs ensure");
        std::fs::create_dir_all(&home).expect("mkdir home");
        let zshrc = home.join(".zshrc");
        let original = "export PATH=\"$HOME/bin:$PATH\"\n";
        std::fs::write(&zshrc, original).expect("write zshrc");
        let canon_zshrc = std::fs::canonicalize(&zshrc).unwrap_or_else(|_| zshrc.clone());

        let host =
            LocalHost::open_with_dirs(dirs.clone(), FsLocalProbe::new(&home).with_path_env(None))
                .expect("open host")
                .with_zenpie_exe("/usr/local/bin/zenpie");
        let caps = allowed_caps();
        let spec = sample_spec();

        // 1) Plan install
        let mut preview = Preview {
            agent: "agent-acme".into(),
            changes: vec![],
            keychain: vec![],
            launcher: None,
            digest: String::new(),
        };
        host.executor
            .plan_shell_wrapper(
                &mut preview,
                &caps,
                ShellWrapperPlanRequest {
                    plugin_id: "agent-acme",
                    agent_id: "acme",
                    binary: "acme",
                    probe_paths: &["/usr/local/bin/acme".into()],
                    agent_key_id: "acme",
                    gateway_url: Some("http://127.0.0.1:3625"),
                    spec: Some(&spec),
                    enable: true,
                },
                &load_launchers_file(&dirs.agent_launchers_path()),
            )
            .expect("plan install");
        assert!(!preview.is_empty());
        assert!(
            preview
                .changes
                .iter()
                .any(|c| std::fs::canonicalize(&c.real).is_ok_and(|p| p == canon_zshrc))
        );
        assert!(matches!(preview.launcher, Some(LauncherPlanOp::Upsert(_))));

        // 2) Apply writes managed block + 0600 agent-launchers.json
        let digest = preview.digest.clone();
        let snap_id = host.apply(&preview, &digest).expect("apply install");
        let after_install = std::fs::read_to_string(&zshrc).expect("read zshrc");
        assert!(after_install.starts_with(original));
        assert!(after_install.contains("# >>> zenpie acme >>>"));
        assert!(after_install.contains("'/usr/local/bin/zenpie' agent run acme \"$@\""));
        assert!(after_install.contains("# <<< zenpie acme <<<"));

        let launchers = load_launchers_file(&dirs.agent_launchers_path());
        let saved_entry = launchers
            .find_case_insensitive("acme")
            .expect("launcher entry");
        assert_eq!(saved_entry.plugin_id, "agent-acme");
        assert_eq!(saved_entry.gateway_url, "http://127.0.0.1:3625");
        assert_eq!(saved_entry.agent_key_id, "acme");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dirs.agent_launchers_path())
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "agent-launchers.json must be 0600");
        }

        // 3) Re-planning with same inputs is an empty no-op
        let mut preview_noop = Preview {
            agent: "agent-acme".into(),
            changes: vec![],
            keychain: vec![],
            launcher: None,
            digest: String::new(),
        };
        host.executor
            .plan_shell_wrapper(
                &mut preview_noop,
                &caps,
                ShellWrapperPlanRequest {
                    plugin_id: "agent-acme",
                    agent_id: "acme",
                    binary: "acme",
                    probe_paths: &["/usr/local/bin/acme".into()],
                    agent_key_id: "acme",
                    gateway_url: Some("http://127.0.0.1:3625"),
                    spec: Some(&spec),
                    enable: true,
                },
                &load_launchers_file(&dirs.agent_launchers_path()),
            )
            .expect("plan noop");
        assert!(preview_noop.is_empty(), "idempotent re-plan must be empty");

        // 4) Rollback restores both .zshrc byte-for-byte AND removes agent-launchers.json entry
        host.rollback(&snap_id).expect("rollback install");
        assert_eq!(std::fs::read_to_string(&zshrc).expect("read"), original);
        assert!(
            load_launchers_file(&dirs.agent_launchers_path())
                .find_case_insensitive("acme")
                .is_none()
        );

        // 5) Re-apply then disable (`sync_models = false` / unsync) removes both cleanly
        let snap2 = host.apply(&preview, &digest).expect("re-apply");
        assert!(!snap2.is_empty());
        let mut preview_remove = Preview {
            agent: "agent-acme".into(),
            changes: vec![],
            keychain: vec![],
            launcher: None,
            digest: String::new(),
        };
        host.executor
            .plan_shell_wrapper(
                &mut preview_remove,
                &caps,
                ShellWrapperPlanRequest {
                    plugin_id: "agent-acme",
                    agent_id: "acme",
                    binary: "acme",
                    probe_paths: &[],
                    agent_key_id: "acme",
                    gateway_url: None,
                    spec: None,
                    enable: false,
                },
                &load_launchers_file(&dirs.agent_launchers_path()),
            )
            .expect("plan remove");
        assert!(matches!(
            preview_remove.launcher,
            Some(LauncherPlanOp::Remove { .. })
        ));
        let rm_digest = preview_remove.digest.clone();
        host.apply(&preview_remove, &rm_digest)
            .expect("apply remove");
        assert_eq!(std::fs::read_to_string(&zshrc).expect("read"), original);
        assert!(
            load_launchers_file(&dirs.agent_launchers_path())
                .find_case_insensitive("acme")
                .is_none()
        );

        // 6) Re-apply, tamper managed block -> Drift error
        host.apply(&preview, &digest).expect("apply before drift");
        let tampered = std::fs::read_to_string(&zshrc)
            .expect("read")
            .replace("agent run acme", "agent run tampered");
        std::fs::write(&zshrc, tampered).expect("write tampered");
        let mut preview_drift = Preview {
            agent: "agent-acme".into(),
            changes: vec![],
            keychain: vec![],
            launcher: None,
            digest: String::new(),
        };
        let err = host
            .executor
            .plan_shell_wrapper(
                &mut preview_drift,
                &caps,
                ShellWrapperPlanRequest {
                    plugin_id: "agent-acme",
                    agent_id: "acme",
                    binary: "acme",
                    probe_paths: &[],
                    agent_key_id: "acme",
                    gateway_url: None,
                    spec: None,
                    enable: false,
                },
                &load_launchers_file(&dirs.agent_launchers_path()),
            )
            .expect_err("must detect drift");
        assert!(matches!(err, SyncError::Drift(_)));
    }
}
