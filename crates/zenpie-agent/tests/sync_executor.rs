#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::json;
use zenpie_agent::{SKILL_MANIFEST, SyncError, SyncExecutor};
use zenpie_decl::{KeyEdit, StructuredFormat, SyncOp, SyncPlan};
use zenpie_host::Capabilities;
use zenpie_host::wasm::FsLocalProbe;

fn caps() -> Capabilities {
    Capabilities {
        agent_paths: vec![
            "~/.codex/config.toml".into(),
            "~/.codex/AGENTS.md".into(),
            "~/.codex/skills/**".into(),
            "$CONFIG_DIR/zed/settings.json".into(),
        ],
        ..Capabilities::default()
    }
}

fn executor(home: &Path) -> SyncExecutor {
    SyncExecutor::new(FsLocalProbe::new(home), home.join("snapshots"))
}

fn plan(home: &Path) -> SyncPlan {
    let _ = home;
    let mut files = BTreeMap::new();
    files.insert("SKILL.md".to_string(), "# pdf\n".to_string());
    files.insert("scripts/run.sh".to_string(), "echo hi\n".to_string());
    SyncPlan::new("agent-codex")
        .push(SyncOp::EditStructured {
            path: "~/.codex/config.toml".into(),
            format: StructuredFormat::Toml,
            edits: vec![KeyEdit {
                keys: vec!["mcp_servers".into(), "zenpie".into(), "url".into()],
                value: Some(json!("http://127.0.0.1:3625/mcp")),
            }],
        })
        .push(SyncOp::EditManagedMarkdown {
            path: "~/.codex/AGENTS.md".into(),
            body: Some("Use ZenPie MCP.".into()),
        })
        .push(SyncOp::SyncSkill {
            name: "pdf".into(),
            target: "~/.codex/skills".into(),
            files,
        })
        .push(SyncOp::EditStructured {
            path: "$CONFIG_DIR/zed/settings.json".into(),
            format: StructuredFormat::Jsonc,
            edits: vec![KeyEdit {
                keys: vec!["context_servers".into(), "zenpie".into()],
                value: Some(json!({"url": "http://127.0.0.1:3625/mcp"})),
            }],
        })
}

const TOML: &str = "# 我的 Codex 配置\r\nmodel = \"gpt\"  # 别动\r\n";
const AGENTS: &str = "# 手写规则\n\n- 保持简洁\n";
const ZED: &str = "{\n  // 主题\n  \"theme\": \"One Dark\",\n}\n";

fn seed(home: &Path) {
    std::fs::create_dir_all(home.join(".codex")).expect("mkdir");
    std::fs::create_dir_all(home.join(".config/zed")).expect("mkdir");
    std::fs::write(home.join(".codex/config.toml"), TOML).expect("toml");
    std::fs::write(home.join(".codex/AGENTS.md"), AGENTS).expect("md");
    std::fs::write(home.join(".config/zed/settings.json"), ZED).expect("json");
}

fn read(home: &Path, rel: &str) -> String {
    std::fs::read_to_string(home.join(rel)).expect(rel)
}

