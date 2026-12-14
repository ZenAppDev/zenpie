use super::*;
use serde_json::json;

#[test]
fn updates_scalar_preserving_comments_bom_and_crlf() {
    let source = "\u{feff}# Agent 全局配置\r\nmodelRoles:\r\n  smol: openai/gpt-4o-mini\r\n  default: openai/gpt-5  # 保留注释\r\ntheme: dark";
    let keys = ["modelRoles".into(), "default".into()];
    let edited = edit_yaml(source, &keys, Some(&json!("zenpie/claude-sonnet"))).expect("edit");
    assert_eq!(
        edited,
        source.replace("openai/gpt-5", "zenpie/claude-sonnet")
    );
    // 幂等
    assert_eq!(
        edit_yaml(&edited, &keys, Some(&json!("zenpie/claude-sonnet"))).expect("repeat"),
        edited
    );
}

#[test]
fn creates_nested_models_yml_and_preserves_siblings() {
    let source = "# 自定义供应商\nproviders:\n  existing:\n    baseUrl: https://api.example.com/v1\n    api: openai-completions\n    auth: none\n";
    let provider = json!({
        "baseUrl": "http://127.0.0.1:3625/v1",
        "api": "openai-completions",
        "apiKey": "zpk_secret",
        "auth": "apiKey",
        "compat": {
            "supportsReasoningEffort": true,
        },
        "models": [
            {
                "id": "claude-sonnet-4",
                "name": "Claude Sonnet 4 (Anthropic)",
                "reasoning": true,
                "thinking": {
                    "mode": "effort",
                    "efforts": ["low", "medium", "high"],
                },
                "input": ["text", "image"],
                "contextWindow": 200_000,
                "maxTokens": 16_384,
            }
        ],
    });
    let keys = ["providers".into(), "zenpie".into()];
    let edited = edit_yaml(source, &keys, Some(&provider)).expect("insert zenpie");
    assert!(
        edited.starts_with(source),
        "原有供应商与注释原样保留：\n{edited}"
    );
    assert!(edited.contains("  zenpie:\n"));
    assert!(edited.contains("    baseUrl: http://127.0.0.1:3625/v1\n"));
    assert!(edited.contains("      - id: claude-sonnet-4\n"));
    assert!(edited.contains("        contextWindow: 200000\n"));

    // 幂等再写
    assert_eq!(
        edit_yaml(&edited, &keys, Some(&provider)).expect("idempotent"),
        edited
    );

    // 删除 zenpie 后完整恢复原文件
    let removed = edit_yaml(&edited, &keys, None).expect("remove zenpie");
    assert_eq!(removed, source);
}

#[test]
fn deleting_last_child_keeps_parent_as_empty_mapping_and_re_inserts() {
    let keys = ["providers".into(), "zenpie".into()];
    let val =
        json!({"baseUrl": "http://127.0.0.1:3625/v1", "api": "openai-completions", "auth": "none"});
    let created = edit_yaml("", &keys, Some(&val)).expect("create");
    assert!(created.starts_with("providers:\n  zenpie:\n"));

    let removed = edit_yaml(&created, &keys, None).expect("remove");
    assert_eq!(removed, "providers: {}\n");

    // 从 `providers: {}` 再次写入也能正常升级回块映射
    let recreated = edit_yaml(&removed, &keys, Some(&val)).expect("recreate");
    assert_eq!(recreated, created);
}

#[test]
fn handles_flow_mapping_parents_and_document_markers() {
    let source = "---\n# header\nmodelRoles: { smol: openai/gpt-4o-mini }\n...\n";
    let keys = ["modelRoles".into(), "default".into()];
    let edited = edit_yaml(source, &keys, Some(&json!("zenpie/gpt-5"))).expect("edit");
    assert!(
        edited.starts_with(
            "---\n# header\nmodelRoles:\n  smol: openai/gpt-4o-mini\n  default: zenpie/gpt-5\n...\n"
        ),
        "{edited:?}"
    );

    let deleted = edit_yaml(&edited, &keys, None).expect("delete");
    assert!(deleted.contains("smol: openai/gpt-4o-mini"));
    assert!(!deleted.contains("zenpie/gpt-5"));
    assert!(deleted.ends_with("...\n"));
}

