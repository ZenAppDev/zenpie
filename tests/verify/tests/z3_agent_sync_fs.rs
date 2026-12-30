#![forbid(unsafe_code)]

use std::fs;

use zenpie_agent::edit::edit_jsonc;
use zenpie_agent::{SyncError, SyncExecutor};
use zenpie_api::{AgentOwnershipMode, AgentSyncPolicy};
use zenpie_decl::{KeyEdit, StructuredFormat, SyncOp, SyncPlan};
use zenpie_gateway::gateway::agents::sync::baseline::{
    TakeoverBaseline, capture_takeover_baseline_with_caps, load_takeover_baseline,
    merge_disabled_dimensions_from_baseline, merge_takeover_baseline_into_unsync_preview,
};
use zenpie_host::Capabilities;
use zenpie_host::wasm::FsLocalProbe;
use zenpie_verify::TempDir;
use zenpie_x::json::json;

#[test]
fn agent_ownership_defaults_to_private() {
    assert_eq!(AgentOwnershipMode::default(), AgentOwnershipMode::Private);
    let policy: AgentSyncPolicy =
        zenpie_x::json::from_str("{}").expect("deserialize default policy");
    assert_eq!(policy.mode, AgentOwnershipMode::Private);
}

#[test]
fn a_new_agent_keeps_asking_for_permission_and_a_saved_one_keeps_its_setting() {
    assert!(!AgentSyncPolicy::default().yolo_mode);
    assert!(!zenpie_api::AgentSyncPolicyDto::default().yolo_mode);
    let saved = r#"{"mode":"merge"}"#;
    let local: AgentSyncPolicy = zenpie_x::json::from_str(saved).expect("local policy");
    let remote: zenpie_api::AgentSyncPolicyDto =
        zenpie_x::json::from_str(saved).expect("remote policy");
    assert!(
        local.yolo_mode && remote.yolo_mode,
        "a file written before the field existed meant `on`"
    );
}

#[test]
fn removing_the_last_added_key_gives_back_the_original_file() {
    let keys = |k: &str| vec!["env".to_string(), k.to_string()];
    for original in [
        "{\n  // by hand\n  \"theme\": \"dark\",\n  \"model\": \"old\"\n}\n",
        "{\n  \"env\": {\n    // mine\n  }\n}\n",
        "{\n  \"env\": {\n    \"MINE\": \"1\"\n  }\n}\n",
    ] {
        let mut text = original.to_string();
        for k in ["A", "B"] {
            text = edit_jsonc(&text, &keys(k), Some(&json!("1"))).expect("add");
        }
        for k in ["A", "B"] {
            text = edit_jsonc(&text, &keys(k), None).expect("remove");
        }
        assert_eq!(text, original);
    }
}

#[test]
fn sync_executor_preserves_jsonc_comments_blocks_stale_and_wrong_digest() {
    let tmp = TempDir::new("agent-sync");
    let home = tmp.path().join("home");
    let snapshots = tmp.path().join("snapshots");
    fs::create_dir_all(home.join(".tool")).expect("create tool dir");

    let cfg_path = home.join(".tool/settings.json");
    let original = "// user comment must survive\n{\n  \"userOwned\": \"keep-me\",\n  \"model\": \"old-model\"\n}\n";
    fs::write(&cfg_path, original).expect("write initial jsonc");

    let probe = FsLocalProbe::new(&home);
    let exec = SyncExecutor::new(probe, &snapshots);
    let mut caps = Capabilities::default();
    caps.agent_paths.push("$HOME/.tool/**".to_string());

    let plan = SyncPlan::new("agent-test").push(SyncOp::EditStructured {
        path: "$HOME/.tool/settings.json".to_string(),
        format: StructuredFormat::Jsonc,
        edits: vec![KeyEdit {
            keys: vec!["model".to_string()],
            value: Some(json!("gpt-5")),
        }],
    });

    let preview = exec.preview(&plan, &caps).expect("preview sync");
    assert_eq!(preview.changes.len(), 1);
    let after_text = preview.changes[0].after.as_deref().expect("after text");
    assert!(
        after_text.contains("// user comment must survive"),
        "JSONC comment lost: {after_text}"
    );
    assert!(
        after_text.contains("\"userOwned\": \"keep-me\""),
        "unmanaged key lost: {after_text}"
    );
    assert!(after_text.contains("\"gpt-5\""));

    assert!(
        matches!(
            exec.apply(&preview, "wrong-digest"),
            Err(SyncError::ConfirmMismatch)
        ),
        "mismatched confirmation digest must be rejected"
    );

    fs::write(
        &cfg_path,
        "// external edit during review\n{\n  \"userOwned\": \"edited-by-user\",\n  \"model\": \"old-model\"\n}\n",
    )
    .expect("simulate concurrent user edit");
    assert!(
        matches!(
            exec.apply(&preview, &preview.digest),
            Err(SyncError::Stale(_))
        ),
        "concurrent disk drift must trigger SyncError::Stale instead of clobbering"
    );

    let fresh = exec
        .preview(&plan, &caps)
        .expect("fresh preview after user edit");
    let snap_id = exec
        .apply(&fresh, &fresh.digest)
        .expect("apply fresh preview");
    assert!(!snap_id.is_empty());
    let final_disk = fs::read_to_string(&cfg_path).expect("read final disk config");
    assert!(final_disk.contains("// external edit during review"));
    assert!(final_disk.contains("\"edited-by-user\""));
    assert!(final_disk.contains("\"gpt-5\""));
    assert!(
        fs::read_dir(&snapshots)
            .expect("snapshots dir")
            .next()
            .is_some(),
        "snapshot backup must exist before/after apply"
    );
}

