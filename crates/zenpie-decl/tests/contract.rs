//! `zenpie-decl` 契约的外部验收测试。
//!
//! 这些测试只依赖 crates.io 上的公开 API，正好模拟「社区插件作者」的视角：
//! 若某个类型或变体没导出、序列化形态不稳定，这里会先失败。

use zenpie_decl::{LoadMode, Node, PageLayout, SettingType, SyncPlan, UiDeclError};

#[test]
fn page_layout_has_exactly_the_four_templates() {
    // 02-layout.md §3：模板 A/B/C/D，多一个少一个都不行。
    let all = [
        PageLayout::MasterDetail,
        PageLayout::GridCards,
        PageLayout::FormSettings,
        PageLayout::Dashboard,
    ];
    let wire: Vec<String> = all
        .iter()
        .map(|l| serde_json::to_string(l).expect("PageLayout 必须可序列化"))
        .collect();
    assert_eq!(
        wire,
        vec![
            r#""master_detail""#,
            r#""grid_cards""#,
            r#""form_settings""#,
            r#""dashboard""#
        ]
    );
}

#[test]
fn page_layout_roundtrips() {
    for layout in [
        PageLayout::MasterDetail,
        PageLayout::GridCards,
        PageLayout::FormSettings,
        PageLayout::Dashboard,
    ] {
        let json = serde_json::to_string(&layout).expect("序列化 PageLayout");
        let back: PageLayout = serde_json::from_str(&json).expect("反序列化 PageLayout");
        assert_eq!(layout, back);
    }
}

#[test]
fn three_host_builtin_settings() {
    // §4 第 3 条：宿主内置三个高阶声明组件。
    let wire: Vec<String> = [
        SettingType::KeyPool,
        SettingType::AgentTargets,
        SettingType::LoadMode,
    ]
    .iter()
    .map(|s| serde_json::to_string(s).expect("序列化设置类型"))
    .collect();
    assert_eq!(
        wire,
        vec![r#""key_pool""#, r#""agent_targets""#, r#""load_mode""#]
    );
}

#[test]
fn load_mode_is_static_or_dynamic() {
    assert_eq!(LoadMode::Static.as_str(), "static");
    assert_eq!(LoadMode::Dynamic.as_str(), "dynamic");
    assert_eq!(LoadMode::default(), LoadMode::Static);
    assert_eq!(
        serde_json::to_string(&LoadMode::Dynamic).expect("序列化 LoadMode"),
        r#""dynamic""#
    );
}

#[test]
fn unknown_setting_type_degrades_instead_of_failing() {
    // 03 §8.1：新插件可安全跑在旧版桌面端上——未识别的枚举值不能导致整页失败。
    let setting: SettingType = serde_json::from_str(r#""video_preview_next_gen""#)
        .expect("未知设置类型必须降级而不是报错");
    assert_eq!(setting, SettingType::Unknown);
}

#[test]
fn unknown_page_layout_degrades() {
    let layout: PageLayout =
        serde_json::from_str(r#""timeline_canvas""#).expect("未知布局必须降级");
    assert_eq!(layout, PageLayout::Unknown);
}

#[test]
fn unknown_node_degrades_instead_of_failing() {
    // 桌面端遇到新版插件的节点时必须降级，不能让整页解析失败。
    let json = r#"{"type":"holo_ring","rings":3,"label":"未来节点"}"#;
    let node: Node = serde_json::from_str(json).expect("未知节点不能导致整棵树解析失败");
    assert_eq!(node, Node::Unknown);
    assert_eq!(node.kind_str(), "unknown");
}

#[test]
fn unknown_nodes_inside_a_known_tree_do_not_break_siblings() {
    // 关键场景：一个未知子节点不能连累同层的已知节点。
    let json = r#"{
        "type": "section",
        "title": "分组",
        "children": [
            {"type": "holo_ring", "rings": 3},
            {"type": "link", "label": "文档", "url": "https://example.com"}
        ]
    }"#;
    let node: Node = serde_json::from_str(json).expect("整棵树必须仍可解析");
    let children = node.children();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0], Node::Unknown);
    assert_eq!(children[1].kind_str(), "link");
}

