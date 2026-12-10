//! `SyncExecutor`：Plan-Only 预览、确认落盘、漂移保护与一键回滚（沙箱 `$HOME`，绝不触碰真实用户目录）。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::json;
use zenpie_agent::{DriftPolicy, SKILL_MANIFEST, SyncError, SyncExecutor};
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
    // 预览全程只读
    assert_eq!(read(h, ".codex/config.toml"), TOML);
    assert!(!h.join(".codex/skills").exists());
    assert_eq!(preview.changes.len(), 6, "{:#?}", preview.changes);

    // 错误摘要不落盘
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

    // 同一计划再预览：已是目标状态，无需落盘（幂等）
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

    // 预览之后用户改了文件：拒绝落盘
    let preview = ex.preview(&plan(h), &caps()).expect("preview");
    std::fs::write(h.join(".codex/AGENTS.md"), "改过了\n").expect("edit");
    assert!(matches!(
        ex.apply(&preview, &preview.digest),
        Err(SyncError::Stale(_))
    ));
    std::fs::write(h.join(".codex/AGENTS.md"), AGENTS).expect("restore");

    let preview = ex.preview(&plan(h), &caps()).expect("preview");
    let id = ex.apply(&preview, &preview.digest).expect("apply");

    // 手改受管区块：下一次同步暂停覆盖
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
    // 回滚同样不覆盖手改
    assert!(matches!(ex.rollback(&id), Err(SyncError::Drift(_))));
    std::fs::write(
        h.join(".codex/AGENTS.md"),
        md.replace("我改的", "Use ZenPie MCP."),
    )
    .expect("undo");

    // 手改受管 Skill 文件：暂停覆盖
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

    // 同名目录是用户自己的 Skill（没有受管清单）：绝不覆盖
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
}

#[test]
fn filtered_preview_recomputes_digest_and_applies_cleanly() {
    let home = tempfile::tempdir().expect("home");
    let h = home.path();
    seed(h);
    let ex = executor(h);
    let mut preview = ex.preview(&plan(h), &caps()).expect("preview");
    let original_digest = preview.digest.clone();
    let original_len = preview.changes.len();

    let skip = std::collections::BTreeSet::from(["~/.codex/AGENTS.md".to_string()]);
    preview.filter_out_paths(&skip);

    assert_eq!(preview.changes.len(), original_len - 1);
    assert!(
        !preview
            .changes
            .iter()
            .any(|c| c.path == "~/.codex/AGENTS.md")
    );
    assert_ne!(preview.digest, original_digest);

    // 使用旧摘要必须拒绝，使用重算后的新摘要必须成功落盘且跳过文件原样保留
    assert!(matches!(
        ex.apply(&preview, &original_digest),
        Err(SyncError::ConfirmMismatch)
    ));
    ex.apply(&preview, &preview.digest)
        .expect("filtered preview must apply cleanly");
    assert_eq!(read(h, ".codex/AGENTS.md"), AGENTS, "跳过的文件不得被修改");
    assert!(
        read(h, ".codex/config.toml").contains("url = \"http://127.0.0.1:3625/mcp\""),
        "未跳过的文件应正常写入"
    );
}

