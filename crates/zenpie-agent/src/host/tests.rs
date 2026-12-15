use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::json;
use zenpie_host::discovery::InstallState;
use zenpie_host::wasm::FsLocalProbe;
use zenpie_x::dirs::Dirs;

use super::*;

pub(super) fn decl_manifest(id: &str, slot: &str, cardinality: &str) -> String {
    format!(
        r#"
schema_version = 1
id = "{id}"
name = "{id}"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "test local plugin"

[[modules]]
slot = "{slot}"
name = "default"
cardinality = "{cardinality}"
"#
    )
}

#[tokio::test]
async fn remove_plugin_cleans_local_plugin_and_preserves_user_assets() {
    let root = tempfile::tempdir().expect("root");
    let sandbox = tempfile::tempdir().expect("sandbox");
    let dirs = Dirs::under(root.path());
    dirs.ensure().expect("ensure dirs");

    let id = "agent-demo";
    let plugin_dir = dirs.plugins().join(id);
    let data_dir = plugin_dir.join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir plugin");
    std::fs::write(
        plugin_dir.join("plugin.toml"),
        decl_manifest(id, "agent", "multi"),
    )
    .expect("write manifest");
    let ro_file = data_dir.join("ro.txt");
    std::fs::write(&ro_file, "readonly").expect("write ro");
    let mut perms = std::fs::metadata(&ro_file).expect("meta").permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&ro_file, perms).expect("set ro");

    let rb_dir = dirs.plugins().join(".rollback").join(id).join("0.9.0");
    std::fs::create_dir_all(&rb_dir).expect("mkdir rb");
    std::fs::write(
        rb_dir.join("plugin.toml"),
        decl_manifest(id, "agent", "multi"),
    )
    .expect("write rb");

    let stale_staging = dirs.plugins().join(".staging").join("agent-demo-deadbeef");
    std::fs::create_dir_all(&stale_staging).expect("mkdir staging");
    std::fs::write(
        stale_staging.join("plugin.toml"),
        decl_manifest(id, "agent", "multi"),
    )
    .expect("write staging");

    let user_skill = dirs.data.join("skills").join("my-skill").join("SKILL.md");
    std::fs::create_dir_all(user_skill.parent().expect("parent")).expect("mkdir skill");
    std::fs::write(&user_skill, "# keep me\n").expect("write skill");
    let user_snap = dirs
        .data
        .join(SNAPSHOT_DIR)
        .join("snap-1")
        .join("meta.json");
    std::fs::create_dir_all(user_snap.parent().expect("parent")).expect("mkdir snap");
    std::fs::write(&user_snap, "{}").expect("write snap");

    InstallState {
        source_id: Some("official".into()),
        repository: format!("https://github.com/example/{id}"),
        installed_version: "1.0.0".into(),
        installed_tag: Some("agent-demo-v1.0.0".into()),
        package_sha256: None,
        combined_sha256: "0".repeat(64),
        pinned: false,
        origin_kind: "registry".into(),
    }
    .save(&dirs.data, id)
    .expect("save state");

    let host = LocalHost::open_with_dirs(
        dirs.clone(),
        FsLocalProbe::new(sandbox.path()).with_path_env(None),
    )
    .expect("open LocalHost");
    host.refresh().await.expect("refresh");
    let sha = host
        .plugins()
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.sha256)
        .expect("sha");
    host.confirm(id, &sha).await.expect("confirm");
    host.set_enabled(id, true).await.expect("enable");
    assert!(
        host.plugins()
            .iter()
            .any(|p| p.id == id && p.state == LocalState::Active)
    );

    host.remove_plugin(id).await.expect("remove local plugin");

    assert!(!plugin_dir.exists());
    assert!(!dirs.plugins().join(".rollback").join(id).exists());
    assert!(!stale_staging.exists());
    assert!(InstallState::load(&dirs.data, id).is_none());
    assert!(host.plugins().iter().all(|p| p.id != id));
    assert!(lock(&host.ledger).get(id).is_none());
    assert!(!lock(&host.active).contains(id));
    assert!(user_skill.is_file(), "卸载本机插件不得删除受管技能库");
    assert!(
        user_snap.is_file(),
        "卸载本机插件不得删除 Agent 配置备份快照"
    );
}

