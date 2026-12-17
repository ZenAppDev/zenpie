use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value, json};
use zenpie_agent::{ChangeGroup, FileChange, LocalHost};
use zenpie_decl::{SyncOp, SyncPlan};

use super::plan::{
    DYNAMIC_SKILLS_ROUTER_NAME, SharedSkillsCatalog, collect_managed_skill_keep_names,
    resolve_skills_from_index_pure,
};
use super::{AgentSyncInputSpec, AgentSyncPolicy, build_agent_sync_input_for};

/// Minimal simulation of unmodified 1.0 `zenpie_plugins_kit::agent::plan` skill planning:
/// strictly validates non-empty string `files` maps, copies static `files` verbatim, and
/// synthesizes `zenpie-skills/SKILL.md` + `.skills/<name>/<rel>` entries for `dynamic_skills`.
fn simulate_v1_agent_plan_sync(plugin_id: &str, skills_target: &str, input: &Value) -> SyncPlan {
    let mut plan = SyncPlan::new(plugin_id);
    if let Some(arr) = input.get("skills").and_then(Value::as_array) {
        for s in arr {
            let name = s
                .get("name")
                .and_then(Value::as_str)
                .expect("skills[].name");
            let obj = s
                .get("files")
                .and_then(Value::as_object)
                .filter(|m| !m.is_empty() && m.values().all(Value::is_string))
                .expect("1.0 agent plugin strictly requires non-empty string files map");
            let files: BTreeMap<String, String> = obj
                .iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                .collect();
            plan = plan.push(SyncOp::SyncSkill {
                name: name.to_string(),
                target: skills_target.to_string(),
                files,
            });
        }
    }
    if let Some(dyn_arr) = input.get("dynamic_skills").and_then(Value::as_array)
        && !dyn_arr.is_empty()
    {
        let mut router_md = String::from(
            "---\nname: zenpie-skills\ndescription: \"On-demand ZenPie skills\"\n---\n\n",
        );
        let mut router_files = BTreeMap::new();
        for s in dyn_arr {
            let name = s
                .get("name")
                .and_then(Value::as_str)
                .expect("dynamic_skills[].name");
            let desc = s
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("On-demand skill.");
            if let Some(obj) = s.get("files").and_then(Value::as_object) {
                assert!(
                    !obj.is_empty() && obj.values().all(Value::is_string),
                    "1.0 agent plugin requires non-empty string map when dynamic files present"
                );
                let entry_rel = if obj.contains_key("SKILL.md") {
                    format!(".skills/{name}/SKILL.md")
                } else {
                    let first = obj.keys().next().expect("non-empty files");
                    format!(".skills/{name}/{first}")
                };
                router_md.push_str(&format!(
                    "- **{name}**: {desc}\n  - Path: `{skills_target}/{DYNAMIC_SKILLS_ROUTER_NAME}/{entry_rel}`\n"
                ));
                for (rel, val) in obj {
                    router_files.insert(
                        format!(".skills/{name}/{rel}"),
                        val.as_str().unwrap_or_default().to_string(),
                    );
                }
            }
        }
        router_files.insert("SKILL.md".to_string(), router_md);
        plan = plan.push(SyncOp::SyncSkill {
            name: DYNAMIC_SKILLS_ROUTER_NAME.to_string(),
            target: skills_target.to_string(),
            files: router_files,
        });
    }
    plan
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("mkdir parent");
    }
    std::fs::write(path, bytes).expect("write file");
}

