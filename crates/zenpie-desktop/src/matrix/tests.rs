use super::*;

#[test]
fn rows_default_to_global_static_and_upsert_preserves_fields() {
    let s = json!({
        "servers": [{"id": "docs"}, {"id": "lab", "label": "Lab"}],
        "assignments": [{"id": "lab", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "dynamic"}]
    });
    let rows = rows_of(Capability::Mcp, "mcp-hub", &s);
    assert_eq!(rows.len(), 2, "无反射工具插件时不包含任何硬编码工具行");
    assert_eq!(rows[0].assignment, default_assignment("docs", "docs"));
    assert_eq!(rows[1].assignment.load_mode, LoadMode::Dynamic);
    assert_eq!(
        rows[1].assignment.label, "Lab",
        "分配记录无名称时沿用条目名称"
    );

    let mut a = rows[0].assignment.clone();
    a.enabled = false;
    let next = upsert(&s, &a);
    assert_eq!(next["servers"], s["servers"], "其余字段原样保留");
    let after = rows_of(Capability::Mcp, "mcp-hub", &next);
    assert!(!after[0].assignment.enabled);
    assert_eq!(after[1].assignment.load_mode, LoadMode::Dynamic);
    assert!(
        rows_of(Capability::Mcp, "m", &json!({})).is_empty(),
        "零预置 MCP 服务与零硬编码工具"
    );
    let skills = rows_of(
        Capability::Skills,
        "s",
        &json!({"skills": [{"id": "pdf", "name": "PDF"}]}),
    );
    assert_eq!(skills[0].assignment.label, "PDF");
}

#[test]
fn peer_rows_default_hidden_and_keep_detached_assignments() {
    let s = json!({
        "assignments": [
            {"id": "peer:corp-gpu", "targets": {"mode": "specific", "agents": ["claude"]}},
            {"id": "peer:old-node", "enabled": true}
        ]
    });
    let peers = [
        ("corp-gpu".to_string(), "公司机房".to_string()),
        ("cloud-hk".to_string(), "香港云".to_string()),
    ];
    let rows = rows_with_peers(Capability::Mcp, "mcp-hub", &s, &peers);
    let ids: Vec<&str> = rows.iter().map(|r| r.assignment.id.as_str()).collect();
    assert_eq!(ids, ["peer:corp-gpu", "peer:cloud-hk", "peer:old-node"]);
    assert_eq!(rows[0].assignment.label, "远程服务器 · 公司机房");
    assert!(rows[0].assignment.enabled, "已分配的远程服务器沿用分配记录");
    assert!(!rows[1].assignment.enabled, "未分配的远程服务器默认不可见");
    assert!(rows[2].assignment.label.contains("已移除"));
    assert!(
        rows_with_peers(Capability::Skills, "s", &s, &peers).is_empty(),
        "技能库矩阵不含远程服务器"
    );
}

#[test]
fn per_agent_cell_toggle_and_column_bulk_operations_preserve_other_columns() {
    let cols = vec!["claude".to_string(), "codex".to_string(), "zed".to_string()];
    let global = default_assignment("context7", "Context7");
    assert!(is_agent_enabled_on_assignment(&global, "agent-claude"));
    assert!(!assignment_is_unassigned(&global, &cols));

    // Unchecking `codex` on a Global row narrows cleanly to `claude` + `zed`.
    let without_codex = toggle_agent_on_assignment(&global, "codex", &cols);
    assert!(is_agent_enabled_on_assignment(&without_codex, "claude"));
    assert!(!is_agent_enabled_on_assignment(&without_codex, "codex"));
    assert!(is_agent_enabled_on_assignment(&without_codex, "zed"));

    // Toggling `claude` on a disabled row enables the row specifically for `claude`.
    let disabled = Assignment {
        enabled: false,
        ..global.clone()
    };
    assert!(assignment_is_unassigned(&disabled, &cols));
    let single_on = toggle_agent_on_assignment(&disabled, "agent-claude", &cols);
    assert!(single_on.enabled);
    assert!(is_agent_enabled_on_assignment(&single_on, "claude"));
    assert!(!is_agent_enabled_on_assignment(&single_on, "codex"));

    // Bulk column enable / disable updates only rows that actually change.
    let r1 = MatrixRow {
        capability: Capability::Mcp,
        plugin_id: "mcp-hub".into(),
        assignment: without_codex,
    };
    let r2 = MatrixRow {
        capability: Capability::Mcp,
        plugin_id: "mcp-hub".into(),
        assignment: disabled,
    };
    let refs = vec![&r1, &r2];
    assert_eq!(column_enabled_count(&refs, "claude"), 1);
    assert_eq!(column_enabled_count(&refs, "codex"), 0);

    let enabled_batch = apply_column_bulk_toggle(&[r1.clone(), r2], "codex", &cols, true);
    assert_eq!(enabled_batch.len(), 2);
    assert!(
        enabled_batch
            .iter()
            .all(|r| is_agent_enabled_on_assignment(&r.assignment, "codex"))
    );

    let disabled_batch = apply_column_bulk_toggle(&enabled_batch, "claude", &cols, false);
    assert_eq!(disabled_batch.len(), 1);
    assert!(!is_agent_enabled_on_assignment(
        &disabled_batch[0].assignment,
        "claude"
    ));
}

#[test]
fn remote_skills_rows_and_assignments_merge_cleanly() {
    let resp = RemoteSkillsResponse {
        skills: vec![
            zenpie_api::RemoteSkillSummary {
                id: "alpha".into(),
                name: "Alpha Skill".into(),
                ..Default::default()
            },
            zenpie_api::RemoteSkillSummary {
                id: "beta".into(),
                name: "".into(),
                ..Default::default()
            },
        ],
        assignments: vec![Assignment {
            id: "alpha".into(),
            label: "".into(),
            enabled: false,
            targets: Targets::Specific {
                agents: vec!["claude".into()],
            },
            load_mode: LoadMode::Dynamic,
        }],
    };
    let rows = rows_from_remote_skills("skills-hub", &resp);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].assignment.label, "Alpha Skill");
    assert!(!rows[0].assignment.enabled);
    assert_eq!(rows[0].assignment.load_mode, LoadMode::Dynamic);
    assert_eq!(rows[1].assignment.label, "beta");
    assert!(rows[1].assignment.enabled);

    let merged = merge_remote_skill_assignments(
        &resp.assignments,
        &[Assignment {
            id: "beta".into(),
            label: "Beta".into(),
            enabled: true,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        }],
    );
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[1].id, "beta");
}