#[test]
fn preview_apply_and_byte_exact_rollback() {
    let home = tempfile::tempdir().expect("home");
    let h = home.path();
    seed(h);
    let ex = executor(h);
    let preview = ex.preview(&plan(h), &caps()).expect("preview");
    assert_eq!(read(h, ".codex/config.toml"), TOML);
    assert!(!h.join(".codex/skills").exists());
    assert_eq!(preview.changes.len(), 6, "{:#?}", preview.changes);

    assert!(matches!(
        ex.apply(&preview, &"0".repeat(64)),
        Err(SyncError::ConfirmMismatch)
    ));
    assert_eq!(read(h, ".codex/config.toml"), TOML);

    let id = ex.apply(&preview, &preview.digest).expect("apply");
    let toml = read(h, ".codex/config.toml");
    assert!(toml.starts_with(TOML), "保留注释与 CRLF：{toml:?}");
    assert!(toml.contains("url = \"http://127.0.0.1:3625/mcp\""));
    let md = read(h, ".codex/AGENTS.md");
    assert!(md.starts_with(AGENTS) && md.contains("Use ZenPie MCP."));
    assert!(md.contains("owner=\"agent-codex\""));
    assert!(read(h, ".config/zed/settings.json").contains("// 主题"));
    assert_eq!(read(h, ".codex/skills/pdf/scripts/run.sh"), "echo hi\n");
    assert!(h.join(".codex/skills/pdf").join(SKILL_MANIFEST).is_file());

    assert!(ex.preview(&plan(h), &caps()).expect("again").is_empty());

    assert_eq!(ex.snapshots(), vec![id.clone()]);
    ex.rollback(&id).expect("rollback");
    assert_eq!(read(h, ".codex/config.toml"), TOML);
    assert_eq!(read(h, ".codex/AGENTS.md"), AGENTS);
    assert_eq!(read(h, ".config/zed/settings.json"), ZED);
    assert!(
        !h.join(".codex/skills").exists(),
        "回滚删除当时新建的空目录"
    );
    assert!(ex.snapshots().is_empty());
}

#[test]
fn stale_files_and_manual_edits_pause_overwrite() {
    let home = tempfile::tempdir().expect("home");
    let h = home.path();
    seed(h);
    let ex = executor(h);

    let preview = ex.preview(&plan(h), &caps()).expect("preview");
    std::fs::write(h.join(".codex/AGENTS.md"), "改过了\n").expect("edit");
    assert!(matches!(
        ex.apply(&preview, &preview.digest),
        Err(SyncError::Stale(_))
    ));
    std::fs::write(h.join(".codex/AGENTS.md"), AGENTS).expect("restore");

    let preview = ex.preview(&plan(h), &caps()).expect("preview");
    let id = ex.apply(&preview, &preview.digest).expect("apply");

    let md = read(h, ".codex/AGENTS.md").replace("Use ZenPie MCP.", "我改的");
    std::fs::write(h.join(".codex/AGENTS.md"), &md).expect("drift");
    let mut changed = plan(h);
    changed.operations[1] = SyncOp::EditManagedMarkdown {
        path: "~/.codex/AGENTS.md".into(),
        body: Some("new rules".into()),
    };
    assert!(matches!(
        ex.preview(&changed, &caps()),
        Err(SyncError::Drift(p)) if p == "~/.codex/AGENTS.md"
    ));
    assert!(matches!(ex.rollback(&id), Err(SyncError::Drift(_))));
    std::fs::write(
        h.join(".codex/AGENTS.md"),
        md.replace("我改的", "Use ZenPie MCP."),
    )
    .expect("undo");

    std::fs::write(h.join(".codex/skills/pdf/SKILL.md"), "# mine\n").expect("drift");
    assert!(matches!(
        ex.preview(&plan(h), &caps()),
        Err(SyncError::Drift(_))
    ));
}

#[test]
fn foreign_skill_dirs_and_whitelist_violations_are_refused() {
    let home = tempfile::tempdir().expect("home");
    let h = home.path();
    seed(h);
    let ex = executor(h);

    std::fs::create_dir_all(h.join(".codex/skills/pdf")).expect("mkdir");
    std::fs::write(h.join(".codex/skills/pdf/SKILL.md"), "# user\n").expect("user skill");
    assert!(matches!(
        ex.preview(&plan(h), &caps()),
        Err(SyncError::Drift(_))
    ));

    for op in [
        SyncOp::ManageOwnedFile {
            path: "~/.ssh/authorized_keys".into(),
            content: Some("x".into()),
        },
        SyncOp::ManageOwnedFile {
            path: "~/.codex/../.ssh/config".into(),
            content: Some("x".into()),
        },
        SyncOp::SyncSkill {
            name: "../escape".into(),
            target: "~/.codex/skills".into(),
            files: BTreeMap::new(),
        },
    ] {
        let p = SyncPlan::new("agent-codex").push(op);
        assert!(
            matches!(ex.preview(&p, &caps()), Err(SyncError::Denied(_))),
            "{p:?}"
        );
    }
    let mut files = BTreeMap::new();
    files.insert("../../x".to_string(), "x".to_string());
    let p = SyncPlan::new("agent-codex").push(SyncOp::SyncSkill {
        name: "ok".into(),
        target: "~/.codex/skills".into(),
        files,
    });
    assert!(matches!(ex.preview(&p, &caps()), Err(SyncError::Denied(_))));
    assert!(!h.join(".ssh").exists());
}