#[test]
fn large_multi_skill_sync_uses_tiny_ref_json_and_reuses_catalog_across_agents() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let skills_root = data_dir.join("skills");
    std::fs::create_dir_all(&skills_root).expect("mkdir skills_root");

    // Create 12 static skills + 8 dynamic skills (~8 MiB total across multi-file trees + binary asset).
    let big_chunk = "ZenPie reference-based skill sync payload line.\n".repeat(4000); // ~192 KiB
    let mut skill_items = Vec::new();
    let mut assignments = Vec::new();

    for i in 0..12 {
        let id = format!("static-skill-{i:02}");
        let dir = skills_root.join(&id);
        write_file(
            &dir.join("SKILL.md"),
            format!("---\nname: {id}\ndescription: \"Static skill {i}\"\n---\n{big_chunk}")
                .as_bytes(),
        );
        write_file(
            &dir.join("refs/guide.md"),
            format!("# Guide {i}\n{big_chunk}").as_bytes(),
        );
        if i == 0 {
            write_file(
                &dir.join("assets/icon.bin"),
                &[0x89, 0x50, 0x4E, 0x47, 0x00, 0xFF],
            );
        }
        skill_items.push(json!({
            "id": id,
            "name": format!("Static {i}"),
            "summary": format!("Static skill {i}"),
            "origin": "remote",
            "path": id,
        }));
        if i >= 10 {
            // Restrict last 2 static skills only to `agent-a`.
            assignments.push(json!({
                "id": format!("static-skill-{i:02}"),
                "targets": {"mode": "specific", "agents": ["agent-a"]},
                "load_mode": "static",
            }));
        }
    }

    for i in 0..8 {
        let id = format!("dyn-skill-{i:02}");
        let rel_path = format!("local/{id}");
        let dir = skills_root.join(&rel_path);
        // Leave `summary` empty on dyn-skill-00 to exercise head-only frontmatter description extraction.
        write_file(
            &dir.join("SKILL.md"),
            format!(
                "---\nname: {id}\ndescription: \"Dynamic frontmatter summary {i}\"\n---\n{big_chunk}"
            )
            .as_bytes(),
        );
        write_file(
            &dir.join("scripts/check.sh"),
            format!("#!/bin/sh\necho {i}\n").as_bytes(),
        );
        skill_items.push(json!({
            "id": id,
            "name": format!("Dynamic {i}"),
            "summary": if i == 0 { "" } else { "Dynamic summary" },
            "origin": "local",
            "path": rel_path,
        }));
        assignments.push(json!({
            "id": id,
            "targets": if i == 7 {
                json!({"mode": "specific", "agents": ["agent-b"]})
            } else {
                json!({"mode": "global"})
            },
            "load_mode": "dynamic",
        }));
    }

    let settings = json!({
        "skills": skill_items,
        "assignments": assignments,
    });

    // Load SharedSkillsCatalog ONCE and reuse across both agents (zero Wasm list-index calls).
    let catalog = SharedSkillsCatalog::from_settings(&settings, &skills_root);
    assert!(catalog.is_fast_path());

    let resolved_a = catalog
        .resolve_fast_path_for_agent("agent-a")
        .expect("resolve agent-a");
    let resolved_b = catalog
        .resolve_fast_path_for_agent("agent-b")
        .expect("resolve agent-b");

    // Visibility matches assignments:
    // agent-a sees all 12 static skills + 7 dynamic skills (excluding dyn-skill-07).
    assert_eq!(resolved_a.skills.len(), 12);
    assert_eq!(resolved_a.dynamic_skills.len(), 7);
    // agent-b sees 10 global static skills + 8 dynamic skills (including dyn-skill-07).
    assert_eq!(resolved_b.skills.len(), 10);
    assert_eq!(resolved_b.dynamic_skills.len(), 8);
    // dyn-skill-00 had empty summary -> extracted frontmatter from SKILL.md head without reading full body!
    assert_eq!(
        resolved_a.dynamic_skills[0]["description"],
        "Dynamic frontmatter summary 0"
    );

    let policy = AgentSyncPolicy::default();
    let input_a = build_agent_sync_input_for(AgentSyncInputSpec {
        base_url: "http://127.0.0.1:3625",
        api_key: Some("zpk_test"),
        models: &["demo/model".into()],
        model_details: &[],
        reasoning_effort: None,
        mcp_description: None,
        rules: None,
        skills: &resolved_a.skills,
        dynamic_skills: &resolved_a.dynamic_skills,
        remove_skills: &[],
        prune_files: &[],
        policy: &policy,
    });
    let input_b = build_agent_sync_input_for(AgentSyncInputSpec {
        base_url: "http://127.0.0.1:3625",
        api_key: Some("zpk_test"),
        models: &["demo/model".into()],
        model_details: &[],
        reasoning_effort: None,
        mcp_description: None,
        rules: None,
        skills: &resolved_b.skills,
        dynamic_skills: &resolved_b.dynamic_skills,
        remove_skills: &[],
        prune_files: &[],
        policy: &policy,
    });

    // Verify serialized plan-sync JSON stays tiny (< 16 KiB vs ~8 MiB on disk!).
    let serialized_a = serde_json::to_vec(&input_a).expect("serialize input_a");
    let serialized_b = serde_json::to_vec(&input_b).expect("serialize input_b");
    assert!(
        serialized_a.len() < 16 * 1024,
        "plan-sync JSON should carry tiny ref tokens, got {} bytes",
        serialized_a.len()
    );
    assert!(
        serialized_b.len() < 16 * 1024,
        "plan-sync JSON for agent-b should carry tiny ref tokens, got {} bytes",
        serialized_b.len()
    );
    let serialized_str = String::from_utf8_lossy(&serialized_a);
    assert!(
        !serialized_str.contains("ZenPie reference-based skill sync payload line."),
        "large skill body must never be serialized into plan-sync JSON"
    );

    // Run both agents through simulated unmodified 1.0 agent-* plugin + host hydration using
    // the shared SkillRefTable.
    let mut plan_a = simulate_v1_agent_plan_sync("agent-demo-a", "~/.demo-a/skills", &input_a);
    resolved_a.refs.hydrate_plan(&mut plan_a);
    let mut plan_b = simulate_v1_agent_plan_sync("agent-demo-b", "~/.demo-b/skills", &input_b);
    resolved_b.refs.hydrate_plan(&mut plan_b);

    let ref_ops_a = plan_a
        .operations
        .iter()
        .filter(|op| matches!(op, SyncOp::SyncSkillRef { .. }))
        .count();
    let ref_ops_b = plan_b
        .operations
        .iter()
        .filter(|op| matches!(op, SyncOp::SyncSkillRef { .. }))
        .count();
    assert_eq!(
        ref_ops_a, 13,
        "agent-a: 12 static skills + 1 zenpie-skills router"
    );
    assert_eq!(
        ref_ops_b, 11,
        "agent-b: 10 static skills + 1 zenpie-skills router"
    );

    // Verify hydrated `zenpie-skills` router for agent-a has inline SKILL.md + 7 mounted dynamic dirs.
    let router_op_a = plan_a
        .operations
        .iter()
        .find_map(|op| match op {
            SyncOp::SyncSkillRef {
                name,
                source,
                mounts,
                files,
                ..
            } if name == DYNAMIC_SKILLS_ROUTER_NAME => Some((source, mounts, files)),
            _ => None,
        })
        .expect("hydrated zenpie-skills op for agent-a");
    assert!(router_op_a.0.is_none());
    assert_eq!(router_op_a.1.len(), 7);
    assert_eq!(
        router_op_a
            .1
            .get(".skills/dyn-skill-00")
            .map(String::as_str),
        Some("local/dyn-skill-00")
    );
    assert!(
        router_op_a
            .2
            .get("SKILL.md")
            .is_some_and(|md| md.contains("Dynamic frontmatter summary 0"))
    );

    // Verify LocalHost::load_change_diff loads disk-backed skill file content on demand.
    let host = LocalHost::open_for_current_user(data_dir.clone()).expect("open host");
    let source_skill_md = skills_root.join("static-skill-00/SKILL.md");
    let target_skill_md = tmp.path().join("target-agent/static-skill-00/SKILL.md");
    let change = FileChange {
        path: "~/.demo-a/skills/static-skill-00/SKILL.md".into(),
        real: target_skill_md,
        source_real: Some(source_skill_md),
        after_bytes: big_chunk.len() as u64,
        group: ChangeGroup::Skill {
            skill: "static-skill-00".into(),
            rel_path: "SKILL.md".into(),
            dynamic: false,
            is_manifest: false,
        },
        ..FileChange::default()
    };
    let loaded = host.load_change_diff(&change).expect("load_change_diff");
    assert!(loaded.before.is_none());
    assert!(!loaded.is_binary);
    assert!(
        loaded
            .after
            .as_deref()
            .is_some_and(|s| s.contains("ZenPie reference-based skill sync payload line."))
    );
}

