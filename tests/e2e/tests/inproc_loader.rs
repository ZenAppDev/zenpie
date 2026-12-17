#![forbid(unsafe_code)]

use std::fs;

use zenpie_e2e::{ArtifactPolicy, E2eWorld, PluginSpec};
use zenpie_host::{
    CapabilityDelta, GateOutcome, GateRejection, HostPolicy, ManifestError, PendingReason,
    PluginKind, ScanError, Slot, Version,
};

#[test]
fn e2e_loader_001_scan_isolation_and_digest_determinism() {
    let artifact_check_dir = tempfile::tempdir().expect("创建诊断校验临时目录失败");

    let mut world_a = E2eWorld::new("E2E-LOADER-001");
    world_a.set_artifact_policy(ArtifactPolicy {
        keep_always: true,
        output_root: Some(artifact_check_dir.path().to_path_buf()),
    });

    world_a.given_plugin(
        PluginSpec::new("mcp-hub", Slot::Mcp)
            .capability_ui("master_detail", "MCP")
            .allow_hosts(&["api.tavily.com", "api.exa.ai"])
            .asset("presets/default.json", br#"{"engine":"tavily"}"#)
            .asset("i18n/zh-CN.toml", b"title = 'mcp'")
            .runtime_data("kv/state.bin", b"runtime-state-a")
            .extra_file("README.md", b"local notes a"),
    );
    world_a.given_plugin(
        PluginSpec::new("provider-decl", Slot::Provider).kind(PluginKind::Declarative),
    );
    world_a.given_plugin(PluginSpec::new("broken-no-wasm", Slot::Provider).without_entry_file());
    world_a.given_raw_plugin_dir(
        "broken-bad-toml",
        &[("plugin.toml", b"schema_version = 'not-an-int'\n")],
    );

    let mut world_b = E2eWorld::new("E2E-LOADER-001-mirror");
    world_b.given_plugin(
        PluginSpec::new("mcp-hub", Slot::Mcp)
            .capability_ui("master_detail", "MCP")
            .allow_hosts(&["api.tavily.com", "api.exa.ai"])
            .asset("i18n/zh-CN.toml", b"title = 'mcp'")
            .asset("presets/default.json", br#"{"engine":"tavily"}"#)
            .runtime_data("kv/state.bin", b"completely-different-runtime-state-b")
            .runtime_data("kv/history.log", b"extra-runtime-file")
            .extra_file("README.md", b"different extra notes"),
    );

    let boot_a = world_a.when_boot_gate();
    let boot_b = world_b.when_boot_gate();

    assert_eq!(boot_a.scan.plugins.len(), 2);
    assert_eq!(boot_a.scan.failures.len(), 2);
    assert!(boot_a.scan.failures.iter().any(
        |(_, err)| matches!(err, ScanError::MissingEntry { entry, .. } if entry == "plugin.wasm")
    ));
    assert!(boot_a.scan.failures.iter().any(|(_, err)| matches!(
        err,
        ScanError::InvalidManifest {
            source: ManifestError::Toml(_),
            ..
        }
    )));

    let sha_a = boot_a
        .sha256_of("mcp-hub")
        .expect("mcp-hub 应算出摘要")
        .to_string();
    let sha_b = boot_b
        .sha256_of("mcp-hub")
        .expect("镜像 mcp-hub 应算出摘要");
    assert_eq!(sha_a, sha_b);

    world_b.when_overwrite_plugin_file(
        "mcp-hub",
        "assets/i18n/zh-CN.toml",
        b"title = 'mcp-tampered'",
    );
    let boot_b_mutated = world_b.when_boot_gate();
    assert_ne!(boot_b_mutated.sha256_of("mcp-hub"), Some(sha_a.as_str()));

    drop(world_a);
    let saved_entries: Vec<_> = fs::read_dir(artifact_check_dir.path())
        .expect("读取诊断输出根目录失败")
        .collect::<Result<Vec<_>, _>>()
        .expect("遍历诊断子目录失败");
    assert_eq!(saved_entries.len(), 1);
    let saved_dir = saved_entries[0].path();
    assert!(saved_dir.join("diagnosis.json").is_file());
    assert!(
        saved_dir
            .join("workspace/plugins/mcp-hub/plugin.toml")
            .is_file()
    );
}

#[test]
fn e2e_loader_002_duplicate_plugin_id_is_rejected_without_blocking_peers() {
    let mut world = E2eWorld::new("E2E-LOADER-002");

    world.given_plugin_in_dir(
        "provider-std",
        PluginSpec::new("provider-std", Slot::Provider).version("0.1.0"),
    );
    world.given_plugin_in_dir(
        "provider-std-manual-copy",
        PluginSpec::new("provider-std", Slot::Provider).version("0.1.1"),
    );
    world.given_plugin(PluginSpec::new("router-core", Slot::Router));
    world.given_active(&["provider-std", "router-core"]);
    world.given_trusted(&["router-core"]);

    let boot = world.when_boot_gate();

    let dup_entries: Vec<_> = boot
        .gate
        .entries
        .iter()
        .filter(|e| e.id == "provider-std")
        .collect();
    assert_eq!(dup_entries.len(), 2);
    for entry in dup_entries {
        assert_eq!(
            entry.outcome,
            GateOutcome::Rejected(GateRejection::DuplicatePluginId)
        );
        if let GateOutcome::Rejected(rejection) = &entry.outcome {
            assert_eq!(rejection.code(), "duplicate_plugin_id");
        }
    }
    assert_eq!(boot.ready_ids(), vec!["router-core"]);
}

#[test]
fn e2e_loader_003_host_version_and_headless_dylib_policy_gates() {
    let mut world = E2eWorld::new("E2E-LOADER-003");

    world.given_host_version(Version::new(0, 1, 0));
    world.given_host_policy(HostPolicy::headless());
    world.given_plugin(PluginSpec::new("router-next", Slot::Router).min_host_version("0.2.0"));
    world.given_plugin(
        PluginSpec::new("provider-badver", Slot::Provider).min_host_version("not-a-semver"),
    );
    world.given_plugin(
        PluginSpec::new("provider-native", Slot::Provider).kind(PluginKind::RustDylib),
    );
    world.given_active(&["router-next", "provider-badver", "provider-native"]);

    let headless_boot = world.when_boot_gate();

    assert_eq!(headless_boot.scan.failures.len(), 1);
    assert!(matches!(
        &headless_boot.scan.failures[0].1,
        ScanError::InvalidManifest {
            source: ManifestError::InvalidField { field, .. },
            ..
        } if field == "kind"
    ));
    assert_eq!(
        headless_boot.outcome_of("router-next"),
        Some(&GateOutcome::Rejected(GateRejection::HostTooOld {
            required: Version::new(0, 2, 0),
            actual: Version::new(0, 1, 0),
        }))
    );
    if let Some(GateOutcome::Rejected(r)) = headless_boot.outcome_of("router-next") {
        assert_eq!(r.code(), "host_too_old");
    }
    assert!(matches!(
        headless_boot.outcome_of("provider-badver"),
        Some(GateOutcome::Rejected(
            GateRejection::InvalidMinHostVersion { .. }
        ))
    ));

    world.given_host_version(Version::new(0, 2, 0));
    world.given_host_policy(HostPolicy::default());
    world.given_trusted(&["router-next", "provider-native"]);
    let upgraded_boot = world.when_boot_gate();

    assert!(upgraded_boot.scan.failures.is_empty());
    assert_eq!(
        upgraded_boot.ready_ids(),
        vec!["provider-native", "router-next"]
    );
}

#[test]
fn e2e_loader_004_exclusive_slot_conflict_and_resolution() {
    let mut world = E2eWorld::new("E2E-LOADER-004");

    world.given_plugin(PluginSpec::new("mcp-hub", Slot::Mcp));
    world.given_plugin(
        PluginSpec::new("mcp-community", Slot::Mcp).repository_and_source(
            "https://github.com/community/zenpie-mcp",
            "https://github.com/community/zenpie-mcp@mcp-community-v0.1.0",
        ),
    );
    world.given_plugin(PluginSpec::new("provider-std", Slot::Provider));
    world.given_trusted(&["mcp-hub", "mcp-community", "provider-std"]);

    world.given_active(&["mcp-hub", "mcp-community", "provider-std", "removed-plugin"]);

    let conflict_boot = world.when_boot_gate();

    let expected_conflict = GateOutcome::Rejected(GateRejection::ExclusiveSlotConflict {
        slot: Slot::Mcp,
        plugins: vec!["mcp-community".to_string(), "mcp-hub".to_string()],
    });
    assert_eq!(
        conflict_boot.outcome_of("mcp-hub"),
        Some(&expected_conflict)
    );
    assert_eq!(
        conflict_boot.outcome_of("mcp-community"),
        Some(&expected_conflict)
    );
    if let Some(GateOutcome::Rejected(r)) = conflict_boot.outcome_of("mcp-hub") {
        assert_eq!(r.code(), "exclusive_slot_conflict");
    }
    assert_eq!(conflict_boot.ready_ids(), vec!["provider-std"]);
    assert_eq!(
        conflict_boot.gate.missing_active,
        vec!["removed-plugin".to_string()]
    );

    world.when_disable("mcp-hub");
    let resolved_boot = world.when_boot_gate();

    assert_eq!(
        resolved_boot.outcome_of("mcp-hub"),
        Some(&GateOutcome::Inactive)
    );
    assert_eq!(
        resolved_boot.ready_ids(),
        vec!["mcp-community", "provider-std"]
    );
}

#[test]
fn e2e_loader_005_trust_ledger_persistence_and_multi_reason_reconfirmation() {
    let mut world = E2eWorld::new("E2E-LOADER-005");

    world.given_plugin(
        PluginSpec::new("mcp-hub", Slot::Mcp)
            .allow_hosts(&["mcp-a.example.com", "mcp-shared.example.com"])
            .use_slots(&[Slot::Skills])
            .runtime_data("profiles.json", br#"{"default":["fs"]}"#),
    );
    world.given_active(&["mcp-hub"]);

    let first_boot = world.when_boot_gate();
    assert_eq!(
        first_boot.outcome_of("mcp-hub"),
        Some(&GateOutcome::PendingConfirmation(vec![
            PendingReason::FirstInstall
        ]))
    );
    assert!(first_boot.ready_ids().is_empty());

    world.when_confirm_trust("mcp-hub");
    assert!(world.ledger_path().is_file());
    let confirmed_boot = world.when_boot_gate();
    assert_eq!(confirmed_boot.ready_ids(), vec!["mcp-hub"]);

    world.when_replace_plugin_preserving_data(
        PluginSpec::new("mcp-hub", Slot::Mcp)
            .version("0.1.1")
            .allow_hosts(&["mcp-shared.example.com"])
            .use_slots(&[Slot::Skills]),
    );
    assert_eq!(
        fs::read_to_string(world.plugins_dir().join("mcp-hub/data/profiles.json"))
            .expect("热更新替换后 data/ 必须原样保留"),
        r#"{"default":["fs"]}"#
    );
    let shrunk_boot = world.when_boot_gate();
    match shrunk_boot.outcome_of("mcp-hub") {
        Some(GateOutcome::PendingConfirmation(reasons)) => {
            assert_eq!(reasons.len(), 1);
            assert!(matches!(reasons[0], PendingReason::HashChanged { .. }));
        }
        other => panic!("预期仅因哈希变化进入 PendingConfirmation，实际为 {other:?}"),
    }
    world.when_confirm_trust("mcp-hub");
    assert_eq!(world.when_boot_gate().ready_ids(), vec!["mcp-hub"]);

    world.when_replace_plugin_preserving_data(
        PluginSpec::new("mcp-hub", Slot::Mcp)
            .version("0.2.0")
            .kind(PluginKind::RustDylib)
            .repository_and_source(
                "https://github.com/fork-org/zenpie-plugins",
                "https://github.com/fork-org/zenpie-plugins@mcp-hub-v0.2.0",
            )
            .allow_hosts(&["mcp-shared.example.com", "evil-new.example.com"])
            .use_slots(&[Slot::Skills, Slot::Router])
            .with_storage(true),
    );
    let escalated_boot = world.when_boot_gate();
    let Some(GateOutcome::PendingConfirmation(reasons)) = escalated_boot.outcome_of("mcp-hub")
    else {
        panic!("高危变更未确认前绝不可进入 Ready");
    };
    assert!(
        reasons
            .iter()
            .any(|r| matches!(r, PendingReason::HashChanged { .. }))
    );
    assert!(
        reasons
            .iter()
            .any(|r| matches!(r, PendingReason::SourceChanged { .. }))
    );
    assert!(reasons.contains(&PendingReason::KindEscalated {
        from: PluginKind::Wasm
    }));
    assert!(
        reasons.contains(&PendingReason::CapabilitiesExpanded(CapabilityDelta {
            http_allow_hosts: vec!["evil-new.example.com".to_string()],
            allow_private_network: false,
            allow_local_http: false,
            mcp_stdio: false,
            use_slots: vec![Slot::Router],
            storage: true,
            agent_paths: Vec::new(),
            probe_binaries: Vec::new(),
            local_import_paths: Vec::new(),
            shell_wrapper: false,
        }))
    );
}