#[test]
fn unsync_removes_only_owned_content() {
    let home = tempfile::tempdir().expect("home");
    let h = home.path();
    seed(h);
    let ex = executor(h);
    let preview = ex.preview(&plan(h), &caps()).expect("preview");
    ex.apply(&preview, &preview.digest).expect("apply");

    let unsync = SyncPlan::new("agent-codex")
        .push(SyncOp::EditManagedMarkdown {
            path: "~/.codex/AGENTS.md".into(),
            body: None,
        })
        .push(SyncOp::SyncSkill {
            name: "pdf".into(),
            target: "~/.codex/skills".into(),
            files: BTreeMap::new(),
        });
    let preview = ex.preview(&unsync, &caps()).expect("unsync preview");
    ex.apply(&preview, &preview.digest).expect("unsync");
    assert_eq!(read(h, ".codex/AGENTS.md"), AGENTS, "只移除本插件的区块");
    assert!(!h.join(".codex/skills/pdf/SKILL.md").exists());
    assert!(!h.join(".codex/skills/pdf").join(SKILL_MANIFEST).exists());
    assert!(
        !h.join(".codex/skills/pdf").exists(),
        "移除受管技能后应回收其空目录与空子目录"
    );
    assert!(
        h.join(".codex/skills").is_dir(),
        "绝不能误删上层 skills 根目录"
    );
}

#[test]
fn yaml_preview_apply_idempotent_and_unsync() {
    let home = tempfile::tempdir().expect("home");
    let h = home.path();
    let agent_dir = h.join(".acme/agent");
    std::fs::create_dir_all(&agent_dir).expect("mkdir agent");
    let orig_cfg = "# Agent 配置\nmodelRoles:\n  smol: openai/gpt-4o-mini\n";
    std::fs::write(agent_dir.join("config.yml"), orig_cfg).expect("seed config.yml");

    let agent_caps = Capabilities {
        agent_paths: vec![
            "~/.acme/agent/models.yml".into(),
            "~/.acme/agent/config.yml".into(),
        ],
        ..Capabilities::default()
    };
    let ex = executor(h);
    let sync = SyncPlan::new("agent-acme")
        .push(SyncOp::EditStructured {
            path: "~/.acme/agent/models.yml".into(),
            format: StructuredFormat::Yaml,
            edits: vec![KeyEdit {
                keys: vec!["providers".into(), "zenpie".into()],
                value: Some(json!({
                    "baseUrl": "http://127.0.0.1:3625/v1",
                    "api": "openai-completions",
                    "auth": "none",
                    "models": [{"id": "claude-sonnet-4", "input": ["text", "image"]}],
                })),
            }],
        })
        .push(SyncOp::EditStructured {
            path: "~/.acme/agent/config.yml".into(),
            format: StructuredFormat::Yaml,
            edits: vec![KeyEdit {
                keys: vec!["modelRoles".into(), "default".into()],
                value: Some(json!("zenpie/claude-sonnet-4")),
            }],
        });

    let preview = ex.preview(&sync, &agent_caps).expect("yaml preview");
    assert_eq!(preview.changes.len(), 2);
    let snap = ex.apply(&preview, &preview.digest).expect("yaml apply");

    let models_yml = read(h, ".acme/agent/models.yml");
    assert!(models_yml.contains("providers:\n  zenpie:\n"));
    assert!(models_yml.contains("baseUrl: http://127.0.0.1:3625/v1"));
    let cfg_yml = read(h, ".acme/agent/config.yml");
    assert!(cfg_yml.starts_with(orig_cfg));
    assert!(cfg_yml.contains("default: zenpie/claude-sonnet-4"));

    assert!(
        ex.preview(&sync, &agent_caps)
            .expect("idempotent")
            .is_empty()
    );

    let unsync = SyncPlan::new("agent-acme")
        .push(SyncOp::EditStructured {
            path: "~/.acme/agent/models.yml".into(),
            format: StructuredFormat::Yaml,
            edits: vec![KeyEdit {
                keys: vec!["providers".into(), "zenpie".into()],
                value: None,
            }],
        })
        .push(SyncOp::EditStructured {
            path: "~/.acme/agent/config.yml".into(),
            format: StructuredFormat::Yaml,
            edits: vec![KeyEdit {
                keys: vec!["modelRoles".into(), "default".into()],
                value: None,
            }],
        });
    let up = ex.preview(&unsync, &agent_caps).expect("unsync preview");
    let up_snap = ex.apply(&up, &up.digest).expect("unsync apply");
    assert_eq!(read(h, ".acme/agent/config.yml"), orig_cfg);
    assert_eq!(read(h, ".acme/agent/models.yml"), "providers: {}\n");

    ex.rollback(&up_snap).expect("rollback unsync");
    ex.rollback(&snap).expect("rollback sync");
    assert_eq!(read(h, ".acme/agent/config.yml"), orig_cfg);
    assert!(!agent_dir.join("models.yml").exists());
}