#[test]
fn detects_conflicts_duplicates_and_quotes_unsafe_scalars() {
    let keys = ["modelRoles".into(), "default".into()];
    assert!(matches!(
        edit_yaml("modelRoles: true\n", &keys, Some(&json!("zenpie/a"))),
        Err(YamlEditError::Conflict(_))
    ));
    assert!(matches!(
        edit_yaml(
            "modelRoles:\n  - a\n  - b\n",
            &keys,
            Some(&json!("zenpie/a"))
        ),
        Err(YamlEditError::Conflict(_))
    ));
    assert!(matches!(
        edit_yaml(
            "modelRoles:\n  default: a\n  default: b\n",
            &keys,
            Some(&json!("zenpie/c"))
        ),
        Err(YamlEditError::DuplicateKey(_))
    ));
    assert_eq!(
        edit_yaml("# untouched\n", &keys, None).expect("absent delete"),
        "# untouched\n"
    );

    let tricky =
        edit_yaml("", &["apiKey".into()], Some(&json!("!cmd: # special true"))).expect("quote");
    assert_eq!(tricky, "apiKey: \"!cmd: # special true\"\n");
}

#[test]
fn edits_json_formatted_yaml_cleanly() {
    let json_yaml = "{\n  \"modelRoles\": {\n    \"smol\": \"openai/gpt-4o-mini\"\n  }\n}\n";
    let keys = ["modelRoles".into(), "default".into()];
    let edited = edit_yaml(json_yaml, &keys, Some(&json!("zenpie/gpt-5"))).expect("json yaml");
    assert!(edited.contains("\"smol\": \"openai/gpt-4o-mini\""));
    assert!(edited.contains("\"default\": \"zenpie/gpt-5\""));

    // 含 YAML 注释的根级 `{}`、跨行流式父映射与 `...` 字面量转义
    let commented_empty = "# header\n{}\n";
    let from_empty =
        edit_yaml(commented_empty, &keys, Some(&json!("..."))).expect("commented empty");
    assert_eq!(from_empty, "# header\nmodelRoles:\n  default: \"...\"\n");

    let multiline_flow = "modelRoles: {\n  smol: openai/gpt-4o-mini\n}\n";
    let expanded =
        edit_yaml(multiline_flow, &keys, Some(&json!("zenpie/gpt-5"))).expect("multiline flow");
    assert_eq!(
        expanded,
        "modelRoles:\n  smol: openai/gpt-4o-mini\n  default: zenpie/gpt-5\n"
    );
}

#[test]
fn handles_empty_bom_crlf_and_whitespace_only_files() {
    let keys = ["providers".into(), "zenpie".into(), "url".into()];
    let val = json!("http://127.0.0.1:3625/v1");

    // 空文件删除为空操作
    assert_eq!(edit_yaml("", &keys, None).expect("delete empty"), "");
    assert_eq!(
        edit_yaml("\u{feff}\r\n", &keys, None).expect("delete bom crlf"),
        "\u{feff}\r\n"
    );

    // 仅含 BOM 的空文件写入后保留 BOM
    let from_bom = edit_yaml("\u{feff}", &keys, Some(&val)).expect("bom empty");
    assert_eq!(
        from_bom,
        "\u{feff}providers:\n  zenpie:\n    url: http://127.0.0.1:3625/v1\n"
    );

    // 仅含 BOM + CRLF 空白的文件写入后保留 BOM 与 CRLF，不留多余空行
    let from_bom_crlf = edit_yaml("\u{feff}\r\n", &keys, Some(&val)).expect("bom crlf");
    assert_eq!(
        from_bom_crlf,
        "\u{feff}providers:\r\n  zenpie:\r\n    url: http://127.0.0.1:3625/v1\r\n"
    );
}