#[test]
fn sync_executor_rejects_ungranted_path_and_symlink_escape() {
    let tmp = TempDir::new("agent-escape");
    let home = tmp.path().join("home");
    let snapshots = tmp.path().join("snapshots");
    let outside = tmp.path().join("outside-secret.txt");
    fs::create_dir_all(home.join(".tool")).expect("create tool dir");
    fs::write(&outside, "do-not-touch").expect("write outside file");

    let probe = FsLocalProbe::new(&home);
    let exec = SyncExecutor::new(probe, &snapshots);
    let mut caps = Capabilities::default();
    caps.agent_paths.push("$HOME/.tool/**".to_string());

    let denied_plan = SyncPlan::new("agent-test").push(SyncOp::ManageOwnedFile {
        path: "$HOME/.ssh/authorized_keys".to_string(),
        content: Some("ssh-ed25519 evil".to_string()),
    });
    assert!(
        matches!(exec.preview(&denied_plan, &caps), Err(SyncError::Denied(_))),
        "write outside caps.agent_paths must be denied"
    );

    #[cfg(unix)]
    {
        let link_path = home.join(".tool/escape.json");
        std::os::unix::fs::symlink(&outside, &link_path).expect("create symlink");
        let symlink_plan = SyncPlan::new("agent-test").push(SyncOp::ManageOwnedFile {
            path: "$HOME/.tool/escape.json".to_string(),
            content: Some("overwritten".to_string()),
        });
        assert!(
            exec.preview(&symlink_plan, &caps).is_err(),
            "symlink target inside allowed path must be rejected"
        );
        assert_eq!(
            fs::read_to_string(&outside).expect("read outside"),
            "do-not-touch",
            "outside file must remain untouched"
        );
    }
}

#[test]
fn takeover_baseline_capture_and_unsync_restores_user_rules_and_jsonc() {
    let tmp = TempDir::new("agent-baseline");
    let home = tmp.path().join("home");
    let data_dir = tmp.path().join("data");
    let snapshots = data_dir.join("snapshots");
    fs::create_dir_all(home.join(".tool")).expect("create tool dir");
    fs::create_dir_all(&data_dir).expect("create data dir");

    let rules_path = home.join(".tool/AGENTS.md");
    let orig_rules = "# My Personal Rules\nAlways keep code minimal.\n";
    fs::write(&rules_path, orig_rules).expect("write original rules");

    let cfg_path = home.join(".tool/settings.json");
    let orig_cfg = "// keep user comment\n{\n  \"theme\": \"solarized\",\n  \"model\": \"user-local-model\"\n}\n";
    fs::write(&cfg_path, orig_cfg).expect("write original jsonc");

    let probe = FsLocalProbe::new(&home);
    let exec = SyncExecutor::new(probe, &snapshots);
    let mut caps = Capabilities::default();
    caps.agent_paths.push("$HOME/.tool/**".to_string());

    let takeover_plan = SyncPlan::new("agent-demo")
        .push(SyncOp::EditManagedMarkdown {
            path: "$HOME/.tool/AGENTS.md".to_string(),
            body: Some("Managed by ZenPie".to_string()),
        })
        .push(SyncOp::EditStructured {
            path: "$HOME/.tool/settings.json".to_string(),
            format: StructuredFormat::Jsonc,
            edits: vec![KeyEdit {
                keys: vec!["model".to_string()],
                value: Some(json!("zenpie/route-default")),
            }],
        });

    let takeover_preview = exec
        .preview(&takeover_plan, &caps)
        .expect("preview takeover");
    capture_takeover_baseline_with_caps(
        &data_dir,
        "agent-demo",
        &takeover_preview,
        &["$HOME/.tool/AGENTS.md".to_string()],
        None,
    )
    .expect("capture baseline");
    exec.apply(&takeover_preview, &takeover_preview.digest)
        .expect("apply takeover");

    let managed_rules = fs::read_to_string(&rules_path).expect("read taken-over rules");
    assert!(managed_rules.contains("Managed by ZenPie"));

    let baseline = load_takeover_baseline(&data_dir, "agent-demo").expect("baseline persisted");
    let unsync_plan = SyncPlan::new("agent-demo")
        .push(SyncOp::EditManagedMarkdown {
            path: "$HOME/.tool/AGENTS.md".to_string(),
            body: None,
        })
        .push(SyncOp::EditStructured {
            path: "$HOME/.tool/settings.json".to_string(),
            format: StructuredFormat::Jsonc,
            edits: vec![KeyEdit {
                keys: vec!["model".to_string()],
                value: None,
            }],
        });
    let unsync_preview = exec.preview(&unsync_plan, &caps).expect("preview unsync");
    let merged = merge_takeover_baseline_into_unsync_preview(unsync_preview, &baseline);
    exec.apply(&merged, &merged.digest)
        .expect("apply unsync with baseline");

    assert_eq!(
        fs::read_to_string(&rules_path).expect("read restored rules"),
        orig_rules,
        "original user rules must be restored byte-for-byte after unsync"
    );
    let restored_cfg = fs::read_to_string(&cfg_path).expect("read restored jsonc");
    assert!(restored_cfg.contains("// keep user comment"));
    assert!(restored_cfg.contains("\"theme\": \"solarized\""));
    assert!(!restored_cfg.contains("zenpie/route-default"));
}

