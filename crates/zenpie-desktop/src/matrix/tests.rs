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
fn peer_rows_flatten_remote_mcp_services_and_keep_detached_service_assignments() {
    use zenpie_api::{FederationMcpService, NetworkZone, PeerHealth};

    let s = json!({
        "assignments": [
            {"id": "peer:corp-gpu/context7", "targets": {"mode": "specific", "agents": ["claude"]}},
            {"id": "peer:corp-gpu/old-svc", "label": "旧远程服务", "enabled": true},
            {"id": "peer:legacy-only", "enabled": true}
        ]
    });
    let peers = vec![
        PeerInfo {
            id: "corp-gpu".into(),
            name: "公司机房".into(),
            zone: NetworkZone::Intranet,
            inference_url: "http://10.0.0.8:3625".into(),
            enabled: true,
            health: PeerHealth::Online,
            mcp_tool_count: 3,
            mcp_services: vec![
                FederationMcpService {
                    id: "context7".into(),
                    label: "Context7".into(),
                    endpoint: Some("https://mcp.context7.com/mcp".into()),
                    tool_count: 2,
                    tools: Vec::new(),
                },
                FederationMcpService {
                    id: "github".into(),
                    label: "GitHub".into(),
                    endpoint: Some("https://api.githubcopilot.com/mcp".into()),
                    tool_count: 1,
                    tools: Vec::new(),
                },
            ],
            ..PeerInfo::default()
        },
        PeerInfo {
            id: "cloud-hk".into(),
            name: "香港云".into(),
            zone: NetworkZone::External,
            inference_url: "https://hk.example.com".into(),
            enabled: true,
            health: PeerHealth::Online,
            mcp_tool_count: 0,
            mcp_services: Vec::new(),
            ..PeerInfo::default()
        },
    ];
    let rows = rows_with_peers(Capability::Mcp, "mcp-hub", &s, &peers);
    let ids: Vec<&str> = rows.iter().map(|r| r.assignment.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "peer:corp-gpu/context7",
            "peer:corp-gpu/github",
            "peer:corp-gpu/old-svc",
        ],
        "远程服务器应按具体可用 MCP 服务拉平展示，不出现整服务器维度条目，也不出现无 MCP 的服务器"
    );
    assert_eq!(rows[0].assignment.label, "Context7");
    assert!(
        rows[0].assignment.enabled,
        "已分配的远程 MCP 服务沿用分配记录"
    );
    assert_eq!(rows[1].assignment.label, "GitHub");
    assert!(!rows[1].assignment.enabled, "未分配的远程 MCP 服务默认关闭");
    assert!(rows[2].assignment.label.contains("已移除"));
    assert!(
        rows_with_peers(Capability::Skills, "s", &s, &peers).is_empty(),
        "技能库矩阵不含远程服务器 MCP"
    );
}

#[test]
fn probing_or_offline_peer_keeps_remote_mcp_assignment_without_removed_suffix() {
    use zenpie_api::{NetworkZone, PeerHealth};

    let s = json!({
        "assignments": [
            {"id": "peer:cloud-hk/context7", "label": "Context7", "enabled": true},
            {"id": "peer:office-nas/github", "label": "GitHub", "enabled": true}
        ]
    });
    let peers = vec![
        PeerInfo {
            id: "cloud-hk".into(),
            name: "香港云".into(),
            zone: NetworkZone::External,
            inference_url: "https://hk.example.com".into(),
            enabled: true,
            health: PeerHealth::Probing,
            mcp_services: Vec::new(),
            ..PeerInfo::default()
        },
        PeerInfo {
            id: "office-nas".into(),
            name: "办公室".into(),
            zone: NetworkZone::Intranet,
            inference_url: "http://10.0.0.8:3625".into(),
            enabled: true,
            health: PeerHealth::Unreachable,
            mcp_services: Vec::new(),
            ..PeerInfo::default()
        },
    ];
    let rows = rows_with_peers(Capability::Mcp, "mcp-hub", &s, &peers);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].assignment.label, "Context7");
    assert!(!rows[0].assignment.label.contains("已移除"));
    assert_eq!(rows[1].assignment.label, "GitHub");
    assert!(!rows[1].assignment.label.contains("已移除"));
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
