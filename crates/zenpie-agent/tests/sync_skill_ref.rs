#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use serde_json::json;
use zenpie_agent::{ChangeGroup, ChangeKind, SkillRefTable, SyncError, SyncExecutor};
use zenpie_decl::{KeyEdit, StructuredFormat, SyncOp, SyncPlan};
use zenpie_host::Capabilities;
use zenpie_host::wasm::FsLocalProbe;

const TOML: &str = "# 我的 Codex 配置\r\nmodel = \"gpt\"  # 别动\r\n";

fn caps() -> Capabilities {
    Capabilities {
        agent_paths: vec![
            "~/.codex/config.toml".into(),
            "~/.codex/AGENTS.md".into(),
            "~/.codex/skills/**".into(),
            "~/.codex/legacy.txt".into(),
        ],
        ..Capabilities::default()
    }
}

fn executor(home: &Path, skills_root: &Path) -> SyncExecutor {
    SyncExecutor::new(FsLocalProbe::new(home), home.join("snapshots")).with_skills_root(skills_root)
}

fn read(home: &Path, rel: &str) -> String {
    std::fs::read_to_string(home.join(rel)).expect(rel)
}

#[test]
fn skill_ref_sync_tiered_preview_on_demand_diff_binary_and_lightweight_snapshot_rollback() {
    let home = tempfile::tempdir().expect("home");
    let h = home.path();
    std::fs::create_dir_all(h.join(".codex")).expect("mkdir codex");
    std::fs::write(h.join(".codex/config.toml"), TOML).expect("seed toml");

    let skills_root = h.join(".zenpie/data/skills");
    std::fs::create_dir_all(skills_root.join("pdf/refs")).expect("mkdir pdf");
    std::fs::create_dir_all(skills_root.join("pdf/assets")).expect("mkdir pdf assets");
    std::fs::create_dir_all(skills_root.join("local/deep-research")).expect("mkdir dyn1");
    std::fs::create_dir_all(skills_root.join("code-review")).expect("mkdir dyn2");

    let pdf_md_v1 = format!("# PDF Skill v1\n{}", "line of pdf guidance\n".repeat(120));
    let pdf_ref = "# PDF Reference Spec\nDetails...\n";
    let pdf_bin: &[u8] = &[0x00, 0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0xff, 0xfe, 0x42];
    std::fs::write(skills_root.join("pdf/SKILL.md"), &pdf_md_v1).expect("write pdf md");
    std::fs::write(skills_root.join("pdf/refs/spec.md"), pdf_ref).expect("write pdf ref");
    std::fs::write(skills_root.join("pdf/assets/logo.bin"), pdf_bin).expect("write pdf bin");
    std::fs::write(
        skills_root.join("local/deep-research/SKILL.md"),
        "# Deep Research\nBody\n",
    )
    .expect("write dyn1");
    std::fs::write(
        skills_root.join("code-review/SKILL.md"),
        "# Code Review\nChecklist\n",
    )
    .expect("write dyn2");

    let mut refs = SkillRefTable::new();
    let tok_pdf = refs.register_dir("pdf", "SKILL.md").expect("reg pdf");
    let tok_dyn1 = refs
        .register_dir("local/deep-research", "SKILL.md")
        .expect("reg dyn1");
    let tok_dyn2 = refs
        .register_dir("code-review", "SKILL.md")
        .expect("reg dyn2");
    assert_eq!(refs.len(), 3);

    let mut pdf_placeholder = BTreeMap::new();
    pdf_placeholder.insert("SKILL.md".into(), tok_pdf);

    let mut router_files = BTreeMap::new();
    router_files.insert("SKILL.md".into(), "# ZenPie Dynamic Skills Router\n".into());
    router_files.insert(".skills/deep-research/SKILL.md".into(), tok_dyn1);
    router_files.insert(".skills/code-review/SKILL.md".into(), tok_dyn2);
    router_files.insert(
        ".skills/inline-only/SKILL.md".into(),
        "__zenpie_skill_ref:forged__".into(),
    );

    let mut sync_plan = SyncPlan::new("agent-codex")
        .push(SyncOp::EditStructured {
            path: "~/.codex/config.toml".into(),
            format: StructuredFormat::Toml,
            edits: vec![KeyEdit {
                keys: vec!["mcp_servers".into(), "zenpie".into(), "url".into()],
                value: Some(json!("http://127.0.0.1:3625/mcp")),
            }],
        })
        .push(SyncOp::SyncSkill {
            name: "pdf".into(),
            target: "~/.codex/skills".into(),
            files: pdf_placeholder,
        })
        .push(SyncOp::SyncSkill {
            name: "zenpie-skills".into(),
            target: "~/.codex/skills".into(),
            files: router_files,
        });
    refs.hydrate_plan(&mut sync_plan);

    assert!(matches!(
        sync_plan.operations[1],
        SyncOp::SyncSkillRef { .. }
    ));
    assert!(matches!(
        sync_plan.operations[2],
        SyncOp::SyncSkillRef { .. }
    ));

    let ex = executor(h, &skills_root);
    let preview = ex.preview(&sync_plan, &caps()).expect("preview");

    let cfg_paths: Vec<&str> = preview
        .changes
        .iter()
        .filter(|c| matches!(c.group, ChangeGroup::Config))
        .map(|c| c.path.as_str())
        .collect();
    assert_eq!(
        cfg_paths,
        vec![
            "~/.codex/config.toml",
            "~/.codex/skills/zenpie-skills/SKILL.md"
        ]
    );
    for c in preview
        .changes
        .iter()
        .filter(|c| matches!(c.group, ChangeGroup::Config))
    {
        assert!(
            !c.is_binary
                && (!c.existed_before() || c.before.is_some())
                && (!c.exists_after() || c.after.is_some()),
            "config change must inline before/after"
        );
    }

    let pdf_changes: Vec<&zenpie_agent::FileChange> = preview
        .changes
        .iter()
        .filter(|c| {
            matches!(&c.group, ChangeGroup::Skill { skill, dynamic: false, is_manifest: false, .. } if skill == "pdf")
        })
        .collect();
    assert_eq!(pdf_changes.len(), 3);
    assert!(preview.changes.iter().any(|c| {
        matches!(&c.group, ChangeGroup::Skill { skill, dynamic: false, is_manifest: true, .. } if skill == "pdf")
    }));
    for ch in &pdf_changes {
        assert!(
            ch.before.is_none() && ch.after.is_none(),
            "disk-backed skill must not inline body"
        );
        assert!(ch.source_real.is_some());
        assert!(ch.after_sha256.is_some());
    }
    assert!(pdf_changes.iter().all(|c| c.kind() == ChangeKind::Create));
    let deep_research_files = preview
        .changes
        .iter()
        .filter(|c| {
            matches!(&c.group, ChangeGroup::Skill { skill, dynamic: true, .. } if skill == "deep-research")
        })
        .count();
    assert_eq!(deep_research_files, 1);

    let pdf_md_change = preview
        .changes
        .iter()
        .find(|c| c.path == "~/.codex/skills/pdf/SKILL.md")
        .expect("pdf md change");
    assert_eq!(
        std::fs::read_to_string(pdf_md_change.source_real.as_deref().expect("source_real"))
            .expect("read source"),
        pdf_md_v1
    );

    let pdf_bin_change = preview
        .changes
        .iter()
        .find(|c| c.path == "~/.codex/skills/pdf/assets/logo.bin")
        .expect("pdf bin change");
    assert!(pdf_bin_change.is_binary);
    assert!(pdf_bin_change.before.is_none() && pdf_bin_change.after.is_none());
    assert_eq!(pdf_bin_change.effective_after_bytes(), pdf_bin.len() as u64);

    let snap1 = ex.apply(&preview, &preview.digest).expect("apply v1");
    assert_eq!(read(h, ".codex/skills/pdf/SKILL.md"), pdf_md_v1);
    assert_eq!(
        std::fs::read(h.join(".codex/skills/pdf/assets/logo.bin")).expect("read bin"),
        pdf_bin
    );
    assert_eq!(
        read(
            h,
            ".codex/skills/zenpie-skills/.skills/deep-research/SKILL.md"
        ),
        "# Deep Research\nBody\n"
    );
    assert_eq!(
        read(
            h,
            ".codex/skills/zenpie-skills/.skills/inline-only/SKILL.md"
        ),
        "__zenpie_skill_ref:forged__"
    );
    let snap1_json =
        std::fs::read_to_string(h.join("snapshots").join(&snap1).join("snapshot.json"))
            .expect("read snap1");
    assert!(
        !snap1_json.contains("line of pdf guidance"),
        "v2 snapshot must not inline skill after bodies"
    );

    assert!(
        ex.preview(&sync_plan, &caps())
            .expect("idempotent")
            .is_empty()
    );

    let pdf_md_v2 = "# PDF Skill v2\nUpdated guidance.\n";
    std::fs::write(skills_root.join("pdf/SKILL.md"), pdf_md_v2).expect("write v2");
    let preview2 = ex.preview(&sync_plan, &caps()).expect("preview v2");
    assert_eq!(preview2.changes.len(), 2);
    let upd_change = preview2
        .changes
        .iter()
        .find(|c| c.path == "~/.codex/skills/pdf/SKILL.md")
        .expect("upd change");
    assert_eq!(upd_change.kind(), ChangeKind::Update);
    assert!(matches!(
        &upd_change.group,
        ChangeGroup::Skill {
            skill,
            rel_path,
            dynamic: false,
            is_manifest: false
        } if skill == "pdf" && rel_path == "SKILL.md"
    ));
    assert_eq!(
        std::fs::read_to_string(&upd_change.real).expect("read before"),
        pdf_md_v1
    );
    assert_eq!(
        std::fs::read_to_string(upd_change.source_real.as_deref().expect("source_real"))
            .expect("read after"),
        pdf_md_v2
    );

    let snap2 = ex.apply(&preview2, &preview2.digest).expect("apply v2");
    assert_eq!(read(h, ".codex/skills/pdf/SKILL.md"), pdf_md_v2);
    assert!(
        h.join("snapshots").join(&snap2).join("blobs").is_dir(),
        "overwritten disk-backed skill file should be backed up as content-addressed blob"
    );

    ex.rollback(&snap2).expect("rollback v2");
    assert_eq!(read(h, ".codex/skills/pdf/SKILL.md"), pdf_md_v1);
    ex.rollback(&snap1).expect("rollback v1");
    assert_eq!(read(h, ".codex/config.toml"), TOML);
    assert!(!h.join(".codex/skills").exists());
}

