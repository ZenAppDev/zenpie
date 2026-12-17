//! 权限、哈希、策略与独占基数守门（`gate`）验收测试（03-plugin-abi.md 的「加载器的七个阶段」、「槽位与跨插件调用」与「插件包与清单」三节）。

use std::collections::BTreeSet;

use zenpie_host::{
    Candidate, CapabilityDelta, GateOutcome, GateRejection, Manifest, PendingReason, PluginKind,
    Slot, TrustLedger, Version, gate,
};

fn manifest(id: &str, slot: &str, kind: &str) -> Manifest {
    let cardinality = match slot {
        "router" | "protocol" | "mcp" | "skills" => "exclusive",
        _ => "multi",
    };
    Manifest::parse(&format!(
        r#"
schema_version = 1
id = "{id}"
name = "{id}"
version = "1.0.0"
abi_version = "1.0"
kind = "{kind}"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "gate fixture"

[[modules]]
slot = "{slot}"
name = "default"
cardinality = "{cardinality}"
"#
    ))
    .expect("fixture manifest must parse")
}

fn candidate(id: &str, slot: &str) -> Candidate {
    Candidate {
        manifest: manifest(id, slot, "wasm"),
        sha256: format!("sha-{id}"),
        source: format!("https://github.com/example/{id}@v0.1.0"),
    }
}

