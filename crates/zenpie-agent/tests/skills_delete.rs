//! 受管技能（本地与远程锁定）与未纳管外部技能删除安全测试。

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use tempfile::TempDir;
use zenpie_agent::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptMode, LocalHost, SKILL_MANIFEST,
};
use zenpie_decl::{LoadMode, Targets};
use zenpie_host::wasm::FsLocalProbe;

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, bytes).expect("write test file");
}

fn create_skill(dir: &Path, name: &str, desc: &str) {
    let md = format!(
        "---\nname: {name}\ndescription: {desc}\n---\n# {name}\n\nUse this skill carefully.\n"
    );
    write_file(&dir.join("SKILL.md"), md.as_bytes());
}

fn create_dir_link(link: &Path, target: &Path) {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).expect("create link parent");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).expect("create unix symlink");
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return;
        }
        let link_win = link.to_string_lossy().replace('/', "\\");
        let target_win = target.to_string_lossy().replace('/', "\\");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &link_win, &target_win])
            .status()
            .expect("invoke mklink /J");
        assert!(status.success(), "mklink /J failed for {}", link.display());
    }
}

fn install_agent_plugin(data: &Path, id: &str, name: &str, agent_paths: &[&str]) {
    let paths_toml: Vec<String> = agent_paths.iter().map(|p| format!("{p:?}")).collect();
    let manifest = format!(
        r#"schema_version = 1
id = {id:?}
name = {name:?}
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "test agent plugin"

[[modules]]
slot = "agent"
name = "default"
cardinality = "multi"

[capabilities]
agent_paths = [{paths}]
"#,
        paths = paths_toml.join(", ")
    );
    write_file(
        &data.join("plugins").join(id).join("plugin.toml"),
        manifest.as_bytes(),
    );
}

fn install_skills_plugin(data: &Path, id: &str) {
    let manifest = format!(
        r#"schema_version = 1
id = {id:?}
name = "Test Skills Hub"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "test skills plugin"

[[modules]]
slot = "skills"
name = "default"
cardinality = "exclusive"
"#
    );
    write_file(
        &data.join("plugins").join(id).join("plugin.toml"),
        manifest.as_bytes(),
    );
}

fn make_sandbox() -> (TempDir, PathBuf, PathBuf, LocalHost) {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let config = tmp.path().join("config");
    let data = tmp.path().join("data");
    fs::create_dir_all(&home).expect("create home");
    fs::create_dir_all(&config).expect("create config");
    fs::create_dir_all(&data).expect("create data");
    install_skills_plugin(&data, "custom-skills-hub");
    install_agent_plugin(&data, "agent-pi", "Pi", &["~/.pi/agent/skills/**"]);
    install_agent_plugin(
        &data,
        "agent-claude",
        "Claude Code",
        &["~/.claude/skills/**"],
    );
    install_agent_plugin(&data, "agent-codex", "Codex", &["~/.codex/skills/**"]);
    let probe = FsLocalProbe::new(&home).with_config_dir(&config);
    let host = LocalHost::open(&data, probe).expect("open LocalHost");
    (tmp, home, data, host)
}

#[test]
fn delete_skill_removes_local_managed_dir_and_settings_and_remote_locked_skill() {
    let (_tmp, home, data, host) = make_sandbox();

    // 1. 纳管一个本地技能到 <data>/skills/local/ai-sdk
    let src = home.join(".agents/skills/ai-sdk");
    create_skill(&src, "ai-sdk", "AI SDK guide");
    host.adopt_external_skill(AdoptExternalSkillRequest {
        source_path: src.clone(),
        skill_id: Some("ai-sdk".into()),
        desired_id: None,
        origins_to_migrate: vec![],
        mode: AdoptMode::CopyOnly,
        conflict_policy: AdoptConflictPolicy::Reject,
        targets: Targets::Global,
        load_mode: LoadMode::Dynamic,
    })
    .expect("adopt ai-sdk");

    let local_dir = data.join("skills/local/ai-sdk");
    assert!(local_dir.join("SKILL.md").is_file());

    let deleted = host.delete_skill("ai-sdk").expect("delete local skill");
    assert!(deleted);
    assert!(!local_dir.exists(), "本地受管目录应被删除");
    assert!(src.join("SKILL.md").is_file(), "原外部目录不受影响");

    let settings = host.settings("custom-skills-hub", "default");
    assert!(
        settings["skills"]
            .as_array()
            .is_none_or(|arr| arr.iter().all(|s| s["id"] != "ai-sdk")),
        "settings.skills 应清除 ai-sdk"
    );
    assert!(
        settings["assignments"]
            .as_array()
            .is_none_or(|arr| arr.iter().all(|a| a["id"] != "ai-sdk")),
        "settings.assignments 应清除 ai-sdk"
    );

    // 2. 删除 skills-lock.json 登记的远程锁定技能
    let remote_dir = data.join("skills/remote-one");
    create_skill(&remote_dir, "remote-one", "Remote locked skill");
    let lock_json = json!({
        "schema_version": 1,
        "skills": {
            "remote-one": {
                "plugin": "custom-skills-hub",
                "initial_assignment": {
                    "id": "remote-one",
                    "label": "remote-one",
                    "enabled": true,
                    "targets": { "mode": "global" },
                    "load_mode": "static"
                },
                "path": "remote-one",
                "name": "remote-one",
                "from_skills_sh": false,
                "summary": "Remote locked skill",
                "repository": "https://github.com/example/skills",
                "subpath": "",
                "commit_sha": "0123456789abcdef0123456789abcdef01234567",
                "content_sha256": "deadbeef",
                "file_hashes": {}
            }
        }
    });
    write_file(
        &data.join("skills-lock.json"),
        serde_json::to_vec_pretty(&lock_json)
            .expect("serialize lock")
            .as_slice(),
    );

    assert!(
        host.delete_skill("remote-one")
            .expect("delete remote skill")
    );
    assert!(!remote_dir.exists(), "远程锁定目录应被删除");
    let lock_after: serde_json::Value =
        serde_json::from_slice(&fs::read(data.join("skills-lock.json")).expect("read lock"))
            .expect("parse lock");
    assert!(lock_after["skills"].get("remote-one").is_none());

    // 3. 拒绝非法路径穿越 ID
    assert!(host.delete_skill("../escape").is_err());
}