#[test]
fn index_resolver_preserves_inline_compat_and_handles_custom_entry_files_and_symlinks() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let skills_root = tmp.path().join("skills");
    std::fs::create_dir_all(&skills_root).expect("mkdir skills_root");

    // Disk-backed static skill without top-level SKILL.md (nested entry file).
    write_file(&skills_root.join("nested-only/docs/guide.md"), b"# Guide\n");
    // Disk-backed dynamic skill with binary-only file.
    write_file(
        &skills_root.join("local/bin-dyn/icon.png"),
        &[0x89, 0x50, 0x4E, 0x47, 0x00],
    );
    // Normal disk-backed dynamic skill.
    write_file(
        &skills_root.join("disk-dyn/SKILL.md"),
        b"---\nname: disk-dyn\ndescription: \"Disk dynamic desc\"\n---\n# Body\n",
    );
    // Symlinked directory pointing outside `skills_root` must be rejected.
    #[cfg(unix)]
    {
        let outside = tmp.path().join("outside-secret");
        write_file(&outside.join("SKILL.md"), b"# Secret\n");
        std::os::unix::fs::symlink(&outside, skills_root.join("symlink-escape"))
            .expect("create unix symlink");
    }

    // Empty / null settings fall back to plugin `list-index` rather than settings fast-path.
    assert!(!SharedSkillsCatalog::from_settings(&Value::Null, &skills_root).is_fast_path());
    assert!(
        !SharedSkillsCatalog::from_settings(&json!({"skills": []}), &skills_root).is_fast_path()
    );

    let index = json!({
        "skills": [
            {
                "id": "inline-static",
                "load_mode": "static",
                "files": {"SKILL.md": "# Legacy inline static\n"}
            },
            {
                "id": "nested-only",
                "load_mode": "static",
                "path": "nested-only"
            },
            {
                "id": "symlink-escape",
                "load_mode": "static",
                "path": "symlink-escape"
            },
            {
                "id": "inline-dyn",
                "summary": "Legacy inline dynamic",
                "load_mode": "dynamic",
                "files": {"SKILL.md": "# Legacy inline dyn\n"}
            },
            {
                "id": "disk-dyn",
                "path": "disk-dyn",
                "load_mode": "dynamic"
            },
            {
                "id": "bin-dyn",
                "summary": "Binary dynamic asset",
                "path": "local/bin-dyn",
                "load_mode": "dynamic"
            },
            {
                "id": "missing-static",
                "path": "does-not-exist",
                "load_mode": "static"
            },
            {
                "id": "escape-attempt",
                "path": "../outside",
                "load_mode": "static"
            }
        ]
    });

    let resolved = resolve_skills_from_index_pure(&index, &skills_root);

    // Static: `inline-static` keeps inline files; `nested-only` uses ref token keyed by `docs/guide.md`.
    // Missing & traversal paths are safely ignored.
    assert_eq!(resolved.skills.len(), 2);
    assert_eq!(resolved.skills[0]["name"], "inline-static");
    assert_eq!(
        resolved.skills[0]["files"]["SKILL.md"],
        "# Legacy inline static\n"
    );
    assert_eq!(resolved.skills[1]["name"], "nested-only");
    let nested_files: &Map<String, Value> = resolved.skills[1]["files"]
        .as_object()
        .expect("nested files");
    assert!(nested_files.contains_key("docs/guide.md"));
    assert_ne!(nested_files["docs/guide.md"], "# Guide\n");

    // Dynamic: `inline-dyn` keeps inline files; `disk-dyn` & `bin-dyn` use ref tokens.
    assert_eq!(resolved.dynamic_skills.len(), 3);
    assert_eq!(resolved.dynamic_skills[0]["name"], "inline-dyn");
    assert_eq!(
        resolved.dynamic_skills[0]["files"]["SKILL.md"],
        "# Legacy inline dyn\n"
    );
    assert_eq!(resolved.dynamic_skills[1]["name"], "disk-dyn");
    assert_eq!(
        resolved.dynamic_skills[1]["description"],
        "Disk dynamic desc"
    );
    assert_eq!(resolved.dynamic_skills[2]["name"], "bin-dyn");
    assert!(
        resolved.dynamic_skills[2]["files"]
            .as_object()
            .is_some_and(|m| m.contains_key("icon.png"))
    );

    // Hydrating a simulated 1.0 plan keeps inline-static as SyncSkill, turns nested-only into
    // SyncSkillRef { source: Some("nested-only") }, and mounts disk-dyn & bin-dyn while keeping
    // inline-dyn & router SKILL.md inline inside zenpie-skills!
    let policy = AgentSyncPolicy::default();
    let input = build_agent_sync_input_for(AgentSyncInputSpec {
        base_url: "http://127.0.0.1:3625",
        api_key: None,
        models: &[],
        model_details: &[],
        reasoning_effort: None,
        mcp_description: None,
        rules: None,
        skills: &resolved.skills,
        dynamic_skills: &resolved.dynamic_skills,
        remove_skills: &[],
        prune_files: &[],
        policy: &policy,
    });
    let mut plan = simulate_v1_agent_plan_sync("agent-demo", "~/.demo/skills", &input);
    resolved.refs.hydrate_plan(&mut plan);

    assert!(matches!(
        &plan.operations[0],
        SyncOp::SyncSkill { name, files, .. }
            if name == "inline-static" && files.get("SKILL.md").map(String::as_str) == Some("# Legacy inline static\n")
    ));
    assert!(matches!(
        &plan.operations[1],
        SyncOp::SyncSkillRef { name, source, mounts, files, .. }
            if name == "nested-only"
                && source.as_deref() == Some("nested-only")
                && mounts.is_empty()
                && files.is_empty()
    ));
    match &plan.operations[2] {
        SyncOp::SyncSkillRef {
            name,
            source,
            mounts,
            files,
            ..
        } => {
            assert_eq!(name, DYNAMIC_SKILLS_ROUTER_NAME);
            assert!(source.is_none());
            assert_eq!(
                mounts.get(".skills/disk-dyn").map(String::as_str),
                Some("disk-dyn")
            );
            assert_eq!(
                mounts.get(".skills/bin-dyn").map(String::as_str),
                Some("local/bin-dyn")
            );
            assert!(files.contains_key("SKILL.md"));
            assert_eq!(
                files.get(".skills/inline-dyn/SKILL.md").map(String::as_str),
                Some("# Legacy inline dyn\n")
            );
        }
        other => panic!("expected hydrated SyncSkillRef for zenpie-skills, got {other:?}"),
    }

    // Keep names retain router when dynamic_skills is non-empty and drop it when empty.
    let keep = collect_managed_skill_keep_names(&resolved.skills, &resolved.dynamic_skills);
    assert!(keep.contains("inline-static"));
    assert!(keep.contains("nested-only"));
    assert!(keep.contains(DYNAMIC_SKILLS_ROUTER_NAME));
}