#[tokio::test]
async fn remove_plugin_rejects_gateway_slot_plugins() {
    let root = tempfile::tempdir().expect("root");
    let sandbox = tempfile::tempdir().expect("sandbox");
    let dirs = Dirs::under(root.path());
    dirs.ensure().expect("ensure dirs");

    let gw_id = "provider-demo";
    let gw_dir = dirs.plugins().join(gw_id);
    std::fs::create_dir_all(&gw_dir).expect("mkdir gw");
    std::fs::write(
        gw_dir.join("plugin.toml"),
        decl_manifest(gw_id, "provider", "multi"),
    )
    .expect("write manifest");

    let host = LocalHost::open_with_dirs(
        dirs.clone(),
        FsLocalProbe::new(sandbox.path()).with_path_env(None),
    )
    .expect("open LocalHost");
    host.refresh().await.expect("refresh");

    let err = host
        .remove_plugin(gw_id)
        .await
        .expect_err("LocalHost must reject gateway-slot plugins");
    assert!(
        matches!(err, HostError::InvalidPlan(_)),
        "unexpected {err:?}"
    );
    assert!(
        gw_dir.join("plugin.toml").is_file(),
        "拒绝卸载网关插件时不得删除其目录"
    );
}

#[tokio::test]
async fn skills_hub_requires_active_skills_plugin_and_denies_when_inactive() {
    let root = tempfile::tempdir().expect("root");
    let sandbox = tempfile::tempdir().expect("sandbox");
    let dirs = Dirs::under(root.path());
    dirs.ensure().expect("ensure dirs");

    let host = LocalHost::open_with_dirs(
        dirs.clone(),
        FsLocalProbe::new(sandbox.path()).with_path_env(None),
    )
    .expect("open LocalHost");
    host.refresh().await.expect("refresh empty plugins");

    assert!(host.plugins().is_empty());
    assert_eq!(host.active_skills_plugin(), None);
    assert!(!host.skills_enabled());
    assert_eq!(host.skills_hub(), None);

    for res in [
        host.call_skills("list-index", json!({})).await.map(|_| ()),
        host.cached_skill_search("pdf").await.map(|_| ()),
        host.search_skills("pdf", false).await.map(|_| ()),
        host.discover_skills("example/skills", None)
            .await
            .map(|_| ()),
    ] {
        let err = res.expect_err("inactive Slot::Skills must fail cleanly");
        assert!(
            matches!(err, HostError::Skill(ref msg) if msg.contains("未激活 Skills 插件")),
            "unexpected error: {err:?}"
        );
    }

    let ext_id = "skills-custom";
    let ext_dir = dirs.plugins().join(ext_id);
    std::fs::create_dir_all(&ext_dir).expect("mkdir ext");
    std::fs::write(
        ext_dir.join("plugin.toml"),
        decl_manifest(ext_id, "skills", "exclusive"),
    )
    .expect("write manifest");
    host.refresh().await.expect("refresh ext");
    assert!(!host.skills_enabled());
    let sha = host
        .plugins()
        .into_iter()
        .find(|p| p.id == ext_id)
        .and_then(|p| p.sha256)
        .expect("sha");
    host.confirm(ext_id, &sha).await.expect("confirm");
    host.set_enabled(ext_id, true).await.expect("enable");
    assert!(host.skills_enabled());
    assert_eq!(host.skills_hub().as_deref(), Some(ext_id));

    host.set_enabled(ext_id, false).await.expect("disable ext");
    assert!(!host.skills_enabled());
    assert!(host.skills_hub().is_none());
    assert!(host.call_skills("list-index", json!({})).await.is_err());
}