#[test]
fn turning_off_restores_user_relay_settings_and_clears_plugin_leftovers() {
    let cases = [
        (
            "merge-with-jsonc-comment",
            AgentOwnershipMode::Merge,
            "// personal claude relay\n{\n  \"theme\": \"dark\",\n  \"model\": \"opus\",\n  \"env\": {\n    \"ANTHROPIC_BASE_URL\": \"https://relay.example.com\",\n    \"ANTHROPIC_AUTH_TOKEN\": \"sk-test-relay-not-real\",\n    \"MY_OWN\": \"1\"\n  }\n}\n",
        ),
        (
            "full-takeover-relay-fixture",
            AgentOwnershipMode::FullTakeover,
            "{\n  \"theme\": \"dark\",\n  \"model\": \"opus\",\n  \"env\": {\n    \"ANTHROPIC_BASE_URL\": \"https://relay.example.com\",\n    \"ANTHROPIC_AUTH_TOKEN\": \"sk-test-relay-not-real\",\n    \"MY_OWN\": \"1\"\n  }\n}",
        ),
    ];

    for (label, mode, before) in cases {
        let tmp = TempDir::new(&format!("relay-roundtrip-{label}"));
        let home = tmp.path().join("home");
        let data_dir = tmp.path().join("data");
        let snapshots = data_dir.join("snapshots");
        fs::create_dir_all(home.join(".claude")).expect("create .claude dir");
        fs::create_dir_all(&data_dir).expect("create data dir");

        let cfg_path = home.join(".claude/settings.json");
        fs::write(&cfg_path, before).expect("write initial settings");

        let probe = FsLocalProbe::new(&home);
        let exec = SyncExecutor::new(probe, &snapshots);
        let mut caps = Capabilities::default();
        caps.agent_paths.push("$HOME/.claude/**".to_string());

        let first_sync = SyncPlan::new("agent-claude").push(SyncOp::EditStructured {
            path: "$HOME/.claude/settings.json".to_string(),
            format: StructuredFormat::Jsonc,
            edits: vec![
                KeyEdit {
                    keys: vec!["model".to_string()],
                    value: Some(json!("zenpie/claude-sonnet-4-6")),
                },
                KeyEdit {
                    keys: vec!["env".to_string(), "ANTHROPIC_BASE_URL".to_string()],
                    value: Some(json!("http://127.0.0.1:4625")),
                },
                KeyEdit {
                    keys: vec!["env".to_string(), "ANTHROPIC_AUTH_TOKEN".to_string()],
                    value: Some(json!("zpk_fake_test_key")),
                },
                KeyEdit {
                    keys: vec!["env".to_string(), "ANTHROPIC_MODEL".to_string()],
                    value: Some(json!("zenpie/claude-sonnet-4-6")),
                },
                KeyEdit {
                    keys: vec![
                        "modelSettings".to_string(),
                        "zenpie/claude-sonnet-4-6".to_string(),
                        "effortLevel".to_string(),
                    ],
                    value: Some(json!("high")),
                },
            ],
        });
        let first_preview = exec
            .preview(&first_sync, &caps)
            .expect("preview first sync");
        assert_ne!(mode, AgentOwnershipMode::Private);
        capture_takeover_baseline_with_caps(&data_dir, "agent-claude", &first_preview, &[], None)
            .expect("capture first baseline");
        exec.apply(&first_preview, &first_preview.digest)
            .expect("apply first sync");

        let second_sync = SyncPlan::new("agent-claude").push(SyncOp::EditStructured {
            path: "$HOME/.claude/settings.json".to_string(),
            format: StructuredFormat::Jsonc,
            edits: vec![
                KeyEdit {
                    keys: vec!["model".to_string()],
                    value: Some(json!("zenpie/claude-opus-4-6")),
                },
                KeyEdit {
                    keys: vec!["env".to_string(), "ANTHROPIC_MODEL".to_string()],
                    value: Some(json!("zenpie/claude-opus-4-6")),
                },
                KeyEdit {
                    keys: vec![
                        "modelSettings".to_string(),
                        "zenpie/claude-opus-4-6".to_string(),
                        "effortLevel".to_string(),
                    ],
                    value: Some(json!("high")),
                },
            ],
        });
        let second_preview = exec
            .preview(&second_sync, &caps)
            .expect("preview second sync");
        capture_takeover_baseline_with_caps(&data_dir, "agent-claude", &second_preview, &[], None)
            .expect("capture second baseline idempotently");
        exec.apply(&second_preview, &second_preview.digest)
            .expect("apply second sync");

        let baseline =
            load_takeover_baseline(&data_dir, "agent-claude").expect("baseline must be persisted");

        let unsync_plan = SyncPlan::new("agent-claude").push(SyncOp::EditStructured {
            path: "$HOME/.claude/settings.json".to_string(),
            format: StructuredFormat::Jsonc,
            edits: vec![
                KeyEdit {
                    keys: vec!["model".to_string()],
                    value: None,
                },
                KeyEdit {
                    keys: vec!["env".to_string(), "ANTHROPIC_BASE_URL".to_string()],
                    value: None,
                },
                KeyEdit {
                    keys: vec!["env".to_string(), "ANTHROPIC_AUTH_TOKEN".to_string()],
                    value: None,
                },
                KeyEdit {
                    keys: vec!["env".to_string(), "ANTHROPIC_MODEL".to_string()],
                    value: None,
                },
            ],
        });
        let unsync_preview = exec.preview(&unsync_plan, &caps).expect("preview unsync");
        let merged = merge_takeover_baseline_into_unsync_preview(unsync_preview, &baseline);
        exec.apply(&merged, &merged.digest)
            .expect("apply merged unsync");

        let after = fs::read_to_string(&cfg_path).expect("read restored settings");
        assert_eq!(
            after, before,
            "case {label}: turning off takeover must restore original settings byte-for-byte"
        );
        assert!(!after.contains("modelSettings"));
        assert!(!after.contains("ANTHROPIC_MODEL"));
    }
}

#[test]
fn turning_off_minimal_settings_leaves_no_empty_env_or_model_settings() {
    let cases = [
        (
            "no-env-no-model",
            "{\n  // written by hand, must survive\n  \"theme\": \"dark\"\n}\n",
        ),
        (
            "settings-before-fixture",
            "{\n  // written by hand, must survive\n  \"theme\": \"dark\",\n  \"model\": \"claude-old\"\n}",
        ),
    ];

    for (label, before) in cases {
        let tmp = TempDir::new(&format!("minimal-roundtrip-{label}"));
        let home = tmp.path().join("home");
        let data_dir = tmp.path().join("data");
        let snapshots = data_dir.join("snapshots");
        fs::create_dir_all(home.join(".claude")).expect("create .claude dir");
        fs::create_dir_all(&data_dir).expect("create data dir");

        let cfg_path = home.join(".claude/settings.json");
        fs::write(&cfg_path, before).expect("write initial settings");

        let probe = FsLocalProbe::new(&home);
        let exec = SyncExecutor::new(probe, &snapshots);
        let mut caps = Capabilities::default();
        caps.agent_paths.push("$HOME/.claude/**".to_string());

        let sync_plan = SyncPlan::new("agent-claude").push(SyncOp::EditStructured {
            path: "$HOME/.claude/settings.json".to_string(),
            format: StructuredFormat::Jsonc,
            edits: vec![
                KeyEdit {
                    keys: vec!["model".to_string()],
                    value: Some(json!("zenpie/claude-sonnet-4-6")),
                },
                KeyEdit {
                    keys: vec!["env".to_string(), "ANTHROPIC_BASE_URL".to_string()],
                    value: Some(json!("http://127.0.0.1:4625")),
                },
                KeyEdit {
                    keys: vec!["env".to_string(), "ANTHROPIC_AUTH_TOKEN".to_string()],
                    value: Some(json!("zpk_fake_test_key")),
                },
                KeyEdit {
                    keys: vec![
                        "modelSettings".to_string(),
                        "zenpie/claude-sonnet-4-6".to_string(),
                        "effortLevel".to_string(),
                    ],
                    value: Some(json!("high")),
                },
            ],
        });
        let sync_preview = exec.preview(&sync_plan, &caps).expect("preview sync");
        capture_takeover_baseline_with_caps(&data_dir, "agent-claude", &sync_preview, &[], None)
            .expect("capture baseline");
        exec.apply(&sync_preview, &sync_preview.digest)
            .expect("apply sync");

        let baseline =
            load_takeover_baseline(&data_dir, "agent-claude").expect("baseline must exist");

        let unsync_plan = SyncPlan::new("agent-claude").push(SyncOp::EditStructured {
            path: "$HOME/.claude/settings.json".to_string(),
            format: StructuredFormat::Jsonc,
            edits: vec![
                KeyEdit {
                    keys: vec!["model".to_string()],
                    value: None,
                },
                KeyEdit {
                    keys: vec!["env".to_string(), "ANTHROPIC_BASE_URL".to_string()],
                    value: None,
                },
                KeyEdit {
                    keys: vec!["env".to_string(), "ANTHROPIC_AUTH_TOKEN".to_string()],
                    value: None,
                },
            ],
        });
        let unsync_preview = exec.preview(&unsync_plan, &caps).expect("preview unsync");
        let merged = merge_takeover_baseline_into_unsync_preview(unsync_preview, &baseline);
        exec.apply(&merged, &merged.digest)
            .expect("apply merged unsync");

        let after = fs::read_to_string(&cfg_path).expect("read restored settings");
        assert_eq!(
            after, before,
            "case {label}: minimal settings must be restored without empty env or modelSettings"
        );
        assert!(!after.contains("\"env\""));
        assert!(!after.contains("modelSettings"));
    }
}