#[test]
fn skill_ref_security_rejects_traversal_symlink_toctou_tampering_and_catches_racy_drift() {
    let home = tempfile::tempdir().expect("home");
    let h = home.path();
    std::fs::create_dir_all(h.join(".codex")).expect("mkdir codex");

    let skills_root = h.join(".zenpie/data/skills");
    std::fs::create_dir_all(skills_root.join("safe-skill")).expect("mkdir safe");
    std::fs::write(skills_root.join("safe-skill/SKILL.md"), "# Safe 1\n").expect("write safe");
    let ex = executor(h, &skills_root);

    for bad_op in [
        SyncOp::SyncSkillRef {
            name: "bad".into(),
            target: "~/.codex/skills".into(),
            source: Some("../outside".into()),
            mounts: BTreeMap::new(),
            files: BTreeMap::new(),
        },
        SyncOp::SyncSkillRef {
            name: "bad".into(),
            target: "~/.codex/skills".into(),
            source: None,
            mounts: BTreeMap::from([("../escape".into(), "safe-skill".into())]),
            files: BTreeMap::new(),
        },
    ] {
        let p = SyncPlan::new("agent-codex").push(bad_op);
        assert!(matches!(ex.preview(&p, &caps()), Err(SyncError::Denied(_))));
    }

    #[cfg(unix)]
    {
        let secret = h.join("secret.txt");
        std::fs::write(&secret, "top-secret").expect("secret");
        std::fs::create_dir_all(skills_root.join("evil-link")).expect("mkdir evil");
        std::os::unix::fs::symlink(&secret, skills_root.join("evil-link/SKILL.md"))
            .expect("symlink");
        let evil_plan = SyncPlan::new("agent-codex").push(SyncOp::SyncSkillRef {
            name: "evil-link".into(),
            target: "~/.codex/skills".into(),
            source: Some("evil-link".into()),
            mounts: BTreeMap::new(),
            files: BTreeMap::new(),
        });
        assert!(matches!(
            ex.preview(&evil_plan, &caps()),
            Err(SyncError::Denied(_))
        ));
    }

    let ok_plan = SyncPlan::new("agent-codex").push(SyncOp::SyncSkillRef {
        name: "safe-skill".into(),
        target: "~/.codex/skills".into(),
        source: Some("safe-skill".into()),
        mounts: BTreeMap::new(),
        files: BTreeMap::new(),
    });
    let preview = ex.preview(&ok_plan, &caps()).expect("preview ok");
    let mut tampered = preview.clone();
    tampered.changes[0].after_sha256 = Some("a".repeat(64));
    assert!(matches!(
        ex.apply(&tampered, &preview.digest),
        Err(SyncError::ConfirmMismatch)
    ));

    std::fs::write(skills_root.join("safe-skill/SKILL.md"), "# Safe X\n").expect("toctou");
    assert!(matches!(
        ex.apply(&preview, &preview.digest),
        Err(SyncError::Stale(_))
    ));
    assert!(!h.join(".codex/skills/safe-skill/SKILL.md").exists());

    std::fs::write(skills_root.join("safe-skill/SKILL.md"), "# Safe 1\n").expect("restore");
    let preview = ex.preview(&ok_plan, &caps()).expect("preview ok 2");
    ex.apply(&preview, &preview.digest).expect("apply ok");
    std::fs::write(h.join(".codex/skills/safe-skill/SKILL.md"), "# Mine 1\n").expect("racy edit");
    assert!(matches!(
        ex.preview(&ok_plan, &caps()),
        Err(SyncError::Drift(_))
    ));

    let legacy_target = h.join(".codex/legacy.txt");
    std::fs::write(&legacy_target, "after-v1").expect("write legacy");
    let legacy_snap_dir = h.join("snapshots/1700000000000-000-agent-codex");
    std::fs::create_dir_all(&legacy_snap_dir).expect("mkdir legacy snap");
    let legacy_json = json!({
        "id": "1700000000000-000-agent-codex",
        "agent": "agent-codex",
        "changes": [{
            "path": "~/.codex/legacy.txt",
            "real": legacy_target,
            "before": "before-v1",
            "after": "after-v1"
        }],
        "created_dirs": []
    });
    std::fs::write(
        legacy_snap_dir.join("snapshot.json"),
        serde_json::to_vec(&legacy_json).expect("ser legacy"),
    )
    .expect("write legacy snap");
    ex.rollback("1700000000000-000-agent-codex")
        .expect("rollback v1 snapshot");
    assert_eq!(read(h, ".codex/legacy.txt"), "before-v1");
}