fn active(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

fn trusted(candidates: &[&Candidate]) -> TrustLedger {
    let mut ledger = TrustLedger::new();
    for c in candidates {
        ledger.confirm(c);
    }
    ledger
}

const HOST: Version = Version::new(0, 1, 0);

// ---------- 信任账本 ----------

#[test]
fn first_install_waits_for_confirmation_then_becomes_ready() {
    let c = candidate("skills-hub", "skills");
    let mut ledger = TrustLedger::new();
    let report = gate(
        std::slice::from_ref(&c),
        &active(&["skills-hub"]),
        &ledger,
        HOST,
    );
    assert_eq!(
        report.outcome("skills-hub"),
        Some(&GateOutcome::PendingConfirmation(vec![
            PendingReason::FirstInstall
        ]))
    );

    ledger.confirm(&c);
    let report = gate(
        std::slice::from_ref(&c),
        &active(&["skills-hub"]),
        &ledger,
        HOST,
    );
    assert_eq!(report.outcome("skills-hub"), Some(&GateOutcome::Ready));
    assert_eq!(report.ready_ids().collect::<Vec<_>>(), ["skills-hub"]);
}

#[test]
fn hash_change_requires_reconfirmation() {
    let c = candidate("provider-std", "provider");
    let ledger = trusted(&[&c]);
    let mut changed = c.clone();
    changed.sha256 = "sha-tampered".to_string();
    assert_eq!(
        ledger.evaluate(&changed),
        vec![PendingReason::HashChanged {
            trusted: "sha-provider-std".to_string(),
            actual: "sha-tampered".to_string(),
        }]
    );
}

#[test]
fn source_change_requires_reconfirmation() {
    let c = candidate("provider-std", "provider");
    let ledger = trusted(&[&c]);
    let mut moved = c.clone();
    moved.source = "https://github.com/someone-else/fork@v0.1.0".to_string();
    assert!(matches!(
        ledger.evaluate(&moved).as_slice(),
        [PendingReason::SourceChanged { .. }]
    ));
}

#[test]
fn capability_expansion_lists_only_new_items() {
    let mut c = candidate("mcp-hub", "mcp");
    c.manifest.capabilities.http_allow_hosts = vec!["api.a.com".to_string()];
    c.manifest.capabilities.use_slots = vec![Slot::Router];
    let ledger = trusted(&[&c]);

    let mut grown = c.clone();
    grown.manifest.capabilities.http_allow_hosts =
        vec!["api.a.com".to_string(), "api.b.com".to_string()];
    grown.manifest.capabilities.use_slots = vec![Slot::Router, Slot::Skills];
    grown.manifest.capabilities.storage = true;

    assert_eq!(
        ledger.evaluate(&grown),
        vec![PendingReason::CapabilitiesExpanded(CapabilityDelta {
            http_allow_hosts: vec!["api.b.com".to_string()],
            allow_private_network: false,
            allow_local_http: false,
            mcp_stdio: false,
            use_slots: vec![Slot::Skills],
            storage: true,
            agent_paths: vec![],
            local_import_paths: vec![],
            probe_binaries: vec![],
            shell_wrapper: false,
        })]
    );
}

#[test]
fn private_network_expansion_requires_reconfirmation() {
    let c = candidate("provider-std", "provider");
    let ledger = trusted(&[&c]);
    let mut grown = c.clone();
    grown.manifest.capabilities.allow_private_network = true;

    assert_eq!(
        ledger.evaluate(&grown),
        vec![PendingReason::CapabilitiesExpanded(CapabilityDelta {
            allow_private_network: true,
            ..CapabilityDelta::default()
        })]
    );
    assert!(ledger.evaluate(&c).is_empty());
}

#[test]
fn local_http_and_stdio_expansion_require_reconfirmation_and_legacy_delta_deserializes() {
    let c = candidate("mcp-hub", "mcp");
    let ledger = trusted(&[&c]);
    let mut grown = c.clone();
    grown.manifest.capabilities.allow_local_http = true;
    grown.manifest.capabilities.mcp_stdio = true;

    assert_eq!(
        ledger.evaluate(&grown),
        vec![PendingReason::CapabilitiesExpanded(CapabilityDelta {
            allow_local_http: true,
            mcp_stdio: true,
            ..CapabilityDelta::default()
        })]
    );

    // 兼容旧版未包含 allow_local_http/mcp_stdio 字段的持久化 JSON
    let legacy: CapabilityDelta = serde_json::from_str(
        r#"{"http_allow_hosts":[],"allow_private_network":false,"use_slots":[],"storage":false,"agent_paths":[],"probe_binaries":[]}"#,
    )
    .expect("legacy CapabilityDelta deserializes");
    assert!(!legacy.allow_local_http);
    assert!(!legacy.mcp_stdio);
    assert!(!legacy.shell_wrapper);
}

#[test]
fn shell_wrapper_expansion_requires_reconfirmation_and_shrink_does_not() {
    let c = candidate("agent-acme", "agent");
    let ledger = trusted(&[&c]);
    let mut grown = c.clone();
    grown.manifest.capabilities.shell_wrapper = true;

    assert_eq!(
        ledger.evaluate(&grown),
        vec![PendingReason::CapabilitiesExpanded(CapabilityDelta {
            shell_wrapper: true,
            ..CapabilityDelta::default()
        })]
    );

    let trusted_with_wrapper = trusted(&[&grown]);
    assert!(trusted_with_wrapper.evaluate(&c).is_empty());
}

#[test]
fn capability_shrink_alone_needs_no_confirmation() {
    let mut c = candidate("mcp-hub", "mcp");
    c.manifest.capabilities.http_allow_hosts = vec!["api.a.com".to_string()];
    c.manifest.capabilities.storage = true;
    let ledger = trusted(&[&c]);

    let mut shrunk = c.clone();
    shrunk.manifest.capabilities.http_allow_hosts.clear();
    shrunk.manifest.capabilities.storage = false;
    assert!(ledger.evaluate(&shrunk).is_empty());
}

#[test]
fn upgrading_to_rust_dylib_is_flagged_alongside_hash_change() {
    let c = candidate("provider-x", "provider");
    let ledger = trusted(&[&c]);
    let mut native = c.clone();
    native.manifest.kind = PluginKind::RustDylib;
    native.sha256 = "sha-native".to_string();
    let reasons = ledger.evaluate(&native);
    assert!(reasons.contains(&PendingReason::KindEscalated {
        from: PluginKind::Wasm
    }));
    assert!(
        reasons
            .iter()
            .any(|r| matches!(r, PendingReason::HashChanged { .. }))
    );
}

#[test]
fn ledger_round_trips_through_toml() {
    let mut c = candidate("mcp-hub", "mcp");
    c.manifest.capabilities.use_slots = vec![Slot::Router];
    c.manifest.capabilities.http_allow_hosts = vec!["api.a.com".to_string()];
    let ledger = trusted(&[&c, &candidate("provider-std", "provider")]);
    let text = ledger.to_toml().expect("serialize ledger");
    assert_eq!(TrustLedger::from_toml(&text).expect("parse ledger"), ledger);
}

// ---------- 启用状态与独占冲突 ----------

#[test]
fn installed_but_inactive_plugins_are_not_trust_checked() {
    let c = candidate("skills-hub", "skills");
    let report = gate(&[c], &active(&[]), &TrustLedger::new(), HOST);
    assert_eq!(report.outcome("skills-hub"), Some(&GateOutcome::Inactive));
}

#[test]
fn two_active_plugins_in_one_exclusive_slot_are_both_rejected() {
    let a = candidate("router-core", "router");
    let b = candidate("router-alt", "router");
    let p = candidate("provider-std", "provider");
    let ledger = trusted(&[&a, &b, &p]);
    let report = gate(
        &[a, b, p],
        &active(&["router-core", "router-alt", "provider-std"]),
        &ledger,
        HOST,
    );

    let expected = GateOutcome::Rejected(GateRejection::ExclusiveSlotConflict {
        slot: Slot::Router,
        plugins: vec!["router-alt".to_string(), "router-core".to_string()],
    });
    assert_eq!(report.outcome("router-core"), Some(&expected));
    assert_eq!(report.outcome("router-alt"), Some(&expected));
    // 冲突只影响该槽位，其它插件照常进入 Stage 3。
    assert_eq!(report.outcome("provider-std"), Some(&GateOutcome::Ready));
    if let Some(GateOutcome::Rejected(rejection)) = report.outcome("router-core") {
        assert_eq!(rejection.code(), "exclusive_slot_conflict");
    }
}

#[test]
fn conflict_is_reported_even_when_plugins_are_untrusted() {
    // 冲突是配置层面的问题，先于信任比对报给用户。
    let report = gate(
        &[candidate("mcp-a", "mcp"), candidate("mcp-b", "mcp")],
        &active(&["mcp-a", "mcp-b"]),
        &TrustLedger::new(),
        HOST,
    );
    assert!(matches!(
        report.outcome("mcp-a"),
        Some(GateOutcome::Rejected(
            GateRejection::ExclusiveSlotConflict { .. }
        ))
    ));
}

#[test]
fn inactive_candidate_does_not_conflict() {
    // 磁盘上允许装多个候选包，只要只启用一个。
    let a = candidate("router-core", "router");
    let b = candidate("router-alt", "router");
    let ledger = trusted(&[&a, &b]);
    let report = gate(&[a, b], &active(&["router-core"]), &ledger, HOST);
    assert_eq!(report.outcome("router-core"), Some(&GateOutcome::Ready));
    assert_eq!(report.outcome("router-alt"), Some(&GateOutcome::Inactive));
}

#[test]
fn multi_slots_allow_many_active_plugins() {
    let a = candidate("agent-codex", "agent");
    let b = candidate("agent-claude", "agent");
    let ledger = trusted(&[&a, &b]);
    let report = gate(
        &[a, b],
        &active(&["agent-codex", "agent-claude"]),
        &ledger,
        HOST,
    );
    assert_eq!(report.ready_ids().count(), 2);
}

#[test]
fn duplicate_ids_are_all_rejected() {
    let a = candidate("provider-std", "provider");
    let mut b = a.clone();
    b.sha256 = "sha-copy".to_string();
    let ledger = trusted(&[&a]);
    let report = gate(&[a, b], &active(&["provider-std"]), &ledger, HOST);
    assert_eq!(report.entries.len(), 2);
    for entry in &report.entries {
        assert_eq!(
            entry.outcome,
            GateOutcome::Rejected(GateRejection::DuplicatePluginId)
        );
    }
}

#[test]
fn missing_active_plugins_are_reported() {
    let c = candidate("provider-std", "provider");
    let ledger = trusted(&[&c]);
    let report = gate(
        &[c],
        &active(&["provider-std", "ghost", "alpha"]),
        &ledger,
        HOST,
    );
    assert_eq!(report.missing_active, ["alpha", "ghost"]);
}

// ---------- 宿主版本 ----------

#[test]
fn min_host_version_is_enforced() {
    let mut c = candidate("provider-std", "provider");
    c.manifest.min_host_version = Some("0.2.0".to_string());
    let ledger = trusted(&[&c]);
    let report = gate(
        std::slice::from_ref(&c),
        &active(&["provider-std"]),
        &ledger,
        HOST,
    );
    assert_eq!(
        report.outcome("provider-std"),
        Some(&GateOutcome::Rejected(GateRejection::HostTooOld {
            required: Version::new(0, 2, 0),
            actual: HOST,
        }))
    );

    let report = gate(
        &[c],
        &active(&["provider-std"]),
        &ledger,
        Version::new(0, 2, 0),
    );
    assert_eq!(report.outcome("provider-std"), Some(&GateOutcome::Ready));
}

#[test]
fn malformed_min_host_version_is_rejected() {
    let mut c = candidate("provider-std", "provider");
    c.manifest.min_host_version = Some("latest".to_string());
    let report = gate(&[c], &active(&["provider-std"]), &TrustLedger::new(), HOST);
    assert!(matches!(
        report.outcome("provider-std"),
        Some(GateOutcome::Rejected(
            GateRejection::InvalidMinHostVersion { .. }
        ))
    ));
}

#[test]
fn version_parsing() {
    let v = |s: &str| s.parse::<Version>();
    assert_eq!(v("1"), Ok(Version::new(1, 0, 0)));
    assert_eq!(v("1.2"), Ok(Version::new(1, 2, 0)));
    assert_eq!(v("1.2.3"), Ok(Version::new(1, 2, 3)));
    assert_eq!(v("1.2.3-beta.1+build"), Ok(Version::new(1, 2, 3)));
    for bad in ["", "1.", "1.2.3.4", "v1.0.0", "1.x", "-1.0"] {
        assert!(v(bad).is_err(), "`{bad}` 应当被拒绝");
    }
    assert!(Version::new(0, 10, 0) > Version::new(0, 9, 9));
}