#[test]
fn old_takeover_baseline_json_deserializes_backward_compatibly() {
    let tmp = TempDir::new("legacy-baseline");
    let home = tmp.path().join("home");
    let snapshots = tmp.path().join("snapshots");
    fs::create_dir_all(home.join(".claude")).expect("create .claude dir");
    let cfg_path = home.join(".claude.json");
    fs::write(&cfg_path, "{\n  \"mcpServers\": {\n    \"zenpie\": { \"url\": \"http://127.0.0.1:4625/mcp\" }\n  }\n}\n")
        .expect("write claude json");

    let legacy_json = json!({
        "schema_version": 1,
        "plugin_id": "agent-claude",
        "captured_at": 1700000000u64,
        "removed_mcp_entries": [
            {
                "path": "$HOME/.claude.json",
                "real": cfg_path.display().to_string(),
                "keys": ["mcpServers", "user-local"],
                "value": { "command": "npx", "args": ["my-mcp"] }
            }
        ]
    });
    let baseline: TakeoverBaseline =
        zenpie_x::json::from_value(legacy_json).expect("legacy baseline json must deserialize");
    assert!(!baseline.is_empty());
    assert_eq!(baseline.removed_mcp_entries.len(), 1);

    let probe = FsLocalProbe::new(&home);
    let exec = SyncExecutor::new(probe, &snapshots);
    let mut caps = Capabilities::default();
    caps.agent_paths.push("$HOME/.claude.json".to_string());

    let unsync_plan = SyncPlan::new("agent-claude").push(SyncOp::EditStructured {
        path: "$HOME/.claude.json".to_string(),
        format: StructuredFormat::Jsonc,
        edits: vec![KeyEdit {
            keys: vec!["mcpServers".to_string(), "zenpie".to_string()],
            value: None,
        }],
    });
    let unsync_preview = exec.preview(&unsync_plan, &caps).expect("preview unsync");
    let merged = merge_takeover_baseline_into_unsync_preview(unsync_preview, &baseline);
    exec.apply(&merged, &merged.digest)
        .expect("apply legacy baseline merge");

    let after = fs::read_to_string(&cfg_path).expect("read restored claude json");
    assert!(after.contains("\"user-local\""));
    assert!(!after.contains("\"zenpie\""));
}

#[test]
fn disabled_dimension_restore_keeps_active_takeover_structured_edits_intact() {
    let tmp = TempDir::new("disabled-dimension-restore");
    let home = tmp.path().join("home");
    let data_dir = tmp.path().join("data");
    let snapshots = data_dir.join("snapshots");
    fs::create_dir_all(home.join(".tool")).expect("create .tool dir");
    fs::create_dir_all(&data_dir).expect("create data dir");

    let cfg_path = home.join(".tool/settings.json");
    let before = "{\n  \"model\": \"opus\",\n  \"env\": {\n    \"ANTHROPIC_BASE_URL\": \"https://relay.example.com\"\n  },\n  \"mcpServers\": {\n    \"user-mcp\": { \"url\": \"https://mcp.example.com\" }\n  }\n}\n";
    fs::write(&cfg_path, before).expect("write initial settings");

    let probe = FsLocalProbe::new(&home);
    let exec = SyncExecutor::new(probe, &snapshots);
    let mut caps = Capabilities::default();
    caps.agent_paths.push("$HOME/.tool/**".to_string());

    let full_takeover = SyncPlan::new("agent-demo").push(SyncOp::EditStructured {
        path: "$HOME/.tool/settings.json".to_string(),
        format: StructuredFormat::Jsonc,
        edits: vec![
            KeyEdit {
                keys: vec!["model".to_string()],
                value: Some(json!("zenpie/sonnet")),
            },
            KeyEdit {
                keys: vec!["env".to_string(), "ANTHROPIC_BASE_URL".to_string()],
                value: Some(json!("http://127.0.0.1:4625")),
            },
            KeyEdit {
                keys: vec!["mcpServers".to_string(), "user-mcp".to_string()],
                value: None,
            },
            KeyEdit {
                keys: vec!["mcpServers".to_string(), "zenpie".to_string()],
                value: Some(json!({ "url": "http://127.0.0.1:4625/mcp" })),
            },
        ],
    });
    let takeover_preview = exec
        .preview(&full_takeover, &caps)
        .expect("preview full takeover");
    capture_takeover_baseline_with_caps(&data_dir, "agent-demo", &takeover_preview, &[], None)
        .expect("capture baseline");
    exec.apply(&takeover_preview, &takeover_preview.digest)
        .expect("apply full takeover");

    let baseline = load_takeover_baseline(&data_dir, "agent-demo").expect("baseline exists");
    let resync_in_merge = SyncPlan::new("agent-demo").push(SyncOp::EditStructured {
        path: "$HOME/.tool/settings.json".to_string(),
        format: StructuredFormat::Jsonc,
        edits: vec![KeyEdit {
            keys: vec!["model".to_string()],
            value: Some(json!("zenpie/sonnet")),
        }],
    });
    let preview = exec
        .preview(&resync_in_merge, &caps)
        .expect("preview resync");
    let merged = merge_disabled_dimensions_from_baseline(
        preview,
        &baseline,
        true,
        true,
        true,
        true,
        &[],
        true,
    );
    exec.apply(&merged, &merged.digest)
        .expect("apply merge-mode container restore");

    let after = fs::read_to_string(&cfg_path).expect("read settings after merge restore");
    assert!(
        after.contains("\"user-mcp\""),
        "removed MCP container entry must be restored in merge mode: {after}"
    );
    assert!(
        after.contains("\"zenpie/sonnet\""),
        "active takeover model must stay synced while taken over: {after}"
    );
    assert!(
        after.contains("http://127.0.0.1:4625"),
        "active takeover gateway URL must stay synced while taken over: {after}"
    );
}