#[test]
fn benchmark_20_skills_multi_file_large_sync_preview_apply_incremental_and_snapshot_size() {
    let home = tempfile::tempdir().expect("home");
    let h = home.path();
    let skills_root = h.join(".zenpie/data/skills");

    let chunk = "ZenPie skill benchmark payload line 0123456789abcdef\n".repeat(1900);
    let mut plan = SyncPlan::new("agent-codex");
    let mut total_payload_bytes = 0usize;
    for s in 0..20 {
        let name = format!("skill-{s:02}");
        let dir = skills_root.join(&name);
        std::fs::create_dir_all(dir.join("refs")).expect("mkdir skill");
        for f in 0..5 {
            let rel = if f == 0 {
                "SKILL.md".to_string()
            } else {
                format!("refs/doc-{f}.md")
            };
            let body = format!("# {name}/{rel}\n{chunk}");
            total_payload_bytes += body.len();
            std::fs::write(dir.join(&rel), &body).expect("write skill file");
        }
        plan = plan.push(SyncOp::SyncSkillRef {
            name: name.clone(),
            target: "~/.codex/skills".into(),
            source: Some(name),
            mounts: BTreeMap::new(),
            files: BTreeMap::new(),
        });
    }
    assert!(total_payload_bytes > 9 * 1024 * 1024);

    let ex = executor(h, &skills_root);

    let t0 = Instant::now();
    let preview = ex.preview(&plan, &caps()).expect("initial preview");
    let preview_ms = t0.elapsed().as_millis();
    assert_eq!(preview.changes.len(), 20 * 6);
    let skills: std::collections::BTreeSet<&str> = preview
        .changes
        .iter()
        .filter_map(|c| match &c.group {
            ChangeGroup::Skill { skill, .. } => Some(skill.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(skills.len(), 20);

    let preview_json_bytes = serde_json::to_vec(&preview).expect("ser preview").len();
    assert!(
        preview_json_bytes < 128 * 1024,
        "lightweight Preview for ~10 MiB skills should be < 128 KiB, got {preview_json_bytes} B"
    );

    let t1 = Instant::now();
    let snap_id = ex.apply(&preview, &preview.digest).expect("initial apply");
    let apply_ms = t1.elapsed().as_millis();

    let snap_json_bytes =
        std::fs::metadata(h.join("snapshots").join(&snap_id).join("snapshot.json"))
            .expect("snap meta")
            .len();
    assert!(
        snap_json_bytes < 64 * 1024,
        "lightweight v2 snapshot.json for ~10 MiB skills should be < 64 KiB, got {snap_json_bytes} B"
    );

    let t2 = Instant::now();
    let noop = ex.preview(&plan, &caps()).expect("noop preview");
    let noop_ms = t2.elapsed().as_millis();
    assert!(noop.is_empty());

    std::fs::write(
        skills_root.join("skill-07/refs/doc-3.md"),
        "# skill-07/refs/doc-3.md\nupdated single file\n",
    )
    .expect("edit single file");
    let t3 = Instant::now();
    let inc = ex.preview(&plan, &caps()).expect("incremental preview");
    let inc_ms = t3.elapsed().as_millis();
    assert_eq!(inc.changes.len(), 2);
    assert!(
        inc.changes
            .iter()
            .all(|c| matches!(&c.group, ChangeGroup::Skill { skill, .. } if skill == "skill-07"))
    );

    let t4 = Instant::now();
    ex.rollback(&snap_id).expect("rollback 20 skills");
    let rollback_ms = t4.elapsed().as_millis();
    assert!(!h.join(".codex/skills").exists());

    eprintln!(
        "[bench 20 skills / {:.2} MiB] preview={}ms apply={}ms noop_preview={}ms inc_preview={}ms rollback={}ms | preview_json={}B snap_json={}B",
        total_payload_bytes as f64 / (1024.0 * 1024.0),
        preview_ms,
        apply_ms,
        noop_ms,
        inc_ms,
        rollback_ms,
        preview_json_bytes,
        snap_json_bytes,
    );
}