#[test]
fn known_node_variants_parse() {
    let cases = [
        (r#"{"type":"section","title":"基本信息"}"#, "section"),
        (
            r#"{"type":"link","label":"文档","url":"https://example.com"}"#,
            "link",
        ),
        (r#"{"type":"meter","label":"用量","value":0.42}"#, "meter"),
    ];
    for (json, expected) in cases {
        let node: Node = serde_json::from_str(json).expect("解析已知节点");
        assert_eq!(node.kind_str(), expected, "解析 {json} 失败");
        assert!(!matches!(node, Node::Unknown));
    }
}

#[test]
fn sync_plan_has_four_operation_kinds() {
    // 01-architecture.md §5：EditStructured / EditManagedMarkdown / SyncSkill / ManageOwnedFile。
    let plan = SyncPlan::new("agent-codex").push(SyncPlan::edit_structured("/tmp/a.toml"));
    let json = serde_json::to_value(&plan).expect("序列化 SyncPlan");
    let ops = json["operations"]
        .as_array()
        .expect("operations 必须是数组");
    assert_eq!(ops[0]["kind"], "edit_structured");
}

#[test]
fn sync_plan_operation_kinds_are_stable_strings() {
    let plan = SyncPlan::new("agent-claude")
        .push(SyncPlan::edit_structured("~/x.toml"))
        .push(zenpie_decl::SyncOp::EditManagedMarkdown {
            path: "~/y.md".into(),
            body: None,
        })
        .push(zenpie_decl::SyncOp::SyncSkill {
            name: "pdf".into(),
            target: "~/.claude/skills".into(),
            files: Default::default(),
        })
        .push(zenpie_decl::SyncOp::ManageOwnedFile {
            path: "~/z".into(),
            content: None,
        });
    let kinds: Vec<String> = plan
        .operations
        .iter()
        .map(|op| op.kind_str().to_string())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "edit_structured",
            "edit_managed_markdown",
            "sync_skill",
            "manage_owned_file"
        ]
    );
}

#[test]
fn assignment_default_matches_wire_default() {
    let parsed: zenpie_decl::Assignment =
        serde_json::from_value(serde_json::json!({"id": ""})).expect("json");
    assert_eq!(parsed, zenpie_decl::Assignment::default());
    assert!(parsed.enabled, "缺省启用（与 serde 默认一致）");
}

#[test]
fn decl_version_is_declared() {
    assert_eq!(zenpie_decl::DECL_VERSION, "1.0");
}

#[test]
fn errors_are_typed() {
    // 契约 crate 的公共错误必须可向下匹配，社区插件才好分支处理。
    let err = UiDeclError::DepthExceeded { depth: 7, max: 6 };
    assert!(err.to_string().contains('7'));
    assert!(err.to_string().contains('6'));
}

#[test]
fn sync_plan_accepts_legacy_minimal_operations() {
    // 只带 kind + path 的旧载荷仍可解析，缺省字段取空。
    let plan: SyncPlan = serde_json::from_value(serde_json::json!({
        "agent": "agent-codex",
        "operations": [
            {"kind": "edit_structured", "path": "~/.codex/config.toml"},
            {"kind": "edit_managed_markdown", "path": "~/.codex/AGENTS.md", "body": "rules"},
            {"kind": "edit_structured", "path": "~/a.json", "format": "jsonc",
             "edits": [{"keys": ["a"], "value": 1}, {"keys": ["b"]}]}
        ]
    }))
    .expect("解析 SyncPlan");
    assert_eq!(plan.operations.len(), 3);
    match &plan.operations[2] {
        zenpie_decl::SyncOp::EditStructured { format, edits, .. } => {
            assert_eq!(*format, zenpie_decl::StructuredFormat::Jsonc);
            assert_eq!(edits[1].value, None);
        }
        other => panic!("{other:?}"),
    }
}
