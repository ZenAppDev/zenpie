//! Layer A（`inproc`）：加载器 Stage 0/1 扫描摘要与 Stage 2 守门端到端场景。
//!
//! 场景目录对照见 `docs/architecture/06-e2e-testing.md` §2.2。

#![forbid(unsafe_code)]

use std::fs;

use zenpie_e2e::{ArtifactPolicy, E2eWorld, PluginSpec};
use zenpie_host::{
    CapabilityDelta, GateOutcome, GateRejection, HostPolicy, ManifestError, PendingReason,
    PluginKind, ScanError, Slot, Version,
};

/// E2E-LOADER-001: Stage 0/1 静态扫描故障隔离与跨目录联合 SHA-256 确定性。
#[test]
fn e2e_loader_001_scan_isolation_and_digest_determinism() {
    let artifact_check_dir = tempfile::tempdir().expect("创建诊断校验临时目录失败");

    // Given：工作区 A 同时装有合法独占 Wasm 插件、合法声明式插件，以及两个不同原因损坏的插件目录。
    let mut world_a = E2eWorld::new("E2E-LOADER-001");
    world_a.set_artifact_policy(ArtifactPolicy {
        keep_always: true,
        output_root: Some(artifact_check_dir.path().to_path_buf()),
    });

    world_a.given_plugin(
        PluginSpec::new("websearch-hub", Slot::Websearch)
            .capability_ui("master_detail", "WebSearch")
            .allow_hosts(&["api.tavily.com", "api.exa.ai"])
            .asset("presets/default.json", br#"{"engine":"tavily"}"#)
            .asset("i18n/zh-CN.toml", b"title = 'search'")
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

    // Given：工作区 B 以相反的文件落盘顺序安装同一份 `websearch-hub`，且运行期 data/ 与 README 完全不同。
    let mut world_b = E2eWorld::new("E2E-LOADER-001-mirror");
    world_b.given_plugin(
        PluginSpec::new("websearch-hub", Slot::Websearch)
            .capability_ui("master_detail", "WebSearch")
            .allow_hosts(&["api.tavily.com", "api.exa.ai"])
            .asset("i18n/zh-CN.toml", b"title = 'search'")
            .asset("presets/default.json", br#"{"engine":"tavily"}"#)
            .runtime_data("kv/state.bin", b"completely-different-runtime-state-b")
            .runtime_data("kv/history.log", b"extra-runtime-file")
            .extra_file("README.md", b"different extra notes"),
    );

    // When：两个工作区分别执行 Stage 0–2 启动扫描与摘要计算。
    let boot_a = world_a.when_boot_gate();
    let boot_b = world_b.when_boot_gate();

    // Then：损坏目录被精准隔离在 failures 中，健康插件照常产出摘要并进入候选集。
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

    // Then：同一插件在不同目录与不同运行期 data/ 下的联合 SHA-256 严格一致。
    let sha_a = boot_a
        .sha256_of("websearch-hub")
        .expect("websearch-hub 应算出摘要")
        .to_string();
    let sha_b = boot_b
        .sha256_of("websearch-hub")
        .expect("镜像 websearch-hub 应算出摘要");
    assert_eq!(sha_a, sha_b);

    // When / Then：修改受保护的 assets/ 内任意字节，联合 SHA-256 必须立即改变。
    world_b.when_overwrite_plugin_file(
        "websearch-hub",
        "assets/i18n/zh-CN.toml",
        b"title = 'search-tampered'",
    );
    let boot_b_mutated = world_b.when_boot_gate();
    assert_ne!(
        boot_b_mutated.sha256_of("websearch-hub"),
        Some(sha_a.as_str())
    );

    // Then：析构 world_a 后，显式开启的诊断快照（diagnosis.json + workspace/）已完整落盘。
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
            .join("workspace/plugins/websearch-hub/plugin.toml")
            .is_file()
    );
}

/// E2E-LOADER-002: Stage 2 同 ID 多目录冲突拒绝（`duplicate_plugin_id`），不波及同仓其它正常插件。
#[test]
fn e2e_loader_002_duplicate_plugin_id_is_rejected_without_blocking_peers() {
    let mut world = E2eWorld::new("E2E-LOADER-002");

    // Given：两个不同子目录装入同一个 id = "provider-std"，同时装入正常的 "router-core"。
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

    // When：执行启动守门。
    let boot = world.when_boot_gate();

    // Then：重复 ID 的两份候选全部被拒并返回稳定错误码 `duplicate_plugin_id`，而 `router-core` 正常就绪。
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

/// E2E-LOADER-003: Stage 2 宿主最低版本守门与远端无头 `rust-dylib` 策略拦截。
#[test]
fn e2e_loader_003_host_version_and_headless_dylib_policy_gates() {
    let mut world = E2eWorld::new("E2E-LOADER-003");

    // Given：远端无头宿主（v0.1.0，禁止 rust-dylib）安装三个不同要求的插件。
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

    // When：在无头 v0.1.0 宿主上启动守门。
    let headless_boot = world.when_boot_gate();

    // Then：`rust-dylib` 在 Stage 0 即被无头策略拦截；高版本需求与非法版本串在 Stage 2 精确拒绝。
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

    // When：宿主升级至 v0.2.0 并切换为允许动态库的本地策略，用户确认信任后重跑守门。
    world.given_host_version(Version::new(0, 2, 0));
    world.given_host_policy(HostPolicy::default());
    world.given_trusted(&["router-next", "provider-native"]);
    let upgraded_boot = world.when_boot_gate();

    // Then：原先受阻的 `router-next` 与 `provider-native` 全部放行进入 `Ready`。
    assert!(upgraded_boot.scan.failures.is_empty());
    assert_eq!(
        upgraded_boot.ready_ids(),
        vec!["provider-native", "router-next"]
    );
}

/// E2E-LOADER-004: Stage 2 独占槽位多激活冲突拦截（`exclusive_slot_conflict`）与用户消解流程。
#[test]
fn e2e_loader_004_exclusive_slot_conflict_and_resolution() {
    let mut world = E2eWorld::new("E2E-LOADER-004");

    // Given：磁盘同时装入官方与社区两个 `websearch` 独占候选插件，以及一个多例 `provider` 插件。
    world.given_plugin(PluginSpec::new("websearch-hub", Slot::Websearch));
    world.given_plugin(
        PluginSpec::new("websearch-searx", Slot::Websearch).repository_and_source(
            "https://github.com/community/zenpie-searx",
            "https://github.com/community/zenpie-searx@websearch-searx-v0.1.0",
        ),
    );
    world.given_plugin(PluginSpec::new("provider-std", Slot::Provider));
    world.given_trusted(&["websearch-hub", "websearch-searx", "provider-std"]);

    // Given：配置里误把两个 `websearch` 独占插件同时标为启用，且残留一个已卸载的幽灵 ID。
    world.given_active(&[
        "websearch-hub",
        "websearch-searx",
        "provider-std",
        "removed-plugin",
    ]);

    // When：执行 Stage 0–2 守门。
    let conflict_boot = world.when_boot_gate();

    // Then：两个独占候选同时被拒，宿主绝不替用户暗自二选一；多例插件不受影响，残留 ID 被检出。
    let expected_conflict = GateOutcome::Rejected(GateRejection::ExclusiveSlotConflict {
        slot: Slot::Websearch,
        plugins: vec!["websearch-hub".to_string(), "websearch-searx".to_string()],
    });
    assert_eq!(
        conflict_boot.outcome_of("websearch-hub"),
        Some(&expected_conflict)
    );
    assert_eq!(
        conflict_boot.outcome_of("websearch-searx"),
        Some(&expected_conflict)
    );
    if let Some(GateOutcome::Rejected(r)) = conflict_boot.outcome_of("websearch-hub") {
        assert_eq!(r.code(), "exclusive_slot_conflict");
    }
    assert_eq!(conflict_boot.ready_ids(), vec!["provider-std"]);
    assert_eq!(
        conflict_boot.gate.missing_active,
        vec!["removed-plugin".to_string()]
    );

    // When：用户显式停用 `websearch-hub`，只保留社区替代插件 `websearch-searx`。
    world.when_disable("websearch-hub");
    let resolved_boot = world.when_boot_gate();

    // Then：冲突消解，`websearch-searx` 正常进入 `Ready`，被停用项处于 `Inactive`。
    assert_eq!(
        resolved_boot.outcome_of("websearch-hub"),
        Some(&GateOutcome::Inactive)
    );
    assert_eq!(
        resolved_boot.ready_ids(),
        vec!["provider-std", "websearch-searx"]
    );
}

/// E2E-LOADER-005: Stage 2 信任账本持久化、数据保留更新与多维风险一次性重确认。
#[test]
fn e2e_loader_005_trust_ledger_persistence_and_multi_reason_reconfirmation() {
    let mut world = E2eWorld::new("E2E-LOADER-005");

    // Given：首次安装并启用带运行期 data/ 的 `mcp-hub`（Wasm 形态）。
    world.given_plugin(
        PluginSpec::new("mcp-hub", Slot::Mcp)
            .allow_hosts(&["mcp-a.example.com", "mcp-shared.example.com"])
            .use_slots(&[Slot::Websearch])
            .runtime_data("profiles.json", br#"{"default":["fs"]}"#),
    );
    world.given_active(&["mcp-hub"]);

    // When / Then 1：首次启动尚未写入信任账本，必须停在 `FirstInstall`。
    let first_boot = world.when_boot_gate();
    assert_eq!(
        first_boot.outcome_of("mcp-hub"),
        Some(&GateOutcome::PendingConfirmation(vec![
            PendingReason::FirstInstall
        ]))
    );
    assert!(first_boot.ready_ids().is_empty());

    // When / Then 2：用户确认放行，账本落盘至 `data/trust-ledger.toml`，再次启动直接 `Ready`。
    world.when_confirm_trust("mcp-hub");
    assert!(world.ledger_path().is_file());
    let confirmed_boot = world.when_boot_gate();
    assert_eq!(confirmed_boot.ready_ids(), vec!["mcp-hub"]);

    // When / Then 3：更新为权限纯收窄的补丁版（移除 `mcp-a.example.com`），保留 `data/` 目录：
    // 因联合 SHA-256 变化仍需重确认 `HashChanged`，但绝不误报 `CapabilitiesExpanded`。
    world.when_replace_plugin_preserving_data(
        PluginSpec::new("mcp-hub", Slot::Mcp)
            .version("0.1.1")
            .allow_hosts(&["mcp-shared.example.com"])
            .use_slots(&[Slot::Websearch]),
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

    // When / Then 4：插件同时发生跨源迁移、升格 `rust-dylib` 与多项权限扩张时，必须一次性列出全部 4 类风险。
    world.when_replace_plugin_preserving_data(
        PluginSpec::new("mcp-hub", Slot::Mcp)
            .version("0.2.0")
            .kind(PluginKind::RustDylib)
            .repository_and_source(
                "https://github.com/fork-org/zenpie-plugins",
                "https://github.com/fork-org/zenpie-plugins@mcp-hub-v0.2.0",
            )
            .allow_hosts(&["mcp-shared.example.com", "evil-new.example.com"])
            .use_slots(&[Slot::Websearch, Slot::Router])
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
            use_slots: vec![Slot::Router],
            storage: true,
            agent_paths: Vec::new(),
            probe_binaries: Vec::new(),
        }))
    );
}
