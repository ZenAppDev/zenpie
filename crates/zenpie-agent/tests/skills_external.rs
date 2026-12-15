//! 外部全局技能发现、共管纳管（MoveIntoManaged / CopyOnly）、冲突策略与悬空链接清理测试。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use tempfile::TempDir;
use zenpie_agent::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptMode, ExternalSkillStatus, LocalHost,
    SKILL_MANIFEST,
};
use zenpie_decl::{LoadMode, SyncOp, SyncPlan, Targets};
use zenpie_host::Capabilities;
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

/// 跨平台创建目录链接（Unix 使用 symlink，Windows 优先 symlink_dir，无特权时回退到 NTFS junction）。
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

fn install_agent_plugin(
    data: &Path,
    id: &str,
    name: &str,
    ui_label: Option<&str>,
    agent_paths: &[&str],
) {
    let paths_toml: Vec<String> = agent_paths.iter().map(|p| format!("{p:?}")).collect();
    let ui_block = match ui_label {
        Some(label) => format!("\n[ui]\nnav_slot = \"none\"\nlabel = {label:?}\n"),
        None => String::new(),
    };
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
{ui_block}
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

fn make_empty_sandbox() -> (TempDir, PathBuf, PathBuf, PathBuf, LocalHost) {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let config = tmp.path().join("config");
    let data = tmp.path().join("data");
    fs::create_dir_all(&home).expect("create home");
    fs::create_dir_all(&config).expect("create config");
    fs::create_dir_all(&data).expect("create data");
    let probe = FsLocalProbe::new(&home).with_config_dir(&config);
    let host = LocalHost::open(&data, probe).expect("open LocalHost");
    (tmp, home, config, data, host)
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

fn make_sandbox() -> (TempDir, PathBuf, PathBuf, PathBuf, LocalHost) {
    let (tmp, home, config, data, host) = make_empty_sandbox();
    install_skills_plugin(&data, "custom-skills-hub");
    install_agent_plugin(
        &data,
        "agent-pi",
        "Pi",
        Some("Pi"),
        &["~/.pi/agent/skills/**"],
    );
    install_agent_plugin(
        &data,
        "agent-claude",
        "Claude Code",
        None,
        &["~/.claude/skills/**"],
    );
    install_agent_plugin(&data, "agent-codex", "Codex", None, &["~/.codex/skills/**"]);
    install_agent_plugin(
        &data,
        "agent-dsh",
        "DSH",
        None,
        &["$CONFIG_DIR/dsh/skills/**"],
    );
    (tmp, home, config, data, host)
}

#[test]
fn scan_discovers_deduplicates_skips_managed_and_surfaces_invalid_and_broken_links() {
    let (_tmp, home, config, data, host) = make_sandbox();

    // 1. 有效技能：~/.agents/skills/deep-research + ~/.pi/agent/skills/deep-research 链接到同一目录
    let shared_skill = home.join(".agents/skills/deep-research");
    create_skill(&shared_skill, "deep-research", "Multi-agent research skill");
    write_file(
        &shared_skill.join("scripts/run.sh"),
        b"#!/bin/sh\necho hi\n",
    );
    let pi_link = home.join(".pi/agent/skills/deep-research");
    create_dir_link(&pi_link, &shared_skill);

    // 2. DSH 目录下的独立技能
    let dsh_skill = config.join("dsh/skills/dsh-helper");
    create_skill(&dsh_skill, "dsh-helper", "DSH helper skill");

    // 3. 已由 ZenPie 管理的目录（含 .zenpie-managed.json），应跳过
    let managed = home.join(".claude/skills/already-managed");
    create_skill(&managed, "already-managed", "Managed by ZenPie");
    write_file(
        &managed.join(SKILL_MANIFEST),
        br#"{"owner":"agent-claude","files":{}}"#,
    );

    // 4. 缺少 SKILL.md 的非空目录 -> InvalidSkill
    let partial = home.join(".codex/skills/partial-skill");
    write_file(&partial.join("scripts/helper.py"), b"print(1)\n");

    // 5. 空目录 -> 跳过
    fs::create_dir_all(home.join(".codex/skills/empty-dir")).expect("create empty dir");

    // 6. 悬空链接 -> BrokenLink
    let doomed_target = home.join("doomed-target");
    fs::create_dir_all(&doomed_target).expect("create doomed target");
    let broken_link = home.join(".pi/agent/skills/dangling-skill");
    create_dir_link(&broken_link, &doomed_target);
    fs::remove_dir_all(&doomed_target).expect("remove target to make link broken");

    // 7. <data>/skills/local 中：一个未登记（应发现），一个已登记（应跳过）
    let orphan_local = data.join("skills/local/orphan-local");
    create_skill(&orphan_local, "orphan-local", "Orphan local skill");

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

    // 外部同名技能应标 already_in_library = true
    let dup_external = home.join(".claude/skills/in-library");
    create_skill(&dup_external, "in-library", "External duplicate");

    let found = host.scan_external_skills().expect("scan external skills");

    // 验证跳过 already-managed、empty-dir、registered_local
    assert!(!found.iter().any(|s| s.id == "already-managed"));
    assert!(!found.iter().any(|s| s.id == "empty-dir"));

    // 验证 deep-research 合并了两个来源且 primary_path 是真实目录
    let deep = found
        .iter()
        .find(|s| s.id == "deep-research")
        .expect("deep-research found");
    assert_eq!(deep.status, ExternalSkillStatus::Unmanaged);
    assert_eq!(deep.name, "deep-research");
    assert_eq!(deep.description, "Multi-agent research skill");
    assert_eq!(deep.origins.len(), 2);
    assert!(
        deep.origins
            .iter()
            .any(|o| o.source_label == "全局 ~/.agents" && o.agent_id.is_none())
    );
    assert!(deep.origins.iter().any(|o| o.source_label == "Pi"
        && o.agent_id.as_deref() == Some("agent-pi")
        && o.is_symlink));
    assert_eq!(deep.file_count, 2);
    assert!(
        deep.skill_md_preview
            .as_deref()
            .is_some_and(|p| p.contains("deep-research"))
    );

    // 验证 DSH、orphan-local、already_in_library
    assert!(
        found
            .iter()
            .any(|s| s.id == "dsh-helper" && s.origins[0].agent_id.as_deref() == Some("agent-dsh"))
    );
    assert!(
        found
            .iter()
            .any(|s| s.id == "orphan-local" && s.origins[0].source_label == "本机目录")
    );
    let dup = found
        .iter()
        .find(|s| s.id == "in-library")
        .expect("external in-library found");
    assert!(dup.already_in_library);

    // 验证 InvalidSkill 和 BrokenLink，且排序为 Unmanaged -> InvalidSkill -> BrokenLink
    let partial_item = found
        .iter()
        .find(|s| s.id == "partial-skill")
        .expect("partial-skill found");
    assert!(matches!(
        partial_item.status,
        ExternalSkillStatus::InvalidSkill { .. }
    ));

    let broken_item = found
        .iter()
        .find(|s| s.id == "dangling-skill")
        .expect("dangling-skill found");
    assert!(matches!(
        broken_item.status,
        ExternalSkillStatus::BrokenLink { .. }
    ));

    let ranks: Vec<u8> = found
        .iter()
        .map(|s| match s.status {
            ExternalSkillStatus::Unmanaged => 0,
            ExternalSkillStatus::InvalidSkill { .. } => 1,
            ExternalSkillStatus::BrokenLink { .. } => 2,
        })
        .collect();
    let mut sorted_ranks = ranks.clone();
    sorted_ranks.sort_unstable();
    assert_eq!(ranks, sorted_ranks);
}

#[test]
fn adopt_copy_only_copies_assets_registers_settings_and_preserves_origin() {
    let (_tmp, home, _config, data, host) = make_sandbox();

    let src = home.join(".agents/skills/design-kit");
    create_skill(&src, "design-kit", "Design tokens and diagrams");
    let png_bytes = [0x89u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    write_file(&src.join("assets/logo.png"), &png_bytes);
    write_file(&src.join("scripts/build.sh"), b"#!/bin/sh\necho ok\n");

    let result = host
        .adopt_external_skill(AdoptExternalSkillRequest {
            source_path: src.clone(),
            skill_id: Some("design-kit".into()),
            desired_id: None,
            origins_to_migrate: vec![],
            mode: AdoptMode::CopyOnly,
            conflict_policy: AdoptConflictPolicy::Reject,
            targets: Targets::Specific {
                agents: vec!["agent-pi".into()],
            },
            load_mode: LoadMode::Dynamic,
        })
        .expect("adopt copy-only");

    assert_eq!(result.id, "design-kit");
    assert_eq!(result.managed_rel_path, "local/design-kit");
    assert_eq!(result.files_copied, 3);
    assert!(result.snapshot_id.is_none());
    assert!(result.migrated_origins.is_empty());
    assert!(
        result
            .warnings
            .iter()
            .any(|w| w.contains("scripts/build.sh")),
        "expected static audit warning for script: {:?}",
        result.warnings
    );

    // 原目录保持完好
    assert!(src.join("SKILL.md").is_file());
    // 目标受管目录包含完整文本与二进制文件
    let dest = data.join("skills/local/design-kit");
    assert!(dest.join("SKILL.md").is_file());
    assert_eq!(
        fs::read(dest.join("assets/logo.png")).expect("read png"),
        png_bytes
    );

    // 验证已写入 LocalSettings 且未内联 files
    let settings = host.settings("custom-skills-hub", "default");
    let skill_entry = settings["skills"]
        .as_array()
        .expect("skills array")
        .iter()
        .find(|s| s["id"] == "design-kit")
        .expect("skill entry registered");
    assert_eq!(skill_entry["origin"], "local");
    assert_eq!(skill_entry["path"], "local/design-kit");
    assert!(skill_entry.get("files").is_none());
    let adopted_from = skill_entry["source"]["adopted_from"]
        .as_str()
        .expect("adopted_from string");
    assert_eq!(adopted_from, "$HOME/.agents/skills/design-kit");
    assert!(!adopted_from.contains('\\'));

    let assignment = settings["assignments"]
        .as_array()
        .expect("assignments array")
        .iter()
        .find(|a| a["id"] == "design-kit")
        .expect("assignment registered");
    assert_eq!(assignment["load_mode"], "dynamic");
    assert_eq!(assignment["targets"]["mode"], "specific");
}

#[test]
fn adopt_move_into_managed_creates_snapshot_cleans_origin_and_allows_drift_free_sync() {
    let (_tmp, home, _config, data, host) = make_sandbox();

    let pi_skill = home.join(".pi/agent/skills/code-review");
    create_skill(&pi_skill, "code-review", "Code review helper");
    write_file(&pi_skill.join("notes.md"), b"checklist\n");

    let res = host
        .adopt_external_skill(AdoptExternalSkillRequest {
            source_path: pi_skill.clone(),
            skill_id: None,
            desired_id: None,
            origins_to_migrate: vec![pi_skill.clone()],
            mode: AdoptMode::MoveIntoManaged,
            conflict_policy: AdoptConflictPolicy::Reject,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        })
        .expect("adopt move-into-managed");

    assert_eq!(res.id, "code-review");
    assert_eq!(res.migrated_origins, vec![pi_skill.clone()]);
    let snap_id = res.snapshot_id.expect("snapshot created");
    let snap_dir = data.join("agent-snapshots").join(&snap_id);
    assert!(snap_dir.join("adopt-manifest.json").is_file());
    assert!(snap_dir.join("backups/0/SKILL.md").is_file());
    // SyncExecutor::snapshots 不应把 adopt 快照误当成同步回滚快照
    assert!(host.executor().snapshots().is_empty());

    // 原未受管目录已清理
    assert!(!pi_skill.exists());
    // 受管库已保存文件
    assert!(data.join("skills/local/code-review/SKILL.md").is_file());

    // 随后执行 SyncExecutor 同步到 ~/.pi/agent/skills/code-review 不应触发 Drift
    let caps = Capabilities {
        agent_paths: vec!["$HOME/.pi/agent/skills/**".into()],
        ..Capabilities::default()
    };
    let mut files = BTreeMap::new();
    files.insert(
        "SKILL.md".to_string(),
        fs::read_to_string(data.join("skills/local/code-review/SKILL.md")).expect("read skill"),
    );
    let plan = SyncPlan {
        agent: "agent-pi".into(),
        operations: vec![SyncOp::SyncSkill {
            name: "code-review".into(),
            target: "$HOME/.pi/agent/skills".into(),
            files,
        }],
    };
    let preview = host
        .executor()
        .preview(&plan, &caps)
        .expect("drift-free preview after MoveIntoManaged");
    assert!(!preview.is_empty());
    host.executor()
        .apply(&preview, &preview.digest)
        .expect("apply managed skill");
    assert!(pi_skill.join(SKILL_MANIFEST).is_file());
}

#[test]
fn conflict_policies_reject_rename_overwrite_local_and_protect_remote_locked() {
    let (_tmp, home, _config, data, host) = make_sandbox();

    let src1 = home.join(".agents/skills/my-skill");
    create_skill(&src1, "my-skill", "First version");
    let src2 = home.join(".claude/skills/my-skill");
    create_skill(&src2, "my-skill", "Second version");

    // 首次纳管成功
    host.adopt_external_skill(AdoptExternalSkillRequest {
        source_path: src1.clone(),
        skill_id: None,
        desired_id: None,
        origins_to_migrate: vec![],
        mode: AdoptMode::CopyOnly,
        conflict_policy: AdoptConflictPolicy::Reject,
        targets: Targets::Global,
        load_mode: LoadMode::Dynamic,
    })
    .expect("first adopt");

    // Reject 拒绝重名
    let err = host
        .adopt_external_skill(AdoptExternalSkillRequest {
            source_path: src2.clone(),
            skill_id: None,
            desired_id: None,
            origins_to_migrate: vec![],
            mode: AdoptMode::CopyOnly,
            conflict_policy: AdoptConflictPolicy::Reject,
            targets: Targets::Global,
            load_mode: LoadMode::Dynamic,
        })
        .expect_err("reject duplicate");
    assert!(err.to_string().contains("已存在"));

    // Rename 自动后缀 -2
    let renamed = host
        .adopt_external_skill(AdoptExternalSkillRequest {
            source_path: src2.clone(),
            skill_id: None,
            desired_id: None,
            origins_to_migrate: vec![],
            mode: AdoptMode::CopyOnly,
            conflict_policy: AdoptConflictPolicy::Rename,
            targets: Targets::Global,
            load_mode: LoadMode::Dynamic,
        })
        .expect("rename duplicate");
    assert_eq!(renamed.id, "my-skill-2");
    assert!(data.join("skills/local/my-skill-2/SKILL.md").is_file());

    // OverwriteLocal 覆盖已有本地技能
    let overwritten = host
        .adopt_external_skill(AdoptExternalSkillRequest {
            source_path: src2.clone(),
            skill_id: None,
            desired_id: Some("my-skill".into()),
            origins_to_migrate: vec![],
            mode: AdoptMode::CopyOnly,
            conflict_policy: AdoptConflictPolicy::OverwriteLocal,
            targets: Targets::Global,
            load_mode: LoadMode::Dynamic,
        })
        .expect("overwrite local");
    assert_eq!(overwritten.id, "my-skill");
    let body = fs::read_to_string(data.join("skills/local/my-skill/SKILL.md")).expect("read");
    assert!(body.contains("Second version"));

    // 构造远程锁定技能 skills-lock.json，OverwriteLocal 必须拒绝覆盖
    let lock_json = json!({
        "schema_version": 1,
        "skills": {
            "remote-locked": {
                "plugin": "custom-skills-hub",
                "initial_assignment": {
                    "id": "remote-locked",
                    "label": "remote-locked",
                    "enabled": true,
                    "targets": { "mode": "global" },
                    "load_mode": "static"
                },
                "path": "remote-locked",
                "name": "remote-locked",
                "from_skills_sh": false,
                "summary": "Locked remote skill",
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

    let remote_err = host
        .adopt_external_skill(AdoptExternalSkillRequest {
            source_path: src2,
            skill_id: None,
            desired_id: Some("remote-locked".into()),
            origins_to_migrate: vec![],
            mode: AdoptMode::CopyOnly,
            conflict_policy: AdoptConflictPolicy::OverwriteLocal,
            targets: Targets::Global,
            load_mode: LoadMode::Dynamic,
        })
        .expect_err("must refuse overwriting remote locked skill");
    assert!(remote_err.to_string().contains("远程锁定技能"));
}

#[test]
fn remove_broken_external_link_only_removes_dangling_links_inside_known_roots() {
    let (_tmp, home, _config, _data, host) = make_sandbox();

    // 1. 合法的悬空链接 -> 清理成功
    let temp_target = home.join("temp-target");
    fs::create_dir_all(&temp_target).expect("create target");
    let dangling = home.join(".pi/agent/skills/broken-one");
    create_dir_link(&dangling, &temp_target);
    fs::remove_dir_all(&temp_target).expect("remove target");
    assert!(fs::symlink_metadata(&dangling).is_ok());

    host.remove_broken_external_link(&dangling)
        .expect("remove dangling link");
    assert!(fs::symlink_metadata(&dangling).is_err());

    // 2. 真实目录 -> 必须拒绝
    let real_dir = home.join(".pi/agent/skills/real-skill");
    create_skill(&real_dir, "real-skill", "Real dir");
    assert!(host.remove_broken_external_link(&real_dir).is_err());
    assert!(real_dir.join("SKILL.md").is_file());

    // 3. 指向有效目标的链接 -> 必须拒绝
    let valid_link = home.join(".agents/skills/valid-link");
    create_dir_link(&valid_link, &real_dir);
    assert!(host.remove_broken_external_link(&valid_link).is_err());
    assert!(fs::symlink_metadata(&valid_link).is_ok());

    // 4. 外部技能根目录之外的悬空链接 -> 必须拒绝
    let outside_target = home.join("outside-target");
    fs::create_dir_all(&outside_target).expect("create outside target");
    let outside_link = home.join("random-dir/dangling-outside");
    create_dir_link(&outside_link, &outside_target);
    fs::remove_dir_all(&outside_target).expect("remove outside target");
    assert!(host.remove_broken_external_link(&outside_link).is_err());
    assert!(fs::symlink_metadata(&outside_link).is_ok());
}

#[test]
fn move_into_managed_cleans_dual_real_and_symlink_origins_and_never_deletes_managed_dirs() {
    let (_tmp, home, _config, data, host) = make_sandbox();

    // 1. 真实目录在 ~/.agents/skills/shared-skill，~/.pi/agent/skills/shared-skill 是指向前者的链接
    let agents_dir = home.join(".agents/skills/shared-skill");
    create_skill(&agents_dir, "shared-skill", "Shared across agents");
    write_file(&agents_dir.join("guide.md"), b"hello\n");
    let pi_link = home.join(".pi/agent/skills/shared-skill");
    create_dir_link(&pi_link, &agents_dir);

    // 2. 另有一个已被 ZenPie 管理的目录（含 .zenpie-managed.json），即使被误传入 origins_to_migrate 也必须保留
    let managed_claude = home.join(".claude/skills/shared-skill");
    create_skill(&managed_claude, "shared-skill", "Managed copy");
    write_file(
        &managed_claude.join(SKILL_MANIFEST),
        br#"{"owner":"agent-claude","files":{}}"#,
    );

    let res = host
        .adopt_external_skill(AdoptExternalSkillRequest {
            source_path: agents_dir.clone(),
            skill_id: Some("shared-skill".into()),
            desired_id: None,
            origins_to_migrate: vec![agents_dir.clone(), pi_link.clone(), managed_claude.clone()],
            mode: AdoptMode::MoveIntoManaged,
            conflict_policy: AdoptConflictPolicy::Reject,
            targets: Targets::Global,
            load_mode: LoadMode::Dynamic,
        })
        .expect("adopt dual origins");

    assert_eq!(res.id, "shared-skill");
    assert_eq!(res.migrated_origins.len(), 2);
    assert!(res.migrated_origins.contains(&agents_dir));
    assert!(res.migrated_origins.contains(&pi_link));
    assert!(!res.migrated_origins.contains(&managed_claude));

    // 两处未受管来源均已清理，无悬空链接残留；已受管目录完好无损
    assert!(fs::symlink_metadata(&agents_dir).is_err());
    assert!(fs::symlink_metadata(&pi_link).is_err());
    assert!(managed_claude.join(SKILL_MANIFEST).is_file());

    // 快照已备份真实目录文件
    let snap_id = res.snapshot_id.expect("snapshot created");
    let snap_dir = data.join("agent-snapshots").join(&snap_id);
    assert!(snap_dir.join("adopt-manifest.json").is_file());
    assert!(snap_dir.join("backups/0/SKILL.md").is_file());
    assert!(snap_dir.join("backups/0/guide.md").is_file());

    // 受管同步到 ~/.pi/agent/skills/shared-skill 零漂移
    let caps = Capabilities {
        agent_paths: vec!["$HOME/.pi/agent/skills/**".into()],
        ..Capabilities::default()
    };
    let mut files = BTreeMap::new();
    files.insert(
        "SKILL.md".to_string(),
        fs::read_to_string(data.join("skills/local/shared-skill/SKILL.md")).expect("read skill"),
    );
    let plan = SyncPlan {
        agent: "agent-pi".into(),
        operations: vec![SyncOp::SyncSkill {
            name: "shared-skill".into(),
            target: "$HOME/.pi/agent/skills".into(),
            files,
        }],
    };
    let preview = host
        .executor()
        .preview(&plan, &caps)
        .expect("drift-free preview after dual-origin MoveIntoManaged");
    assert!(!preview.is_empty());
    host.executor()
        .apply(&preview, &preview.digest)
        .expect("apply managed skill to pi");
    assert!(pi_link.join(SKILL_MANIFEST).is_file());
}

#[test]
fn scan_prunes_empty_adopt_staging_and_follows_nested_dir_links_with_cycle_guard() {
    let (_tmp, home, _config, data, host) = make_sandbox();

    // 1. 空 `.adopt-*` 暂存目录应在扫描时自动清理
    let empty_staging = data.join("skills/local/.adopt-stale-123");
    fs::create_dir_all(&empty_staging).expect("create empty adopt staging dir");
    assert!(empty_staging.is_dir());

    // 2. 技能内部包含指向外部脚本目录的符号链接/联接点 + 反向回环链接（防环守卫）
    let shared_scripts = home.join("shared-scripts");
    write_file(&shared_scripts.join("render.py"), b"print('ok')\n");
    let skill_dir = home.join(".agents/skills/linked-inner");
    create_skill(&skill_dir, "linked-inner", "Skill with inner dir link");
    create_dir_link(&skill_dir.join("scripts"), &shared_scripts);
    // 回环链接：scripts/loop -> skill_dir（不得死循环）
    create_dir_link(&shared_scripts.join("loop-back"), &skill_dir);

    let scanned = host.scan_external_skills().expect("scan");
    assert!(
        !empty_staging.exists(),
        "empty .adopt-* staging must be pruned"
    );

    let item = scanned
        .iter()
        .find(|s| s.id == "linked-inner")
        .expect("linked-inner discovered");
    assert!(matches!(item.status, ExternalSkillStatus::Unmanaged));
    assert_eq!(
        item.file_count, 2,
        "must count both SKILL.md and scripts/render.py"
    );
    assert!(item.total_bytes > 0);

    let adopted = host
        .adopt_external_skill(AdoptExternalSkillRequest {
            source_path: skill_dir,
            skill_id: None,
            desired_id: None,
            origins_to_migrate: vec![],
            mode: AdoptMode::CopyOnly,
            conflict_policy: AdoptConflictPolicy::Reject,
            targets: Targets::Global,
            load_mode: LoadMode::Dynamic,
        })
        .expect("adopt skill containing nested dir link");
    assert_eq!(adopted.files_copied, 2);
    assert!(data.join("skills/local/linked-inner/SKILL.md").is_file());
    assert!(
        data.join("skills/local/linked-inner/scripts/render.py")
            .is_file()
    );
}

#[test]
fn remove_invalid_local_skill_only_deletes_unregistered_broken_dirs_under_local_pool() {
    let (_tmp, home, _config, data, host) = make_sandbox();

    // 1. 合法可删除：`<data>/skills/local/diagram-design` 缺 SKILL.md 且未登记
    let broken_local = data.join("skills/local/diagram-design");
    write_file(&broken_local.join("scripts/export.py"), b"pass\n");
    assert!(broken_local.is_dir());

    host.remove_invalid_local_skill(&broken_local)
        .expect("remove invalid local dir");
    assert!(!broken_local.exists());

    // 2. 包含有效 SKILL.md 的本地目录 -> 必须拒绝
    let valid_local = data.join("skills/local/valid-unregistered");
    create_skill(&valid_local, "valid-unregistered", "Valid local skill");
    assert!(host.remove_invalid_local_skill(&valid_local).is_err());
    assert!(valid_local.join("SKILL.md").is_file());

    // 3. 含 .zenpie-managed.json 的受管目录 -> 必须拒绝
    let managed_local = data.join("skills/local/managed-broken");
    write_file(
        &managed_local.join(SKILL_MANIFEST),
        br#"{"owner":"agent-pi","files":{}}"#,
    );
    assert!(host.remove_invalid_local_skill(&managed_local).is_err());
    assert!(managed_local.is_dir());

    // 4. `<data>/skills/local` 以外的无 SKILL.md 目录 -> 必须拒绝
    let outside_broken = home.join(".agents/skills/broken-external");
    write_file(&outside_broken.join("notes.txt"), b"orphan\n");
    assert!(host.remove_invalid_local_skill(&outside_broken).is_err());
    assert!(outside_broken.is_dir());
}

#[test]
fn direct_scan_external_skills_only_scans_global_non_agent_roots() {
    let (_tmp, home, config, data, _host) = make_empty_sandbox();

    create_skill(
        &home.join(".agents/skills/global-one"),
        "global-one",
        "Global shared skill",
    );
    create_skill(
        &data.join("skills/local/local-orphan"),
        "local-orphan",
        "Local pool skill",
    );
    // Agent 专属目录在未通过清单动态注入时不应被硬编码扫描
    create_skill(
        &home.join(".pi/agent/skills/uninstalled-pi"),
        "uninstalled-pi",
        "Should not be scanned without plugin",
    );
    create_skill(
        &config.join("dsh/skills/uninstalled-dsh"),
        "uninstalled-dsh",
        "Should not be scanned without plugin",
    );

    let found = zenpie_agent::skills_external::scan_external_skills(
        &home,
        Some(&config),
        &data,
        &BTreeSet::new(),
    )
    .expect("direct scan");
    let ids: Vec<&str> = found.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["global-one", "local-orphan"]);
}

#[tokio::test]
async fn brand_new_agent_plugin_scans_adopts_and_cleans_links_with_zero_core_changes() {
    let (_tmp, home, config, data, host) = make_empty_sandbox();

    // 安装全新 Agent 插件（含 ~/$CONFIG_DIR 技能目录、$WORKSPACE 目录与重复全局目录）
    install_skills_plugin(&data, "alt-skills-hub");
    install_agent_plugin(
        &data,
        "agent-nova",
        "Nova Adapter",
        Some("Nova CLI"),
        &[
            "~/.nova/skills/**",
            "$CONFIG_DIR/nova/skills/*",
            "$WORKSPACE/.nova/skills/**",
            "~/.agents/skills/**",
            "~/.nova/config.yml",
        ],
    );
    // 第二个插件重复声明同一目录，验证去重与确定性排序
    install_agent_plugin(&data, "agent-zeta", "Zeta", None, &["~/.nova/skills"]);
    host.refresh().await.expect("refresh local host");

    // 校验派生出的技能根目录（自动忽略 $WORKSPACE 与非 skills 路径）
    let derived = host.agent_skill_roots().expect("agent_skill_roots");
    assert!(derived.iter().any(|r| {
        r.agent_id == "agent-nova"
            && r.source_label == "Nova CLI"
            && r.dir.ends_with(".nova/skills")
    }));
    assert!(derived.iter().any(|r| {
        r.agent_id == "agent-nova" && r.source_label == "Nova CLI" && r.dir.ends_with("nova/skills")
    }));
    assert!(
        !derived
            .iter()
            .any(|r| r.dir.to_string_lossy().contains("WORKSPACE"))
    );

    let nova_home_skill = home.join(".nova/skills/nova-craft");
    create_skill(&nova_home_skill, "nova-craft", "Crafted for Nova");
    let nova_cfg_skill = config.join("nova/skills/nova-cfg");
    create_skill(&nova_cfg_skill, "nova-cfg", "Config-dir skill for Nova");
    let shared_skill = home.join(".agents/skills/shared-global");
    create_skill(&shared_skill, "shared-global", "Global shared");

    // 悬空链接放在新 Agent 技能目录下
    let doomed = home.join("nova-doomed");
    fs::create_dir_all(&doomed).expect("mkdir doomed");
    let broken = home.join(".nova/skills/nova-dangling");
    create_dir_link(&broken, &doomed);
    fs::remove_dir_all(&doomed).expect("rm doomed");

    let scanned = host.scan_external_skills().expect("scan with nova plugin");
    let craft = scanned
        .iter()
        .find(|s| s.id == "nova-craft")
        .expect("nova-craft discovered");
    assert_eq!(
        craft.origins.len(),
        1,
        "overlapping root must be deduplicated"
    );
    assert_eq!(craft.origins[0].source_label, "Nova CLI");
    assert_eq!(craft.origins[0].agent_id.as_deref(), Some("agent-nova"));

    let cfg_item = scanned
        .iter()
        .find(|s| s.id == "nova-cfg")
        .expect("nova-cfg discovered");
    assert_eq!(cfg_item.origins[0].source_label, "Nova CLI");
    assert_eq!(cfg_item.origins[0].agent_id.as_deref(), Some("agent-nova"));

    let global_item = scanned
        .iter()
        .find(|s| s.id == "shared-global")
        .expect("shared-global discovered");
    assert_eq!(global_item.origins.len(), 1);
    assert_eq!(global_item.origins[0].source_label, "全局 ~/.agents");
    assert!(global_item.origins[0].agent_id.is_none());

    // MoveIntoManaged 纳管新 Agent 插件目录下的技能，验证快照与原目录清理
    let adopted = host
        .adopt_external_skill(AdoptExternalSkillRequest {
            source_path: nova_home_skill.clone(),
            skill_id: None,
            desired_id: None,
            origins_to_migrate: vec![nova_home_skill.clone()],
            mode: AdoptMode::MoveIntoManaged,
            conflict_policy: AdoptConflictPolicy::Reject,
            targets: Targets::Specific {
                agents: vec!["agent-nova".into()],
            },
            load_mode: LoadMode::Dynamic,
        })
        .expect("adopt nova skill");
    assert_eq!(adopted.id, "nova-craft");
    assert_eq!(adopted.migrated_origins, vec![nova_home_skill.clone()]);
    assert!(adopted.snapshot_id.is_some());
    assert!(!nova_home_skill.exists());
    assert!(data.join("skills/local/nova-craft/SKILL.md").is_file());

    // 安全清理新 Agent 插件目录下的悬空链接
    host.remove_broken_external_link(&broken)
        .expect("remove broken link under dynamic agent root");
    assert!(fs::symlink_metadata(&broken).is_err());
}

#[test]
fn adopt_fails_cleanly_without_skills_plugin_while_scan_works() {
    let (_tmp, home, _config, _data, host) = make_empty_sandbox();
    let global_skill = home.join(".agents/skills/orphan-global");
    create_skill(&global_skill, "orphan-global", "Orphan skill");

    let scanned = host.scan_external_skills().expect("scan without plugin");
    assert!(scanned.iter().any(|s| s.id == "orphan-global"));

    let err = host
        .adopt_external_skill(AdoptExternalSkillRequest {
            source_path: global_skill,
            skill_id: None,
            desired_id: None,
            origins_to_migrate: vec![],
            mode: AdoptMode::CopyOnly,
            conflict_policy: AdoptConflictPolicy::Reject,
            targets: Targets::Global,
            load_mode: LoadMode::Dynamic,
        })
        .expect_err("adopt must require an installed or configured skills plugin");
    assert!(err.to_string().contains("Skills 插件"), "{err}");
}

#[test]
fn scan_skips_nested_empty_dirs_and_prunes_stale_empty_zenpie_skills_router() {
    let (_tmp, home, _config, _data, host) = make_sandbox();

    // 1. 复现真实用户现场：Pi 曾启用按需技能后全部切回常驻，旧版未清理 `.skills/<name>/` 空子目录，
    //    留下无 SKILL.md、无 .zenpie-managed.json 的 `zenpie-skills/.skills/...` 骨架
    let stale_pi_router = home.join(".pi/agent/skills/zenpie-skills");
    fs::create_dir_all(stale_pi_router.join(".skills/codebase-maintenance"))
        .expect("mkdir stale router child 1");
    fs::create_dir_all(stale_pi_router.join(".skills/deep-research/refs"))
        .expect("mkdir stale router child 2");

    // 2. 普通技能目录仅剩空子目录（无任何文件）-> 应视为实质空目录跳过，但不得擅自删除非路由目录
    let empty_nested = home.join(".codex/skills/empty-nested/scripts/sub");
    fs::create_dir_all(&empty_nested).expect("mkdir empty nested");

    // 3. 若另一个 Agent 目录下的 `zenpie-skills` 缺少 SKILL.md 且混入了系统元数据文件（如 `.DS_Store`），
    //    应跳过不误报为无效外部技能，且绝不删除非空目录中的文件
    let stale_claude_router = home.join(".claude/skills/zenpie-skills");
    write_file(&stale_claude_router.join(".DS_Store"), b"finder-meta");

    // 4. 真正缺少 SKILL.md 但包含普通文件的外部目录仍须上报 InvalidSkill
    let real_invalid = home.join(".codex/skills/real-invalid");
    write_file(&real_invalid.join("scripts/helper.py"), b"print(1)\n");

    let found = host.scan_external_skills().expect("scan external skills");

    assert!(
        !found.iter().any(|s| s.id == "zenpie-skills"),
        "残留 zenpie-skills 路由骨架不应作为无效外部技能暴露：{found:#?}"
    );
    assert!(
        !found.iter().any(|s| s.id == "empty-nested"),
        "仅含空子目录的目录不应作为无效外部技能暴露：{found:#?}"
    );
    assert!(
        !stale_pi_router.exists(),
        "完全不含文件的空 zenpie-skills 骨架应在扫描时顺手回收"
    );
    assert!(
        empty_nested.is_dir(),
        "非 zenpie-skills 的普通空目录只跳过不擅自删除"
    );
    assert!(
        stale_claude_router.join(".DS_Store").is_file(),
        "非空目录中的文件不得在只读扫描时被删除"
    );

    let invalid = found
        .iter()
        .find(|s| s.id == "real-invalid")
        .expect("real-invalid must still be reported");
    assert!(matches!(
        invalid.status,
        ExternalSkillStatus::InvalidSkill { ref reason } if reason.contains("SKILL.md")
    ));
}