#[test]
fn handles_root_and_nested_flow_mappings_and_url_fragments() {
    // 根级空 `{}`
    assert_eq!(
        edit_yaml("{}\n", &["a".into()], Some(&json!(1))).expect("root empty flow"),
        "a: 1\n"
    );
    assert_eq!(
        edit_yaml("{}\n", &["a".into()], None).expect("delete root empty flow"),
        "{}\n"
    );

    // 根级非 JSON 流式映射 `{a: 1}` 与跨行流式映射
    let added = edit_yaml("{a: 1}\n", &["b".into()], Some(&json!(2))).expect("root flow add");
    assert_eq!(added, "a: 1\nb: 2\n");
    let updated = edit_yaml("{a: 1}\n", &["a".into()], Some(&json!(9))).expect("root flow update");
    assert_eq!(updated, "a: 9\n");
    let multi_root = "---\n{\n  a: 1,\n  b: 2\n}\n...\n";
    let del_b = edit_yaml(multi_root, &["b".into()], None).expect("multiline root flow del");
    assert_eq!(del_b, "---\na: 1\n...\n");

    // URL 中的 `#` 片段不得误判为行尾注释
    let with_frag = "endpoints: { docs: https://example.com#section }\n";
    let frag_edited = edit_yaml(
        with_frag,
        &["endpoints".into(), "api".into()],
        Some(&json!("https://api.example.com")),
    )
    .expect("url fragment in flow");
    assert_eq!(
        frag_edited,
        "endpoints:\n  docs: https://example.com#section\n  api: https://api.example.com\n"
    );

    // 嵌套流式映射删除唯一子键写回 `{}` 并保留行尾注释
    let flow_last = "providers: { zenpie: 1 }  # keep note\n";
    let emptied = edit_yaml(flow_last, &["providers".into(), "zenpie".into()], None)
        .expect("delete last key in flow parent");
    assert_eq!(emptied, "providers: {}  # keep note\n");
}

#[test]
fn rejects_sibling_and_flow_duplicates_and_malformed_flow_collections() {
    // 同级非目标键重复也必须被拒绝
    assert!(matches!(
        edit_yaml(
            "foo: 1\nfoo: 2\nbar: 3\n",
            &["bar".into()],
            Some(&json!(4))
        ),
        Err(YamlEditError::DuplicateKey(k)) if k == "foo"
    ));

    // 流式映射内重复键（根级与嵌套级）
    assert!(matches!(
        edit_yaml("{a: 1, a: 2}\n", &["b".into()], Some(&json!(3))),
        Err(YamlEditError::DuplicateKey(k)) if k == "a"
    ));
    assert!(matches!(
        edit_yaml(
            "providers: { a: 1, a: 2 }\n",
            &["providers".into(), "b".into()],
            None
        ),
        Err(YamlEditError::DuplicateKey(k)) if k == "a"
    ));

    // JSON 形态 YAML 的重复键与类型冲突保持准确错误变体
    assert!(matches!(
        edit_yaml(r#"{"a": 1, "a": 2}"#, &["a".into()], Some(&json!(3))),
        Err(YamlEditError::DuplicateKey(k)) if k == "a"
    ));
    assert!(matches!(
        edit_yaml(
            r#"{"a": 1}"#,
            &["a".into(), "b".into()],
            Some(&json!(2))
        ),
        Err(YamlEditError::Conflict(k)) if k == "a"
    ));

    // 未闭合流式集合、括号错配、根级流式映射后的多余内容均返回 Parse 错误
    for bad in [
        "{a: 1\n",
        "{a: 1}\nextra: 2\n",
        "providers: { a: [1, 2 }\n",
        "providers: { a: \"unclosed }\n",
        "list: [1, 2\nother: 3\n",
    ] {
        assert!(
            matches!(
                edit_yaml(bad, &["providers".into(), "x".into()], Some(&json!(1))),
                Err(YamlEditError::Parse(_))
            ),
            "expected Parse error for: {bad:?}"
        );
    }
}

#[test]
fn allows_tabs_inside_block_scalar_content_while_rejecting_tab_indentation() {
    let with_block_tab = "script: |\n  echo start\n  \techo indented\ntheme: light\n";
    let edited = edit_yaml(with_block_tab, &["theme".into()], Some(&json!("dark")))
        .expect("tab inside block scalar content is valid");
    assert_eq!(edited, with_block_tab.replace("light", "dark"));

    let bad_indent = "theme:\n\tmode: dark\n";
    assert!(matches!(
        edit_yaml(
            bad_indent,
            &["theme".into(), "mode".into()],
            Some(&json!("light"))
        ),
        Err(YamlEditError::Parse(_))
    ));
}