#[test]
fn remove_external_skill_cleans_unmanaged_dirs_and_links_and_blocks_protected_paths() {
    let (_tmp, home, data, host) = make_sandbox();

    // 1. 合法未纳管技能（真目录 + Agent 软链）-> 一并删除
    let agents_dir = home.join(".agents/skills/ext-one");
    create_skill(&agents_dir, "ext-one", "Unmanaged external skill");
    let pi_link = home.join(".pi/agent/skills/ext-one");
    create_dir_link(&pi_link, &agents_dir);

    let removed = host
        .remove_external_skill(&[agents_dir.clone(), pi_link.clone()])
        .expect("remove unmanaged external skill");
    assert_eq!(removed, 2);
    assert!(fs::symlink_metadata(&pi_link).is_err());
    assert!(fs::symlink_metadata(&agents_dir).is_err());

    // 2. 外部 Agent 目录下的无效目录（缺 SKILL.md）-> 允许删除
    let bad_ext = home.join(".codex/skills/bad-ext");
    write_file(&bad_ext.join("notes.txt"), b"orphan");
    assert_eq!(
        host.remove_external_skill(std::slice::from_ref(&bad_ext))
            .expect("remove invalid external dir"),
        1
    );
    assert!(!bad_ext.exists());

    // 3. 外部软链指向非根目录真实路径：仅删软链，不删外部目标
    let external_target = home.join("my-project/custom-skill");
    create_skill(&external_target, "custom-skill", "Outside repo skill");
    let claude_link = home.join(".claude/skills/custom-skill");
    create_dir_link(&claude_link, &external_target);
    assert_eq!(
        host.remove_external_skill(std::slice::from_ref(&claude_link))
            .expect("remove only symlink"),
        1
    );
    assert!(fs::symlink_metadata(&claude_link).is_err());
    assert!(
        external_target.join("SKILL.md").is_file(),
        "仅删软链不得误删根目录外的目标目录"
    );

    // 4. 保护规则：根目录外路径 / 受管同步目录 / zenpie-skills / 已登记本地技能 一律拒绝
    assert!(
        host.remove_external_skill(std::slice::from_ref(&external_target))
            .is_err()
    );
    assert!(external_target.join("SKILL.md").is_file());

    let managed_sync = home.join(".claude/skills/synced-one");
    create_skill(&managed_sync, "synced-one", "Managed sync");
    write_file(
        &managed_sync.join(SKILL_MANIFEST),
        br#"{"owner":"agent-claude","files":{}}"#,
    );
    assert!(
        host.remove_external_skill(std::slice::from_ref(&managed_sync))
            .is_err()
    );
    assert!(managed_sync.join(SKILL_MANIFEST).is_file());

    let router_dir = home.join(".pi/agent/skills/zenpie-skills");
    write_file(&router_dir.join("SKILL.md"), b"# router");
    assert!(
        host.remove_external_skill(std::slice::from_ref(&router_dir))
            .is_err()
    );
    assert!(router_dir.join("SKILL.md").is_file());

    let registered_local = data.join("skills/local/in-library");
    create_skill(&registered_local, "in-library", "Already registered");
    host.set_settings(
        "custom-skills-hub",
        "default",
        json!({
            "skills": [{
                "id": "in-library",
                "name": "in-library",
                "summary": "Already registered",
                "origin": "local",
                "path": "local/in-library",
                "source": {"kind": "local"}
            }],
            "assignments": []
        }),
    )
    .expect("register in-library");
    assert!(
        host.remove_external_skill(std::slice::from_ref(&registered_local))
            .is_err()
    );
    assert!(registered_local.join("SKILL.md").is_file());
}