#[test]
fn yaml_parse_or_edit_errors_never_corrupt_original_files() {
    let home = tempfile::tempdir().expect("home");
    let h = home.path();
    let agent_dir = h.join(".acme");
    std::fs::create_dir_all(&agent_dir).expect("mkdir");

    let valid_orig = "theme: light\n";
    let broken_orig = "\u{feff}providers: { a: 1, a: 2 }\r\n";
    std::fs::write(agent_dir.join("good.yml"), valid_orig).expect("seed good");
    std::fs::write(agent_dir.join("bad.yml"), broken_orig).expect("seed bad");

    let caps = Capabilities {
        agent_paths: vec!["~/.acme/good.yml".into(), "~/.acme/bad.yml".into()],
        ..Capabilities::default()
    };
    let ex = executor(h);
    let plan = SyncPlan::new("agent-acme")
        .push(SyncOp::EditStructured {
            path: "~/.acme/good.yml".into(),
            format: StructuredFormat::Yaml,
            edits: vec![KeyEdit {
                keys: vec!["theme".into()],
                value: Some(json!("dark")),
            }],
        })
        .push(SyncOp::EditStructured {
            path: "~/.acme/bad.yml".into(),
            format: StructuredFormat::Yaml,
            edits: vec![KeyEdit {
                keys: vec!["providers".into(), "zenpie".into()],
                value: Some(json!({"api": "openai"})),
            }],
        });

    assert!(matches!(
        ex.preview(&plan, &caps),
        Err(SyncError::Edit { ref path, .. }) if path == "~/.acme/bad.yml"
    ));
    assert_eq!(read(h, ".acme/good.yml"), valid_orig);
    assert_eq!(read(h, ".acme/bad.yml"), broken_orig);
}

