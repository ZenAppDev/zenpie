//! `zenpie-decl` 契约的外部验收测试。
//!
//! 这些测试只依赖 crates.io 上的公开 API，正好模拟「社区插件作者」的视角：
//! 若某个类型或变体没导出、序列化形态不稳定，这里会先失败。

use zenpie_decl::{LoadMode, Node, PageLayout, SettingType, SyncPlan, UiDeclError};

#[test]
fn page_layout_has_exactly_the_four_templates() {
    // 模板 A/B/C/D，多一个少一个都不行。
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
    // 宿主内置三个高阶声明组件。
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
    // 03-plugin-abi.md 的「ABI 版本」一节：新插件可安全跑在旧版桌面端上——未识别的枚举值不能导致整页失败。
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
    // 01-architecture.md 的「安全边界」一节：EditStructured / EditManagedMarkdown / SyncSkill / ManageOwnedFile。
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
             "edits": [{"keys": ["a"], "value": 1}, {"keys": ["b"]}]},
            {"kind": "edit_structured", "path": "~/.myagent/config.yml", "format": "yaml",
             "edits": [{"keys": ["modelRoles", "default"], "value": "zenpie/gpt-5"}]}
        ]
    }))
    .expect("解析 SyncPlan");
    assert_eq!(plan.operations.len(), 4);
    match &plan.operations[2] {
        zenpie_decl::SyncOp::EditStructured { format, edits, .. } => {
            assert_eq!(*format, zenpie_decl::StructuredFormat::Jsonc);
            assert_eq!(edits[1].value, None);
        }
        other => panic!("{other:?}"),
    }
    match &plan.operations[3] {
        zenpie_decl::SyncOp::EditStructured { format, edits, .. } => {
            assert_eq!(*format, zenpie_decl::StructuredFormat::Yaml);
            assert_eq!(edits[0].keys, vec!["modelRoles", "default"]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn sync_op_keychain_roundtrips_and_has_stable_kind() {
    let op = zenpie_decl::SyncOp::Keychain {
        service: "http://127.0.0.1:3625".into(),
        account: "zenpie-api-key".into(),
        env_key: Some("OPENAI_API_KEY".into()),
        value: Some("zpk_test".into()),
        trusted_apps: vec!["dev.zed.Zed".into()],
    };
    assert_eq!(op.kind_str(), "keychain");
    let raw = serde_json::to_value(&op).expect("serialize keychain op");
    assert_eq!(raw["kind"], "keychain");
    assert_eq!(raw["service"], "http://127.0.0.1:3625");
    assert_eq!(raw["account"], "zenpie-api-key");
    let back: zenpie_decl::SyncOp = serde_json::from_value(raw).expect("deserialize");
    assert_eq!(back, op);

    // Minimal unset payload (unbind/delete) omits optional fields cleanly.
    let del: zenpie_decl::SyncOp = serde_json::from_value(serde_json::json!({
        "kind": "keychain",
        "service": "zed-zenpie"
    }))
    .expect("parse minimal keychain delete");
    assert_eq!(del.kind_str(), "keychain");
}

#[test]
fn sync_op_skill_ref_roundtrips_and_has_stable_kind() {
    let mut mounts = std::collections::BTreeMap::new();
    mounts.insert(".skills/deep-research".into(), "local/deep-research".into());
    let mut files = std::collections::BTreeMap::new();
    files.insert("SKILL.md".into(), "# Router\n".into());

    let op = zenpie_decl::SyncOp::SyncSkillRef {
        name: "zenpie-skills".into(),
        target: "~/.codex/skills".into(),
        source: None,
        mounts,
        files,
    };
    assert_eq!(op.kind_str(), "sync_skill_ref");
    let raw = serde_json::to_value(&op).expect("serialize sync_skill_ref");
    assert_eq!(raw["kind"], "sync_skill_ref");
    assert!(raw.get("source").is_none());
    let back: zenpie_decl::SyncOp = serde_json::from_value(raw).expect("deserialize");
    assert_eq!(back, op);

    let minimal: zenpie_decl::SyncOp = serde_json::from_value(serde_json::json!({
        "kind": "sync_skill_ref",
        "name": "pdf",
        "target": "~/.codex/skills",
        "source": "pdf"
    }))
    .expect("deserialize minimal sync_skill_ref");
    assert_eq!(minimal.kind_str(), "sync_skill_ref");
    match minimal {
        zenpie_decl::SyncOp::SyncSkillRef {
            source,
            mounts,
            files,
            ..
        } => {
            assert_eq!(source.as_deref(), Some("pdf"));
            assert!(mounts.is_empty());
            assert!(files.is_empty());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn config_schema_action_and_status_roundtrip_and_forward_compat() {
    use zenpie_decl::{
        ActionSpec, ActionStyle, ConfigSchema, FieldKind, FieldSpec, PluginUiDescribe,
        SelectOption, StatusItem, StatusTone, StatusView, VisibleWhen, validate_config_schema,
        validate_status_view,
    };

    let schema = ConfigSchema {
        title: Some("Rate Limiter".into()),
        description: Some("Configure request throttling".into()),
        module: Some("default".into()),
        fields: vec![
            FieldSpec {
                key: "enabled".into(),
                label: "Enable".into(),
                kind: FieldKind::Bool,
                default: Some(serde_json::json!(true)),
                ..Default::default()
            },
            FieldSpec {
                key: "rpm".into(),
                label: "Requests / min".into(),
                kind: FieldKind::Integer {
                    min: Some(1),
                    max: Some(10_000),
                },
                required: true,
                visible_when: Some(VisibleWhen {
                    field: "enabled".into(),
                    equals: serde_json::json!(true),
                }),
                ..Default::default()
            },
            FieldSpec {
                key: "burst_ratio".into(),
                label: "Burst ratio".into(),
                kind: FieldKind::Number {
                    min: Some(1.0),
                    max: Some(5.0),
                },
                advanced: true,
                ..Default::default()
            },
            FieldSpec {
                key: "mode".into(),
                label: "Mode".into(),
                kind: FieldKind::Select {
                    options: vec![
                        SelectOption {
                            value: "sliding".into(),
                            label: "Sliding Window".into(),
                            ..Default::default()
                        },
                        SelectOption {
                            value: "fixed".into(),
                            label: "Fixed Window".into(),
                            ..Default::default()
                        },
                    ],
                },
                ..Default::default()
            },
            FieldSpec {
                key: "api_key".into(),
                label: "API Key".into(),
                kind: FieldKind::Secret {
                    pool: "upstream-main".into(),
                },
                ..Default::default()
            },
            FieldSpec {
                key: "hosts".into(),
                label: "Extra hosts".into(),
                kind: FieldKind::AllowHosts,
                ..Default::default()
            },
            FieldSpec {
                key: "tags".into(),
                label: "Tags".into(),
                kind: FieldKind::StringList,
                ..Default::default()
            },
            FieldSpec {
                key: "extra".into(),
                label: "Extra".into(),
                kind: FieldKind::JsonObject,
                ..Default::default()
            },
        ],
        actions: vec![ActionSpec {
            id: "test-connection".into(),
            label: "Test Connection".into(),
            style: ActionStyle::Primary,
            confirm: None,
            inputs: vec![FieldSpec {
                key: "model".into(),
                label: "Model".into(),
                kind: FieldKind::Text,
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    validate_config_schema(&schema).expect("valid config schema");

    let status = StatusView {
        summary: Some("Healthy · 12 req/min".into()),
        tone: StatusTone::Ok,
        items: vec![StatusItem {
            label: "Latency".into(),
            value: "42 ms".into(),
            tone: StatusTone::Neutral,
            mono: true,
        }],
        notices: vec![],
    };
    validate_status_view(&status).expect("valid status view");

    let desc = PluginUiDescribe {
        layout: Some(PageLayout::FormSettings),
        config_schema: Some(schema),
        status: Some(status),
        ..Default::default()
    };
    let wire = serde_json::to_string(&desc).expect("serialize PluginUiDescribe");
    let back: PluginUiDescribe = serde_json::from_str(&wire).expect("deserialize");
    assert_eq!(back, desc);

    // 1.0 payload still parses cleanly into PluginUiDescribe.
    let v1_json = r#"{"layout":"form_settings","nodes":[{"type":"key_value","label":"Host","value":"api.example.com"}]}"#;
    let v1: PluginUiDescribe = serde_json::from_str(v1_json).expect("parse 1.0 describe");
    assert_eq!(v1.layout, Some(PageLayout::FormSettings));
    assert_eq!(v1.nodes.len(), 1);
    assert!(v1.config_schema.is_none());

    // Future unknown variants degrade cleanly.
    let future_kind: FieldKind =
        serde_json::from_str(r#"{"type":"color_picker_v9","alpha":true}"#).expect("unknown kind");
    assert_eq!(future_kind, FieldKind::Unknown);
    let future_style: ActionStyle =
        serde_json::from_str(r#""floating_fab""#).expect("unknown action style");
    assert_eq!(future_style, ActionStyle::Unknown);
    let future_tone: StatusTone =
        serde_json::from_str(r#""neon_pulse""#).expect("unknown status tone");
    assert_eq!(future_tone, StatusTone::Unknown);
}

#[test]
fn config_schema_validation_rejects_invalid_inputs() {
    use zenpie_decl::{
        ActionSpec, ConfigSchema, FieldKind, FieldSpec, MAX_ACTIONS, MAX_CONFIG_FIELDS,
        MAX_STATUS_ITEMS, StatusItem, StatusView, UiDeclError, validate_actions,
        validate_config_schema, validate_status_view,
    };

    // Duplicate field key.
    let dup = ConfigSchema {
        fields: vec![
            FieldSpec {
                key: "url".into(),
                ..Default::default()
            },
            FieldSpec {
                key: "url".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    assert!(matches!(
        validate_config_schema(&dup),
        Err(UiDeclError::DuplicateKey { .. })
    ));

    // Unsafe pool name.
    let bad_pool = ConfigSchema {
        fields: vec![FieldSpec {
            key: "secret".into(),
            kind: FieldKind::Secret {
                pool: "../escape".into(),
            },
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(matches!(
        validate_config_schema(&bad_pool),
        Err(UiDeclError::InvalidIdentifier { .. })
    ));

    // Inverted integer bounds.
    let bad_bounds = ConfigSchema {
        fields: vec![FieldSpec {
            key: "timeout".into(),
            kind: FieldKind::Integer {
                min: Some(100),
                max: Some(10),
            },
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(matches!(
        validate_config_schema(&bad_bounds),
        Err(UiDeclError::InvalidBounds { .. })
    ));

    // Empty select options.
    let empty_select = ConfigSchema {
        fields: vec![FieldSpec {
            key: "mode".into(),
            kind: FieldKind::Select { options: vec![] },
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(matches!(
        validate_config_schema(&empty_select),
        Err(UiDeclError::InvalidBounds { .. })
    ));

    // Too many fields.
    let too_many_fields = ConfigSchema {
        fields: (0..=MAX_CONFIG_FIELDS)
            .map(|i| FieldSpec {
                key: format!("f{i}"),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    assert!(matches!(
        validate_config_schema(&too_many_fields),
        Err(UiDeclError::TooManyFields { .. })
    ));

    // Too many actions.
    let too_many_actions: Vec<ActionSpec> = (0..=MAX_ACTIONS)
        .map(|i| ActionSpec {
            id: format!("act-{i}"),
            ..Default::default()
        })
        .collect();
    assert!(matches!(
        validate_actions(&too_many_actions),
        Err(UiDeclError::TooManyActions { .. })
    ));

    // Too many status items.
    let too_many_status = StatusView {
        items: (0..=MAX_STATUS_ITEMS)
            .map(|i| StatusItem {
                label: format!("k{i}"),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    assert!(matches!(
        validate_status_view(&too_many_status),
        Err(UiDeclError::TooManyStatusItems { .. })
    ));
}