#[test]
fn drift_policy_skips_or_overwrites_drifted_markdown_and_skills_with_valid_digest() {
    let home = tempfile::tempdir().expect("home");
    let h = home.path();
    seed(h);
    let ex = executor(h);

    // 首次同步落盘
    let initial = ex.preview(&plan(h), &caps()).expect("initial preview");
    ex.apply(&initial, &initial.digest).expect("initial apply");

    // 模拟用户在磁盘上手改受管 AGENTS.md 区块与受管 Skill 文件
    let drifted_md = read(h, ".codex/AGENTS.md").replace("Use ZenPie MCP.", "User Custom Rule.");
    std::fs::write(h.join(".codex/AGENTS.md"), &drifted_md).expect("write drifted md");
    std::fs::write(h.join(".codex/skills/pdf/SKILL.md"), "# hand edited\n")
        .expect("write drifted skill");

    let mut next_plan = plan(h);
    next_plan.operations[1] = SyncOp::EditManagedMarkdown {
        path: "~/.codex/AGENTS.md".into(),
        body: Some("Updated ZenPie Rule.".into()),
    };

    // 1. 默认严格预览首先在 AGENTS.md 处暂停
    assert!(matches!(
        ex.preview(&next_plan, &caps()),
        Err(SyncError::Drift(p)) if p == "~/.codex/AGENTS.md"
    ));

    // 2. 仅跳过 AGENTS.md 后，再预览应继续暴露受管 Skill 文件的漂移（逐文件决议）
    let skip_md_only = DriftPolicy {
        skip_paths: BTreeSet::from(["~/.codex/AGENTS.md".to_string()]),
        overwrite_paths: BTreeSet::new(),
    };
    assert!(matches!(
        ex.preview_with_policy(&next_plan, &caps(), &skip_md_only),
        Err(SyncError::Drift(p)) if p == "~/.codex/skills/pdf/SKILL.md"
    ));

    // 3. 跳过 AGENTS.md + 显式覆盖受管 Skill 文件：生成准确 digest 并原子落盘
    let skip_md_overwrite_skill = DriftPolicy {
        skip_paths: BTreeSet::from(["~/.codex/AGENTS.md".to_string()]),
        overwrite_paths: BTreeSet::from(["~/.codex/skills/pdf/SKILL.md".to_string()]),
    };
    let preview = ex
        .preview_with_policy(&next_plan, &caps(), &skip_md_overwrite_skill)
        .expect("preview with skip+overwrite");
    assert!(
        !preview
            .changes
            .iter()
            .any(|c| c.path == "~/.codex/AGENTS.md"),
        "跳过的 AGENTS.md 不得进入变更集"
    );
    assert!(
        preview
            .changes
            .iter()
            .any(|c| c.path == "~/.codex/skills/pdf/SKILL.md"),
        "允许覆盖的 SKILL.md 应出现在变更集中"
    );
    ex.apply(&preview, &preview.digest)
        .expect("apply with recomputed digest");
    assert_eq!(
        read(h, ".codex/AGENTS.md"),
        drifted_md,
        "跳过的手改 AGENTS.md 应原样保留"
    );
    assert_eq!(
        read(h, ".codex/skills/pdf/SKILL.md"),
        "# pdf\n",
        "确认覆盖的 SKILL.md 应已更新为受管内容"
    );

    // 4. 再显式覆盖已漂移的 AGENTS.md：重算 sha256 落盘后，严格模式后续预览恢复幂等
    let overwrite_md = DriftPolicy {
        skip_paths: BTreeSet::new(),
        overwrite_paths: BTreeSet::from(["~/.codex/AGENTS.md".to_string()]),
    };
    let md_preview = ex
        .preview_with_policy(&next_plan, &caps(), &overwrite_md)
        .expect("overwrite drifted md");
    assert_eq!(md_preview.changes.len(), 1);
    assert_eq!(md_preview.changes[0].path, "~/.codex/AGENTS.md");
    ex.apply(&md_preview, &md_preview.digest)
        .expect("apply overwritten md");
    assert!(read(h, ".codex/AGENTS.md").contains("Updated ZenPie Rule."));
    assert!(
        ex.preview(&next_plan, &caps())
            .expect("strict preview after overwrite")
            .is_empty()
    );

    // 5. 损坏的 Skill 清单在 overwrite_paths 授权下可干净重建
    let manifest_virt = format!("~/.codex/skills/pdf/{SKILL_MANIFEST}");
    std::fs::write(h.join(".codex/skills/pdf").join(SKILL_MANIFEST), "{corrupt")
        .expect("corrupt manifest");
    assert!(matches!(
        ex.preview(&next_plan, &caps()),
        Err(SyncError::Drift(p)) if p == manifest_virt
    ));
    let overwrite_manifest = DriftPolicy {
        skip_paths: BTreeSet::new(),
        overwrite_paths: BTreeSet::from([manifest_virt.clone()]),
    };
    let repaired = ex
        .preview_with_policy(&next_plan, &caps(), &overwrite_manifest)
        .expect("repair corrupt manifest");
    ex.apply(&repaired, &repaired.digest)
        .expect("apply repaired manifest");
    assert!(
        ex.preview(&next_plan, &caps())
            .expect("strict preview after manifest repair")
            .is_empty()
    );
}