#[test]
fn removing_progressive_router_prunes_nested_dirs_supports_rollback_and_empty_skeleton_resync() {
    let home = tempfile::tempdir().expect("home");
    let h = home.path();
    let pi_caps = Capabilities {
        agent_paths: vec![
            "~/.pi/agent/skills/**".into(),
            "~/.pi/agent/AGENTS.md".into(),
        ],
        ..Capabilities::default()
    };
    let ex = executor(h);

    let mut initial_files = BTreeMap::new();
    initial_files.insert("SKILL.md".to_string(), "# ZenPie Dynamic Skills\n".into());
    initial_files.insert(
        ".skills/codebase-maintenance/SKILL.md".to_string(),
        "# maintenance\n".into(),
    );
    initial_files.insert(
        ".skills/deep-research/refs/guide.md".to_string(),
        "# guide\n".into(),
    );
    let sync_dynamic = SyncPlan::new("agent-pi").push(SyncOp::SyncSkill {
        name: "zenpie-skills".into(),
        target: "~/.pi/agent/skills".into(),
        files: initial_files,
    });
    let p1 = ex
        .preview(&sync_dynamic, &pi_caps)
        .expect("preview dynamic");
    ex.apply(&p1, &p1.digest).expect("apply dynamic");
    assert!(
        h.join(".pi/agent/skills/zenpie-skills/.skills/deep-research/refs/guide.md")
            .is_file()
    );

    let mut partial_files = BTreeMap::new();
    partial_files.insert("SKILL.md".to_string(), "# ZenPie Dynamic Skills\n".into());
    partial_files.insert(
        ".skills/deep-research/refs/guide.md".to_string(),
        "# guide\n".into(),
    );
    let shrink = SyncPlan::new("agent-pi").push(SyncOp::SyncSkill {
        name: "zenpie-skills".into(),
        target: "~/.pi/agent/skills".into(),
        files: partial_files,
    });
    let p_shrink = ex.preview(&shrink, &pi_caps).expect("preview shrink");
    ex.apply(&p_shrink, &p_shrink.digest).expect("apply shrink");
    assert!(
        !h.join(".pi/agent/skills/zenpie-skills/.skills/codebase-maintenance")
            .exists(),
        "已移出的嵌套按需技能空子目录应一并清理"
    );
    assert!(
        h.join(".pi/agent/skills/zenpie-skills/.skills/deep-research/refs/guide.md")
            .is_file()
    );

    let mut static_files = BTreeMap::new();
    static_files.insert("SKILL.md".to_string(), "# deep-research\n".into());
    let switch_to_static = SyncPlan::new("agent-pi")
        .push(SyncOp::SyncSkill {
            name: "deep-research".into(),
            target: "~/.pi/agent/skills".into(),
            files: static_files,
        })
        .push(SyncOp::SyncSkill {
            name: "zenpie-skills".into(),
            target: "~/.pi/agent/skills".into(),
            files: BTreeMap::new(),
        });
    let p2 = ex
        .preview(&switch_to_static, &pi_caps)
        .expect("preview switch to static");
    let snap_switch = ex.apply(&p2, &p2.digest).expect("apply switch to static");
    assert!(h.join(".pi/agent/skills/deep-research/SKILL.md").is_file());
    assert!(
        !h.join(".pi/agent/skills/zenpie-skills").exists(),
        "切回常驻后 zenpie-skills 及其 .skills 空子目录必须彻底删除"
    );
    assert!(h.join(".pi/agent/skills").is_dir());

    ex.rollback(&snap_switch).expect("rollback switch");
    assert!(!h.join(".pi/agent/skills/deep-research").exists());
    assert_eq!(
        read(
            h,
            ".pi/agent/skills/zenpie-skills/.skills/deep-research/refs/guide.md"
        ),
        "# guide\n"
    );
    assert!(
        h.join(".pi/agent/skills/zenpie-skills")
            .join(SKILL_MANIFEST)
            .is_file()
    );

    std::fs::write(
        h.join(".pi/agent/skills/zenpie-skills/user-note.txt"),
        "keep me\n",
    )
    .expect("write user note");
    let remove_only = SyncPlan::new("agent-pi").push(SyncOp::SyncSkill {
        name: "zenpie-skills".into(),
        target: "~/.pi/agent/skills".into(),
        files: BTreeMap::new(),
    });
    let p3 = ex.preview(&remove_only, &pi_caps).expect("preview remove");
    ex.apply(&p3, &p3.digest).expect("apply remove");
    assert!(
        !h.join(".pi/agent/skills/zenpie-skills/.skills").exists(),
        "空 .skills 子目录应被清理"
    );
    assert_eq!(
        read(h, ".pi/agent/skills/zenpie-skills/user-note.txt"),
        "keep me\n"
    );
    std::fs::remove_file(h.join(".pi/agent/skills/zenpie-skills/user-note.txt"))
        .expect("clean user note");

    std::fs::create_dir_all(h.join(".pi/agent/skills/zenpie-skills/.skills/legacy-one/nested"))
        .expect("seed empty skeleton");
    let p4 = ex
        .preview(&sync_dynamic, &pi_caps)
        .expect("resync over empty skeleton must not drift");
    ex.apply(&p4, &p4.digest).expect("apply over skeleton");
    assert!(h.join(".pi/agent/skills/zenpie-skills/SKILL.md").is_file());

    std::fs::create_dir_all(h.join(".pi/agent/skills/old-priv/scripts")).expect("mkdir old-priv");
    std::fs::write(
        h.join(".pi/agent/skills/old-priv/scripts/run.sh"),
        "echo hi\n",
    )
    .expect("write old-priv script");
    let md_plan = SyncPlan::new("agent-pi").push(SyncOp::EditManagedMarkdown {
        path: "~/.pi/agent/AGENTS.md".into(),
        body: Some("rules".into()),
    });
    let p_md = ex.preview(&md_plan, &pi_caps).expect("preview md");
    ex.apply(&p_md, &p_md.digest).expect("apply md");

    let prune_plan = SyncPlan::new("agent-pi")
        .push(SyncOp::ManageOwnedFile {
            path: "~/.pi/agent/skills/old-priv/scripts/run.sh".into(),
            content: None,
        })
        .push(SyncOp::EditManagedMarkdown {
            path: "~/.pi/agent/AGENTS.md".into(),
            body: None,
        });
    let p_prune = ex.preview(&prune_plan, &pi_caps).expect("preview prune");
    ex.apply(&p_prune, &p_prune.digest).expect("apply prune");
    assert!(!h.join(".pi/agent/skills/old-priv").exists());
    assert!(h.join(".pi/agent/skills").is_dir());
    assert!(h.join(".pi/agent").is_dir());
    assert!(!h.join(".pi/agent/AGENTS.md").exists());
}