#[tokio::test]
async fn set_settings_externalizes_local_skills_and_separates_remote_vs_local() {
    let root = tempfile::tempdir().expect("root");
    let sandbox = tempfile::tempdir().expect("sandbox");
    let dirs = Dirs::under(root.path());
    dirs.ensure().expect("ensure dirs");

    let plugin_dir = dirs.plugins().join("skills-hub");
    std::fs::create_dir_all(&plugin_dir).expect("mkdir plugin");
    std::fs::write(
        plugin_dir.join("plugin.toml"),
        decl_manifest("skills-hub", "skills", "exclusive"),
    )
    .expect("write plugin manifest");

    let big_body = format!("# Custom Local Skill\n{}", "A".repeat(64 * 1024));
    let remote_dir = dirs.data.join("skills/remote-docs");
    std::fs::create_dir_all(&remote_dir).expect("mkdir remote");
    let remote_md = "# Remote Docs\nSynced from GitHub.";
    std::fs::write(remote_dir.join("SKILL.md"), remote_md).expect("write remote md");
    let remote_hash = zenpie_host::package::sha256_hex(remote_md.as_bytes());
    let mut hashes = BTreeMap::new();
    hashes.insert("SKILL.md".to_string(), remote_hash);
    let content_sha = crate::skills_discovery::directory_digest(&hashes);

    let remote_lock = json!({
        "schema_version": 1,
        "skills": {
            "remote-docs": {
                "plugin": "skills-hub",
                "path": "remote-docs",
                "initial_assignment": {
                    "id": "remote-docs",
                    "label": "remote-docs",
                    "enabled": true,
                    "targets": {"mode": "global"},
                    "load_mode": "static"
                },
                "name": "remote-docs",
                "summary": "Remote GitHub skill",
                "repository": "https://github.com/example/skills",
                "subpath": "remote-docs",
                "commit_sha": "deadbeef",
                "from_skills_sh": false,
                "content_sha256": content_sha,
                "file_hashes": hashes
            }
        }
    });
    std::fs::write(
        dirs.data.join("skills-lock.json"),
        serde_json::to_vec_pretty(&remote_lock).expect("lock json"),
    )
    .expect("write lock");

    let host = LocalHost::open_with_dirs(
        dirs.clone(),
        FsLocalProbe::new(sandbox.path()).with_path_env(None),
    )
    .expect("open LocalHost");
    host.refresh().await.expect("refresh");
    let sha = host
        .plugins()
        .into_iter()
        .find(|p| p.id == "skills-hub")
        .and_then(|p| p.sha256)
        .expect("sha");
    host.confirm("skills-hub", &sha).await.expect("confirm");
    host.set_enabled("skills-hub", true).await.expect("enable");

    host.set_settings(
        "skills-hub",
        "default",
        json!({
            "skills": [
                {
                    "id": "remote-docs",
                    "name": "remote-docs",
                    "summary": "Remote GitHub skill",
                    "files": { "SKILL.md": remote_md }
                },
                {
                    "id": "my-private",
                    "name": "My Private Skill",
                    "summary": "Private local workflow",
                    "files": { "SKILL.md": big_body }
                }
            ],
            "assignments": [
                {"id": "remote-docs", "targets": {"mode": "global"}, "load_mode": "dynamic"},
                {"id": "my-private", "targets": {"mode": "global"}, "load_mode": "static"}
            ]
        }),
    )
    .expect("set_settings");

    let settings_path = dirs.data.join(SETTINGS_FILE);
    let after_size = std::fs::metadata(&settings_path).expect("meta after").len();
    assert!(
        after_size < 2048,
        "persisted agent-settings.json must store metadata only (<2KB), got {after_size}"
    );
    let persisted = std::fs::read_to_string(&settings_path).expect("read compacted");
    assert!(!persisted.contains("\"files\""));
    assert!(dirs.data.join("skills/local/my-private/SKILL.md").is_file());

    let view = host.settings("skills-hub", "default");
    let items = view["skills"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    let local_item = items
        .iter()
        .find(|i| i["id"] == "my-private")
        .expect("local item");
    assert_eq!(local_item["origin"], "local");
    assert_eq!(local_item["path"], "local/my-private");
    assert!(local_item.get("files").is_none());

    let remote_item = items
        .iter()
        .find(|i| i["id"] == "remote-docs")
        .expect("remote item");
    assert_eq!(remote_item["origin"], "remote");
    assert_eq!(remote_item["path"], "remote-docs");
    assert_eq!(remote_item["source"]["kind"], "github");
    assert!(remote_item.get("files").is_none());

    assert!(crate::skills_library::normalize_skill_rel_path(r"C:\Users\me\skills\a").is_err());
    assert!(crate::skills_library::normalize_skill_rel_path("/etc/passwd").is_err());
    assert!(crate::skills_library::normalize_skill_rel_path("../escape").is_err());
    assert_eq!(
        crate::skills_library::normalize_skill_rel_path("local/my-skill").expect("valid"),
        "local/my-skill"
    );
}

#[test]
fn refresh_http_client_hot_swaps_plugin_transport() {
    let root = tempfile::tempdir().expect("root");
    let sandbox = tempfile::tempdir().expect("sandbox");
    let dirs = Dirs::under(root.path());
    dirs.ensure().expect("ensure dirs");

    let host =
        LocalHost::open_with_dirs(dirs, FsLocalProbe::new(sandbox.path()).with_path_env(None))
            .expect("open LocalHost");
    let before = host.plugin_transport.client();
    host.refresh_http_client().expect("refresh http client");
    let after = host.plugin_transport.client();
    assert!(
        !Arc::ptr_eq(&before, &after),
        "refresh_http_client must hot-swap plugin ReqwestTransport client"
    );
}

#[tokio::test]
async fn agent_binary_detection_ignores_orphan_configs_and_tracks_redetect() {
    let root = tempfile::tempdir().expect("root");
    let sandbox = tempfile::tempdir().expect("sandbox");
    let bin_dir = sandbox.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let dirs = Dirs::under(root.path());
    dirs.ensure().expect("ensure dirs");

    let agent_manifest = |id: &str, module_name: &str, binary: &str, cfg_glob: &str| {
        format!(
            r#"
schema_version = 1
id = "{id}"
name = "{id}"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "test agent plugin"

[[modules]]
slot = "agent"
name = "{module_name}"
cardinality = "multi"

[capabilities]
agent_paths = ["{cfg_glob}"]
probe_binaries = ["{binary}"]
"#
        )
    };

    for (id, module_name, binary, cfg_glob) in [
        ("agent-pi", "pi", "pi", "$HOME/.pi/agent/**"),
        (
            "agent-opencode",
            "opencode",
            "opencode",
            "$HOME/.config/opencode/**",
        ),
    ] {
        let pdir = dirs.plugins().join(id);
        std::fs::create_dir_all(&pdir).expect("mkdir plugin");
        std::fs::write(
            pdir.join("plugin.toml"),
            agent_manifest(id, module_name, binary, cfg_glob),
        )
        .expect("write manifest");
    }

    let orphan_cfg = sandbox.path().join(".config/opencode/opencode.json");
    std::fs::create_dir_all(orphan_cfg.parent().expect("parent")).expect("mkdir orphan");
    std::fs::write(&orphan_cfg, r#"{"mcp":{}}"#).expect("write orphan cfg");

    let pi_file = if cfg!(windows) { "pi.cmd" } else { "pi" };
    let pi_bin = bin_dir.join(pi_file);
    std::fs::write(&pi_bin, "@echo off\n").expect("write pi bin");

    let probe =
        FsLocalProbe::new(sandbox.path()).with_path_env(Some(bin_dir.as_os_str().to_os_string()));
    let host = LocalHost::open_with_dirs(dirs, probe).expect("open host");
    host.refresh().await.expect("refresh");

    for id in ["agent-pi", "agent-opencode"] {
        let sha = host
            .plugins()
            .into_iter()
            .find(|p| p.id == id)
            .and_then(|p| p.sha256)
            .expect("sha");
        host.confirm(id, &sha).await.expect("confirm");
        host.set_enabled(id, true).await.expect("enable");
    }

    let (pi_found, pi_path) = host.detect_agent_binary("agent-pi");
    assert!(pi_found, "pi binary in sandbox PATH must be detected");
    assert!(
        pi_path.as_deref().is_some_and(|p| p.ends_with(pi_file)),
        "unexpected pi_path: {pi_path:?}"
    );

    let (oc_found, oc_path) = host.detect_agent_binary("agent-opencode");
    assert!(
        !oc_found && oc_path.is_none(),
        "orphan config file must NEVER flip opencode detection to true"
    );
    assert_eq!(host.detect_agent_binary("agent-unknown"), (false, None));
    assert_eq!(host.agent_ids(), vec!["opencode", "pi"]);
    assert_eq!(host.detected_agent_ids(), vec!["pi"]);

    let oc_file = if cfg!(windows) {
        "opencode.exe"
    } else {
        "opencode"
    };
    let oc_bin = bin_dir.join(oc_file);
    std::fs::write(&oc_bin, b"fake").expect("write opencode bin");

    let refreshed = host.redetect_agents();
    assert!(refreshed.get("agent-opencode").is_some_and(|(d, _)| *d));
    assert_eq!(host.detected_agent_ids(), vec!["opencode", "pi"]);

    std::fs::remove_file(&oc_bin).expect("remove opencode bin");
    let after_remove = host.redetect_agents();
    assert_eq!(after_remove.get("agent-opencode"), Some(&(false, None)));
    assert_eq!(host.detected_agent_ids(), vec!["pi"]);
}

#[test]
fn apply_preserves_and_merges_managed_file_hashes_across_partial_and_empty_previews() {
    use crate::sync::{FileChange, Preview};

    let root = tempfile::tempdir().expect("root");
    let sandbox = tempfile::tempdir().expect("sandbox");
    let dirs = Dirs::under(root.path());
    dirs.ensure().expect("ensure dirs");

    let host =
        LocalHost::open_with_dirs(dirs, FsLocalProbe::new(sandbox.path()).with_path_env(None))
            .expect("open LocalHost");

    let file_a = sandbox.path().join(".pi/agent/models.json");
    let file_b = sandbox.path().join(".pi/agent/settings.json");

    let preview_full = Preview {
        agent: "agent-pi".into(),
        changes: vec![
            FileChange {
                path: "~/.pi/agent/models.json".into(),
                real: file_a.clone(),
                before: None,
                after: Some(r#"{"v":1}"#.into()),
            },
            FileChange {
                path: "~/.pi/agent/settings.json".into(),
                real: file_b.clone(),
                before: None,
                after: Some(r#"{"defaultModel":"m1"}"#.into()),
            },
        ],
        keychain: Vec::new(),
        digest: "d1".into(),
    };
    let real_digest_full = zenpie_x::crypto::sha256_hex(
        &serde_json::to_vec(&preview_full.changes).expect("serialize full"),
    );
    let preview_full = Preview {
        digest: real_digest_full.clone(),
        ..preview_full
    };
    host.apply(&preview_full, &real_digest_full)
        .expect("apply full");
    let st1 = host.agent_sync_state("agent-pi").expect("state 1");
    assert_eq!(st1.managed_files_sha256.len(), 2);

    // Partial update touching only models.json MUST keep settings.json tracked.
    let partial_changes = vec![FileChange {
        path: "~/.pi/agent/models.json".into(),
        real: file_a,
        before: Some(r#"{"v":1}"#.into()),
        after: Some(r#"{"v":2}"#.into()),
    }];
    let partial_digest =
        zenpie_x::crypto::sha256_hex(&serde_json::to_vec(&partial_changes).expect("ser partial"));
    let preview_partial = Preview {
        agent: "agent-pi".into(),
        changes: partial_changes,
        keychain: Vec::new(),
        digest: partial_digest.clone(),
    };
    host.apply(&preview_partial, &partial_digest)
        .expect("apply partial");
    let st2 = host.agent_sync_state("agent-pi").expect("state 2");
    assert_eq!(st2.managed_files_sha256.len(), 2);
    assert_eq!(
        st2.managed_files_sha256.get("~/.pi/agent/settings.json"),
        st1.managed_files_sha256.get("~/.pi/agent/settings.json")
    );
    assert_ne!(
        st2.managed_files_sha256.get("~/.pi/agent/models.json"),
        st1.managed_files_sha256.get("~/.pi/agent/models.json")
    );

    // Empty preview MUST NOT wipe tracked hashes to `{}`.
    let empty_digest =
        zenpie_x::crypto::sha256_hex(&serde_json::to_vec(&Vec::<FileChange>::new()).expect("ser"));
    let preview_empty = Preview {
        agent: "agent-pi".into(),
        changes: Vec::new(),
        keychain: Vec::new(),
        digest: empty_digest.clone(),
    };
    host.apply(&preview_empty, &empty_digest)
        .expect("apply empty");
    let st3 = host.agent_sync_state("agent-pi").expect("state 3");
    assert_eq!(st3.managed_files_sha256, st2.managed_files_sha256);
}