#[test]
fn turning_off_preserves_mid_takeover_edits_null_values_and_cleans_toml_yaml_parents() {
    let tmp = TempDir::new("structured-edges");
    let home = tmp.path().join("home");
    let data_dir = tmp.path().join("data");
    let snapshots = data_dir.join("snapshots");
    fs::create_dir_all(home.join(".tool")).expect("create .tool dir");
    fs::create_dir_all(&data_dir).expect("create data dir");

    let json_path = home.join(".tool/settings.json");
    let json_before = "{\n  \"theme\": \"dark\",\n  \"model\": null\n}\n";
    fs::write(&json_path, json_before).expect("write json");

    let toml_path = home.join(".tool/config.toml");
    let toml_before = "model = \"o3\"\n";
    fs::write(&toml_path, toml_before).expect("write toml");

    let yaml_path = home.join(".tool/config.yaml");
    let yaml_before = "model: gpt-4o\n";
    fs::write(&yaml_path, yaml_before).expect("write yaml");

    let probe = FsLocalProbe::new(&home);
    let exec = SyncExecutor::new(probe, &snapshots);
    let mut caps = Capabilities::default();
    caps.agent_paths.push("$HOME/.tool/**".to_string());

    let sync_plan = SyncPlan::new("agent-multi")
        .push(SyncOp::EditStructured {
            path: "$HOME/.tool/settings.json".to_string(),
            format: StructuredFormat::Jsonc,
            edits: vec![KeyEdit {
                keys: vec!["model".to_string()],
                value: Some(json!("zenpie/sonnet")),
            }],
        })
        .push(SyncOp::EditStructured {
            path: "$HOME/.tool/config.toml".to_string(),
            format: StructuredFormat::Toml,
            edits: vec![
                KeyEdit {
                    keys: vec!["model".to_string()],
                    value: Some(json!("zenpie/codex")),
                },
                KeyEdit {
                    keys: vec![
                        "model_settings".to_string(),
                        "zenpie".to_string(),
                        "effort".to_string(),
                    ],
                    value: Some(json!("high")),
                },
            ],
        })
        .push(SyncOp::EditStructured {
            path: "$HOME/.tool/config.yaml".to_string(),
            format: StructuredFormat::Yaml,
            edits: vec![
                KeyEdit {
                    keys: vec!["model".to_string()],
                    value: Some(json!("zenpie/goose")),
                },
                KeyEdit {
                    keys: vec![
                        "modelSettings".to_string(),
                        "zenpie".to_string(),
                        "effort".to_string(),
                    ],
                    value: Some(json!("high")),
                },
            ],
        });

    let sync_preview = exec.preview(&sync_plan, &caps).expect("preview sync");
    capture_takeover_baseline_with_caps(&data_dir, "agent-multi", &sync_preview, &[], None)
        .expect("capture baseline");
    exec.apply(&sync_preview, &sync_preview.digest)
        .expect("apply sync");

    let edited_json = fs::read_to_string(&json_path)
        .expect("read synced json")
        .replace("\"dark\"", "\"light\"");
    fs::write(&json_path, edited_json).expect("simulate user edit during takeover");

    let baseline = load_takeover_baseline(&data_dir, "agent-multi").expect("baseline exists");
    let unsync_plan = SyncPlan::new("agent-multi")
        .push(SyncOp::EditStructured {
            path: "$HOME/.tool/settings.json".to_string(),
            format: StructuredFormat::Jsonc,
            edits: vec![KeyEdit {
                keys: vec!["model".to_string()],
                value: None,
            }],
        })
        .push(SyncOp::EditStructured {
            path: "$HOME/.tool/config.toml".to_string(),
            format: StructuredFormat::Toml,
            edits: vec![KeyEdit {
                keys: vec!["model".to_string()],
                value: None,
            }],
        })
        .push(SyncOp::EditStructured {
            path: "$HOME/.tool/config.yaml".to_string(),
            format: StructuredFormat::Yaml,
            edits: vec![KeyEdit {
                keys: vec!["model".to_string()],
                value: None,
            }],
        });

    let unsync_preview = exec.preview(&unsync_plan, &caps).expect("preview unsync");
    let merged = merge_takeover_baseline_into_unsync_preview(unsync_preview, &baseline);
    exec.apply(&merged, &merged.digest)
        .expect("apply merged unsync");

    assert_eq!(
        fs::read_to_string(&json_path).expect("read restored json"),
        "{\n  \"theme\": \"light\",\n  \"model\": null\n}\n"
    );
    let toml_after = fs::read_to_string(&toml_path).expect("read restored toml");
    assert_eq!(toml_after, toml_before);
    assert!(!toml_after.contains("model_settings"));

    let yaml_after = fs::read_to_string(&yaml_path).expect("read restored yaml");
    assert_eq!(yaml_after, yaml_before);
    assert!(!yaml_after.contains("modelSettings"));
}