#[derive(Debug, Default)]
struct FakeKeychain {
    fail: bool,
    calls: std::sync::Mutex<Vec<zenpie_agent::KeychainChange>>,
}

impl zenpie_agent::KeychainStore for FakeKeychain {
    fn apply(&self, change: &zenpie_agent::KeychainChange) -> Result<(), String> {
        if self.fail {
            return Err("locked".into());
        }
        self.calls.lock().expect("calls").push(change.clone());
        Ok(())
    }
}

fn zed_plan(service: &str, key: &str) -> SyncPlan {
    SyncPlan::new("agent-zed")
        .push(SyncOp::EditStructured {
            path: "$CONFIG_DIR/zed/settings.json".into(),
            format: StructuredFormat::Jsonc,
            edits: vec![KeyEdit {
                keys: vec![
                    "language_models".into(),
                    "openai_compatible".into(),
                    "ZenPie".into(),
                ],
                value: Some(json!({"api_url": service})),
            }],
        })
        .push(SyncOp::Keychain {
            service: service.into(),
            account: "Bearer".into(),
            env_key: None,
            value: Some(key.into()),
            trusted_apps: vec!["dev.zed.Zed".into()],
        })
}

#[test]
fn keychain_ops_are_previewed_digested_applied_before_files_and_deduplicated() {
    use std::sync::Arc;
    use zenpie_agent::KeychainRecord;

    const URL: &str = "http://127.0.0.1:3625/v1";
    const GW: Option<&str> = Some("http://127.0.0.1:3625");
    let home = tempfile::tempdir().expect("home");
    let settings = home.path().join(".config/zed/settings.json");

    let plain = executor(home.path());
    let p = plain
        .preview(&zed_plan(URL, "zpk_1"), &caps())
        .expect("preview");
    assert!(p.keychain.is_empty());

    let err = plain
        .preview(&zed_plan("zed:url=x", "zpk_1"), &caps())
        .expect_err("malformed service");
    assert!(matches!(err, SyncError::Denied(_)), "{err:?}");

    let failing = executor(home.path()).with_keychain(Some(Arc::new(FakeKeychain {
        fail: true,
        ..FakeKeychain::default()
    })));
    let p = failing
        .preview(&zed_plan(URL, "zpk_1"), &caps())
        .expect("preview");
    assert!(failing.apply(&p, &p.digest).is_err());
    assert!(!settings.exists());

    let fake = Arc::new(FakeKeychain::default());
    let exec = executor(home.path()).with_keychain(Some(fake.clone()));
    let mut p = exec
        .preview(&zed_plan(URL, "zpk_1"), &caps())
        .expect("preview");
    exec.reconcile_keychain(&mut p, &[], GW, false);
    assert_eq!(p.keychain.len(), 1);

    let mut foreign = exec
        .preview(&zed_plan("https://github.com", "zpk_1"), &caps())
        .expect("preview");
    exec.reconcile_keychain(&mut foreign, &[], GW, false);
    assert!(foreign.keychain.is_empty());
    assert!(!foreign.changes.is_empty());

    let mut tampered = p.clone();
    tampered.keychain[0].value = Some("zpk_evil".into());
    assert!(matches!(
        exec.apply(&tampered, &p.digest),
        Err(SyncError::ConfirmMismatch)
    ));
    assert!(fake.calls.lock().expect("calls").is_empty());

    exec.apply(&p, &p.digest).expect("apply");
    assert_eq!(
        fake.calls.lock().expect("calls").as_slice(),
        p.keychain.as_slice()
    );
    assert!(read(home.path(), ".config/zed/settings.json").contains(URL));

    let records: Vec<KeychainRecord> = p
        .keychain
        .iter()
        .filter_map(KeychainRecord::written)
        .collect();
    let mut again = exec
        .preview(&zed_plan(URL, "zpk_1"), &caps())
        .expect("preview");
    exec.reconcile_keychain(&mut again, &records, GW, false);
    assert!(again.is_empty(), "{again:?}");

    let mut rotated = exec
        .preview(&zed_plan(URL, "zpk_2"), &caps())
        .expect("preview");
    exec.reconcile_keychain(&mut rotated, &records, GW, false);
    assert!(rotated.changes.is_empty());
    assert_eq!(rotated.keychain[0].value.as_deref(), Some("zpk_2"));

    let mut unsync = exec
        .preview(&SyncPlan::new("agent-zed"), &caps())
        .expect("preview");
    exec.reconcile_keychain(&mut unsync, &records, None, true);
    assert_eq!(unsync.keychain.len(), 1);
    assert_eq!(unsync.keychain[0].value, None);
    exec.apply(&unsync, &unsync.digest).expect("apply unsync");
    assert_eq!(
        fake.calls
            .lock()
            .expect("calls")
            .last()
            .and_then(|c| c.value.clone()),
        None
    );

    let calls = fake.calls.lock().expect("calls").len();
    let mut auto = exec
        .preview(&zed_plan("http://127.0.0.1:3625/v2", "zpk_3"), &caps())
        .expect("preview");
    exec.reconcile_keychain(&mut auto, &[], GW, false);
    assert_eq!(auto.keychain.len(), 1);
    let auto = auto.without_keychain();
    assert!(auto.keychain.is_empty() && !auto.changes.is_empty());
    exec.apply(&auto, &auto.digest).expect("apply files only");
    assert_eq!(fake.calls.lock().expect("calls").len(), calls);
}