fn push_uleb128(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn push_sleb128_i64(out: &mut Vec<u8>, mut value: i64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        let done = (value == 0 && (byte & 0x40) == 0) || (value == -1 && (byte & 0x40) != 0);
        if done {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn wasm_section(id: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![id];
    push_uleb128(&mut out, body.len() as u64);
    out.extend_from_slice(body);
    out
}

fn wasm_name(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    push_uleb128(&mut out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
    out
}

fn build_preview_agent_wasm(
    list_json: &[u8],
    plan_sync_json: &[u8],
    plan_unsync_json: &[u8],
) -> Vec<u8> {
    let pack = |ptr: u32, len: usize| -> i64 { (((ptr as u64) << 32) | (len as u64)) as i64 };
    let empty_json = b"{}";

    let ptr_list: u32 = 0x2000;
    let ptr_sync: u32 = 0x3000;
    let ptr_unsync: u32 = 0x4000;
    let ptr_empty: u32 = 0x5000;

    let mut custom = wasm_name("zenpie:abi");
    custom.extend_from_slice(
        br#"{"abi":"1.1","wit":"zenpie:plugin@1.1.0","worlds":["agent-plugin"]}"#,
    );

    // Types:
    // 0: (i32, i32) -> i32  (zenpie_alloc)
    // 1: (i32, i32, i32) -> ()  (zenpie_free)
    // 2: (i32, i32) -> i64  (WIT plugin exports)
    let types = vec![
        3, // count
        0x60, 2, 0x7f, 0x7f, 1, 0x7f, // type 0
        0x60, 3, 0x7f, 0x7f, 0x7f, 0, // type 1
        0x60, 2, 0x7f, 0x7f, 1, 0x7e, // type 2
    ];

    // Functions: 0=alloc, 1=free, 2=ret_empty, 3=ret_list, 4=ret_sync, 5=ret_unsync
    let funcs = vec![6, 0, 1, 2, 2, 2, 2];
    let memory = vec![1, 0, 1]; // 1 page (64 KiB)

    let export_entries: &[(&str, u8, u32)] = &[
        ("memory", 2, 0),
        ("zenpie_alloc", 0, 0),
        ("zenpie_free", 0, 1),
        ("zenpie:plugin/ui-decl@1.1.0#describe", 0, 2),
        ("zenpie:plugin/ui-decl@1.1.0#render-view", 0, 2),
        ("zenpie:plugin/ui-decl@1.1.0#invoke-action", 0, 2),
        ("zenpie:plugin/agent@1.1.0#detect", 0, 2),
        ("zenpie:plugin/agent@1.1.0#list-agents", 0, 3),
        ("zenpie:plugin/agent@1.1.0#plan-sync", 0, 4),
        ("zenpie:plugin/agent@1.1.0#plan-unsync", 0, 5),
    ];
    let mut exports = Vec::new();
    push_uleb128(&mut exports, export_entries.len() as u64);
    for (name, kind, idx) in export_entries {
        exports.extend_from_slice(&wasm_name(name));
        exports.push(*kind);
        push_uleb128(&mut exports, u64::from(*idx));
    }

    let body_i32_const = |v: i64| -> Vec<u8> {
        let mut expr = vec![0, 0x41]; // 0 locals, i32.const
        push_sleb128_i64(&mut expr, v);
        expr.push(0x0b);
        let mut out = Vec::new();
        push_uleb128(&mut out, expr.len() as u64);
        out.extend_from_slice(&expr);
        out
    };
    let body_i64_const = |v: i64| -> Vec<u8> {
        let mut expr = vec![0, 0x42]; // 0 locals, i64.const
        push_sleb128_i64(&mut expr, v);
        expr.push(0x0b);
        let mut out = Vec::new();
        push_uleb128(&mut out, expr.len() as u64);
        out.extend_from_slice(&expr);
        out
    };

    let mut code = vec![6];
    code.extend_from_slice(&body_i32_const(0x6000)); // alloc -> scratch at 0x6000
    code.extend_from_slice(&[2, 0, 0x0b]); // free -> no-op
    code.extend_from_slice(&body_i64_const(pack(ptr_empty, empty_json.len())));
    code.extend_from_slice(&body_i64_const(pack(ptr_list, list_json.len())));
    code.extend_from_slice(&body_i64_const(pack(ptr_sync, plan_sync_json.len())));
    code.extend_from_slice(&body_i64_const(pack(ptr_unsync, plan_unsync_json.len())));

    let segments: &[(u32, &[u8])] = &[
        (ptr_list, list_json),
        (ptr_sync, plan_sync_json),
        (ptr_unsync, plan_unsync_json),
        (ptr_empty, empty_json),
    ];
    let mut data = Vec::new();
    push_uleb128(&mut data, segments.len() as u64);
    for (offset, bytes) in segments {
        data.push(0); // memory 0 active segment
        data.push(0x41); // i32.const
        push_sleb128_i64(&mut data, i64::from(*offset));
        data.push(0x0b);
        push_uleb128(&mut data, bytes.len() as u64);
        data.extend_from_slice(bytes);
    }

    let mut wasm = b"\0asm\x01\0\0\0".to_vec();
    wasm.extend_from_slice(&wasm_section(0, &custom));
    wasm.extend_from_slice(&wasm_section(1, &types));
    wasm.extend_from_slice(&wasm_section(3, &funcs));
    wasm.extend_from_slice(&wasm_section(5, &memory));
    wasm.extend_from_slice(&wasm_section(7, &exports));
    wasm.extend_from_slice(&wasm_section(10, &code));
    wasm.extend_from_slice(&wasm_section(11, &data));
    wasm
}

#[tokio::test]
async fn preview_agent_changes_writes_nothing_and_creates_no_gateway_key() {
    use std::net::SocketAddr;
    use zenpie_agent::LocalHost;
    use zenpie_client::AdminClient;
    use zenpie_gateway::gateway::agents::sync::preview_agent_changes;
    use zenpie_gateway::gateway::{GatewayOptions, start};
    use zenpie_x::dirs::Dirs;

    let tmp = TempDir::new("preview-zero-write");
    let home = tmp.path().join("home");
    let desktop_dir = tmp.path().join("desktop");
    let config_dir = tmp.path().join("config");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(home.join(".tool")).expect("create tool dir");
    fs::create_dir_all(&config_dir).expect("create config dir");
    fs::create_dir_all(&data_dir).expect("create data dir");

    let cfg_path = home.join(".tool/settings.json");
    let original_settings = "{\n  \"theme\": \"dark\",\n  \"model\": \"user-original\"\n}\n";
    fs::write(&cfg_path, original_settings).expect("write initial settings");

    let plugin_id = "agent-preview-test";
    let plugin_dir = desktop_dir.join("plugins").join(plugin_id);
    fs::create_dir_all(&plugin_dir).expect("create plugin dir");

    let manifest = r#"
schema_version = 1
id = "agent-preview-test"
name = "Preview Test Agent"
version = "0.0.1"
abi_version = "1.1"
kind = "wasm"
activation = "lazy"
min_host_version = "0.0.1"
repository = "https://example.com/agent-preview-test"
license = "MIT"
description = "Synthetic agent plugin for preview_agent_changes zero-write verification."

[[modules]]
slot = "agent"
name = "agent"
cardinality = "multi"

[capabilities]
agent_paths = ["$HOME/.tool/**"]
"#;
    let list_json = zenpie_x::json::to_vec(&json!([
        {
            "id": "preview-agent",
            "name": "Preview Test Agent",
            "capabilities": {
                "supports_models": true,
                "supports_mcp": false,
                "supports_skills": false,
                "supports_rules": false
            }
        }
    ]))
    .expect("encode list-agents");
    let plan_sync_json =
        zenpie_x::json::to_vec(&SyncPlan::new(plugin_id).push(SyncOp::EditStructured {
            path: "$HOME/.tool/settings.json".to_string(),
            format: StructuredFormat::Jsonc,
            edits: vec![KeyEdit {
                keys: vec!["model".to_string()],
                value: Some(json!("zenpie/preview-model")),
            }],
        }))
        .expect("encode plan-sync");
    let plan_unsync_json =
        zenpie_x::json::to_vec(&SyncPlan::new(plugin_id).push(SyncOp::EditStructured {
            path: "$HOME/.tool/settings.json".to_string(),
            format: StructuredFormat::Jsonc,
            edits: vec![KeyEdit {
                keys: vec!["model".to_string()],
                value: None,
            }],
        }))
        .expect("encode plan-unsync");

    fs::write(plugin_dir.join("plugin.toml"), manifest).expect("write plugin manifest");
    fs::write(
        plugin_dir.join("plugin.wasm"),
        build_preview_agent_wasm(&list_json, &plan_sync_json, &plan_unsync_json),
    )
    .expect("write plugin wasm");

    let admin_key = "zp-admin-preview-verify-0123456789";
    let mut opts = GatewayOptions::local(Dirs::under(&tmp.path().join("gateway")));
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    opts.allow_stdio_mcp = false;
    opts.bootstrap_admin_key = Some(admin_key.into());
    let gw = start(opts).await.expect("start gateway");
    let inf_url = format!("http://{}", gw.inference_addr);
    let admin = AdminClient::new(format!("http://{}", gw.admin_addr), admin_key).expect("client");

    let host = LocalHost::open(&desktop_dir, FsLocalProbe::new(&home)).expect("open local host");
    host.refresh().await.expect("discover plugin");
    let parsed_manifest = zenpie_host::Manifest::parse(manifest).expect("parse manifest");
    let sha = zenpie_host::digest_dir(&plugin_dir, &parsed_manifest).expect("digest plugin dir");
    host.confirm(plugin_id, &sha)
        .await
        .expect("confirm and activate test agent plugin");
    host.set_enabled(plugin_id, true)
        .await
        .expect("enable test agent plugin");

    let keys_before = admin.api_keys().await.expect("list keys before preview");
    assert!(keys_before.is_empty(), "gateway starts with zero API keys");

    let policy = AgentSyncPolicy {
        mode: AgentOwnershipMode::Merge,
        sync_models: true,
        sync_mcp: false,
        sync_skills: false,
        sync_rules: false,
        ..AgentSyncPolicy::default()
    };
    let preview = preview_agent_changes(
        &gw.shared,
        &host,
        &config_dir,
        &data_dir,
        &inf_url,
        plugin_id,
        &policy,
        false,
    )
    .await
    .expect("preview_agent_changes succeeds");

    // 1. Real diff was computed.
    assert_eq!(preview.changes.len(), 1);
    let after = preview.changes[0]
        .after
        .as_deref()
        .expect("preview computes after content");
    assert!(
        after.contains("\"zenpie/preview-model\""),
        "preview after text must reflect planned model change: {after}"
    );

    // 2. Zero disk writes to user config, snapshots, or agent key store.
    assert_eq!(
        fs::read_to_string(&cfg_path).expect("read settings after preview"),
        original_settings,
        "preview_agent_changes must never modify user config on disk"
    );
    assert!(
        !data_dir.join("desktop-agent-keys.json").exists(),
        "preview_agent_changes must never create desktop-agent-keys.json"
    );
    let snapshots_dir = desktop_dir.join("agent-snapshots");
    let has_snapshots = snapshots_dir.exists()
        && fs::read_dir(&snapshots_dir)
            .expect("read snapshots dir")
            .next()
            .is_some();
    assert!(
        !has_snapshots,
        "preview_agent_changes must never create backup snapshots"
    );

    // 3. Zero API key creation on the gateway.
    let keys_after = admin.api_keys().await.expect("list keys after preview");
    assert!(
        keys_after.is_empty(),
        "preview_agent_changes must never mint gateway API keys, found: {keys_after:?}"
    );

    gw.shutdown();
    gw.wait().await;
}

#[test]
fn sync_skill_ref_skips_python_pycache_and_heals_legacy_manifest_drift() {
    use std::collections::BTreeMap;

    let tmp = TempDir::new("skill-pycache");
    let home = tmp.path().join("home");
    let snapshots = tmp.path().join("snapshots");
    let skills_root = tmp.path().join("skills-lib");
    let src_skill = skills_root.join("local/ui-ux-pro-max");

    fs::create_dir_all(home.join(".pi/agent/skills")).expect("create agent skills dir");
    fs::create_dir_all(src_skill.join("scripts/__pycache__")).expect("create source __pycache__");
    fs::write(src_skill.join("SKILL.md"), "# UI UX Pro Max\n").expect("write source SKILL.md");
    fs::write(src_skill.join("scripts/core.py"), "print('hello')\n").expect("write core.py");
    fs::write(
        src_skill.join("scripts/__pycache__/core.cpython-313.pyc"),
        b"\x00\x01source-bytecode",
    )
    .expect("write source pyc");
    fs::write(src_skill.join("scripts/extra.pyo"), b"\x00\x02pyo").expect("write source pyo");
    fs::write(src_skill.join(".DS_Store"), b"mac-meta").expect("write .DS_Store");

    let probe = FsLocalProbe::new(&home);
    let exec = SyncExecutor::new(probe, &snapshots).with_skills_root(&skills_root);
    let mut caps = Capabilities::default();
    caps.agent_paths.push("$HOME/.pi/**".to_string());

    let plan = SyncPlan::new("agent-pi").push(SyncOp::SyncSkillRef {
        name: "ui-ux-pro-max".to_string(),
        target: "$HOME/.pi/agent/skills".to_string(),
        source: Some("local/ui-ux-pro-max".to_string()),
        mounts: BTreeMap::new(),
        files: BTreeMap::new(),
    });

    let preview = exec.preview(&plan, &caps).expect("initial skill preview");
    exec.apply(&preview, &preview.digest)
        .expect("initial skill apply");

    let target_dir = home.join(".pi/agent/skills/ui-ux-pro-max");
    assert!(target_dir.join("SKILL.md").is_file());
    assert!(target_dir.join("scripts/core.py").is_file());
    assert!(
        !target_dir.join("scripts/__pycache__").exists(),
        "__pycache__ must not be synced from skill library"
    );
    assert!(!target_dir.join("scripts/extra.pyo").exists());
    assert!(!target_dir.join(".DS_Store").exists());

    // Simulate a legacy manifest that had recorded a Python bytecode cache file
    // which was subsequently rewritten on disk by Python at runtime.
    let manifest_path = target_dir.join(zenpie_agent::SKILL_MANIFEST);
    let mut manifest_val: zenpie_x::json::Value =
        zenpie_x::json::from_str(&fs::read_to_string(&manifest_path).expect("read manifest"))
            .expect("parse manifest");
    manifest_val["files"]
        .as_object_mut()
        .expect("files object")
        .insert(
            "scripts/__pycache__/core.cpython-313.pyc".to_string(),
            json!("0000000000000000000000000000000000000000000000000000000000000000"),
        );
    fs::write(
        &manifest_path,
        format!(
            "{}\n",
            zenpie_x::json::to_string_pretty(&manifest_val).expect("serialize legacy manifest")
        ),
    )
    .expect("write legacy manifest");
    fs::create_dir_all(target_dir.join("scripts/__pycache__")).expect("mkdir target __pycache__");
    fs::write(
        target_dir.join("scripts/__pycache__/core.cpython-313.pyc"),
        b"\x00\xffregenerated-by-python",
    )
    .expect("write mutated runtime pyc");

    let heal_preview = exec
        .preview(&plan, &caps)
        .expect("legacy __pycache__ drift must not block preview");
    exec.apply(&heal_preview, &heal_preview.digest)
        .expect("apply should heal legacy manifest");

    let healed_manifest = fs::read_to_string(&manifest_path).expect("read healed manifest");
    assert!(
        !healed_manifest.contains("__pycache__"),
        "healed manifest must drop stale __pycache__ entry: {healed_manifest}"
    );

    // Real drift on a managed source file must still be caught and blocked.
    fs::write(
        target_dir.join("scripts/core.py"),
        "print('manually edited')\n",
    )
    .expect("modify managed core.py");
    assert!(
        matches!(exec.preview(&plan, &caps), Err(SyncError::Drift(_))),
        "real manual edits to scripts/core.py must still trigger SyncError::Drift"
    );
}

#[test]
fn uninstalling_skill_with_runtime_pycache_prunes_dir_and_allows_reinstall() {
    use std::collections::BTreeMap;

    let tmp = TempDir::new("skill-pycache-uninstall");
    let home = tmp.path().join("home");
    let snapshots = tmp.path().join("snapshots");
    fs::create_dir_all(home.join(".pi/agent/skills")).expect("create agent skills dir");

    let probe = FsLocalProbe::new(&home);
    let exec = SyncExecutor::new(probe, &snapshots);
    let mut caps = Capabilities::default();
    caps.agent_paths.push("$HOME/.pi/**".to_string());

    let mut skill_files = BTreeMap::new();
    skill_files.insert("SKILL.md".to_string(), "# Demo\n".to_string());
    skill_files.insert("scripts/core.py".to_string(), "print(1)\n".to_string());

    let install_plan = SyncPlan::new("agent-pi").push(SyncOp::SyncSkill {
        name: "demo-skill".to_string(),
        target: "$HOME/.pi/agent/skills".to_string(),
        files: skill_files,
    });
    let preview = exec.preview(&install_plan, &caps).expect("preview install");
    exec.apply(&preview, &preview.digest)
        .expect("apply install");

    // Simulate Python creating runtime __pycache__ inside the synced skill dir.
    let target_dir = home.join(".pi/agent/skills/demo-skill");
    fs::create_dir_all(target_dir.join("scripts/__pycache__")).expect("mkdir __pycache__");
    fs::write(
        target_dir.join("scripts/__pycache__/core.cpython-313.pyc"),
        b"\x00\x01pyc",
    )
    .expect("write runtime pyc");

    // Uninstall the skill: empty dir pruning should clean up leftover __pycache__ too.
    let uninstall_plan = SyncPlan::new("agent-pi").push(SyncOp::SyncSkill {
        name: "demo-skill".to_string(),
        target: "$HOME/.pi/agent/skills".to_string(),
        files: BTreeMap::new(),
    });
    let rm_preview = exec
        .preview(&uninstall_plan, &caps)
        .expect("preview uninstall");
    exec.apply(&rm_preview, &rm_preview.digest)
        .expect("apply uninstall");
    assert!(
        !target_dir.exists(),
        "uninstalling skill with only runtime __pycache__ left must prune the directory"
    );

    // If an unmanaged directory has only runtime __pycache__/*.pyc, reinstall succeeds;
    // if it has a real user file inside __pycache__, drift protection still blocks it.
    fs::create_dir_all(target_dir.join("scripts/__pycache__")).expect("mkdir leftover __pycache__");
    fs::write(
        target_dir.join("scripts/__pycache__/core.cpython-313.pyc"),
        b"\x00\x02pyc",
    )
    .expect("write leftover pyc");
    assert!(zenpie_agent::is_dir_tree_empty(&target_dir));
    let reinstall_preview = exec
        .preview(&install_plan, &caps)
        .expect("reinstall over leftover runtime __pycache__ must succeed");
    assert!(!reinstall_preview.changes.is_empty());

    fs::write(
        target_dir.join("scripts/__pycache__/user-notes.txt"),
        "keep me",
    )
    .expect("write real user file");
    assert!(!zenpie_agent::is_dir_tree_empty(&target_dir));
    assert!(
        matches!(exec.preview(&install_plan, &caps), Err(SyncError::Drift(_))),
        "real user file inside __pycache__ must still trigger SyncError::Drift"
    );
}
