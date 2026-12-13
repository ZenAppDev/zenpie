//! Layer D（`conformance`）：插件一致性测试套件（`zenpie-plugin::testing`）与真实宿主对齐、
//! 以及离线预览工具 `zenpie-preview` 的 `1.x` 前向兼容降级验收（用例 `E2E-PLUGIN-001` & `E2E-PLUGIN-002`，测试规则见 docs/architecture/05-e2e-testing.md 的「写测试的规则」一节）。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Arc;

use serde_json::{Value, json};
use zenpie_decl::{DeclNode, MAX_DEPTH, PageLayout};
use zenpie_e2e::daemon::workspace_bin;
use zenpie_e2e::{FakeHttp, GuestVariant, PluginSpec, echo_handler, guest_wasm};
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, SlotBus};
use zenpie_host::wasm::{CallError, HostServices, RuntimeConfig, WasmRuntime};
use zenpie_plugin::testing::{
    ConformanceSuite, FakeHost, ManifestCheckInput, PluginCapabilitiesSpec,
};

/// E2E-PLUGIN-001：
/// 1. 使用 `zenpie_plugin::testing::ConformanceSuite` 跑完 7 项核心一致性检查；
/// 2. 使用同一 `tests/e2e/fixtures/guest` Core Wasm 夹具在真实 `zenpie-host` 上验证
///    越权 HTTP 拒绝与独占槽位互斥行为与 `FakeHost` 完全一致。
#[tokio::test]
async fn e2e_plugin_001_conformance_suite_and_host_alignment() {
    let caps = PluginCapabilitiesSpec {
        http_allow_hosts: vec!["api.allowed.test".into()],
        storage: false,
        use_slots: vec!["observer".into()],
        agent_paths: vec![],
    };
    let input = ManifestCheckInput {
        id: "conformance-demo".into(),
        version: "1.0.0".into(),
        abi_version: zenpie_host::ABI_VERSION.into(),
        decl_version: "1.0".into(),
        slots: vec!["router".into()],
        worlds: vec!["router-plugin".into()],
        capabilities: caps.clone(),
        decl_layout: PageLayout::FormSettings,
        decl_nodes: vec![DeclNode::Section {
            title: "Conformance Demo".into(),
            children: vec![
                DeclNode::KeyValue {
                    label: "Protocol".into(),
                    value: "Core Wasm JSON ABI".into(),
                },
                DeclNode::Meter {
                    label: "Coverage".into(),
                    value: 1.0,
                },
            ],
        }],
    };

    let report = ConformanceSuite::run(&input);
    assert_eq!(report.checks.len(), 7);
    assert!(
        report.all_passed(),
        "conformance checks failed: {:?}",
        report.failed_checks()
    );
    let snapshot = report.decl_snapshot_json.expect("decl snapshot");
    assert!(snapshot.contains("conformance-demo"));

    // 交叉校验 1：FakeHost 与真实 zenpie-host 对未声明 HTTP host 均返回 capability-denied
    let mut fake = FakeHost::new(caps);
    let fake_err = fake
        .http_fetch(
            "GET",
            "https://forbidden.example.org/secret",
            BTreeMap::new(),
            Vec::new(),
        )
        .expect_err("fake must deny");
    assert_eq!(fake_err.code, "capability-denied");

    let rt = WasmRuntime::new(RuntimeConfig::default());
    let spec =
        PluginSpec::new("conformance-wasm", Slot::Provider).allow_hosts(&["api.allowed.test"]);
    let manifest = spec.to_manifest();
    let module = rt
        .compile(guest_wasm(GuestVariant::Gateway), &manifest)
        .expect("compile guest");
    let fake_http = FakeHttp::new();
    let services = HostServices {
        http: Some(fake_http.transport()),
        ..HostServices::default()
    };
    let plugin = rt.plugin(module, &manifest, services);
    let args = serde_json::to_vec(&json!({
        "provider-id": "passthrough",
        "cred": {},
        "req": {
            "method": "GET",
            "url": "https://forbidden.example.org/secret",
            "headers": [],
            "body": null,
            "timeout-ms": 5000
        }
    }))
    .expect("json");
    let real_err = plugin
        .call(&CallContext::host(), "provider", "call", args)
        .await
        .map_err(CallError::into_plugin_error)
        .and_then(|o| o.into_result())
        .expect_err("real zenpie-host must deny undeclared host");
    assert_eq!(
        real_err.code,
        ErrorCode::CapabilityDenied,
        "real host error must align with FakeHost: {real_err:?}"
    );
    assert!(fake_http.recorded().is_empty());

    // 交叉校验 2：FakeHost 独占槽位互斥 + 与真实 SlotBus 原子切换返回旧占据者完全对齐
    fake.activate_slot("router", "conformance-demo")
        .expect("first ok");
    let fake_conflict = fake
        .activate_slot("router", "second-router")
        .expect_err("second conflict");
    assert_eq!(fake_conflict.code, "slot-conflict");
    let fake_prev = fake
        .switch_exclusive_slot("router", "second-router")
        .expect("fake atomic switch");
    assert_eq!(fake_prev.as_deref(), Some("conformance-demo"));

    let bus = SlotBus::new();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    bus.activate(
        Slot::Router,
        "conformance-demo",
        echo_handler("a", Arc::clone(&calls)),
    )
    .expect("first router activates");
    let retired = bus
        .activate(
            Slot::Router,
            "second-router",
            echo_handler("b", Arc::clone(&calls)),
        )
        .expect("atomic switch succeeds")
        .expect("previous exclusive occupant retired");
    assert!(format!("{retired:?}").contains("conformance-demo"));
}

/// E2E-PLUGIN-002：`zenpie-preview` 二进制离线预览、`1.x` 未知节点向 `UnsupportedNodeBox` 前向兼容降级、
/// 以及超深度/非法清单的非零拒绝。
#[test]
fn e2e_plugin_002_preview_cli_and_forward_compat_degradation() {
    let preview_bin = workspace_bin("zenpie-preview", "zenpie-preview");
    let tmp = tempfile::tempdir().expect("tmp");
    let plugin_dir = tmp.path().join("demo-plugin");
    std::fs::create_dir_all(&plugin_dir).expect("mkdir");
    std::fs::write(
        plugin_dir.join("plugin.toml"),
        r#"
schema_version = 1
id = "demo-preview-e2e"
name = "Demo Preview E2E"
version = "1.0.0"
abi_version = "1.0"
decl_version = "1.0"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/example/demo-preview-e2e"
description = "Preview E2E fixture"

[[modules]]
slot = "provider"
name = "demo"
cardinality = "multi"
"#,
    )
    .expect("write manifest");

    // 1. 合法插件 + decl_version 1.2 含未来未知节点：退出码 0、未知节点安全降级、已知节点完好
    let compat_ui = tmp.path().join("compat-ui.json");
    std::fs::write(
        &compat_ui,
        serde_json::to_string_pretty(&json!({
            "decl_version": "1.2",
            "layout": "form_settings",
            "nodes": [
                {
                    "type": "section",
                    "title": "Provider Overview",
                    "children": [
                        { "type": "key_value", "label": "Region", "value": "local" },
                        { "type": "quantum_sparkline_v2", "series": [1, 2, 3] }
                    ]
                }
            ]
        }))
        .expect("json"),
    )
    .expect("write ui");

    let out_json = Command::new(&preview_bin)
        .arg(&plugin_dir)
        .arg("--decl")
        .arg(&compat_ui)
        .arg("--json")
        .output()
        .expect("run zenpie-preview --json");
    assert!(
        out_json.status.success(),
        "preview failed: {}",
        String::from_utf8_lossy(&out_json.stderr)
    );
    let parsed: Value =
        serde_json::from_slice(&out_json.stdout).expect("parse preview json output");
    assert_eq!(parsed["plugin_id"], "demo-preview-e2e");
    assert_eq!(parsed["decl_version"], "1.2");
    assert_eq!(parsed["unknown_nodes"], 1);
    assert_eq!(parsed["total_nodes"], 3);
    let tree = parsed["rendered_tree"].as_str().expect("rendered_tree");
    assert!(tree.contains("Region: local"));
    assert!(tree.contains("[UnsupportedNodeBox]"));

    // 2. 超过 MAX_DEPTH 的非法声明树：必须以非零退出码拒绝
    let mut deep = json!({ "type": "key_value", "label": "k", "value": "v" });
    for i in 0..=MAX_DEPTH {
        deep = json!({ "type": "section", "title": format!("lvl-{i}"), "children": [deep] });
    }
    let deep_ui = tmp.path().join("deep-ui.json");
    std::fs::write(
        &deep_ui,
        serde_json::to_string_pretty(&json!({
            "decl_version": "1.0",
            "layout": "form_settings",
            "nodes": [deep]
        }))
        .expect("json"),
    )
    .expect("write deep");
    let out_deep = Command::new(&preview_bin)
        .arg(&plugin_dir)
        .arg("--decl")
        .arg(&deep_ui)
        .output()
        .expect("run deep preview");
    assert!(
        !out_deep.status.success(),
        "over-depth tree must fail with non-zero exit code"
    );

    // 3. 非法 plugin.toml：必须以非零退出码拒绝
    let bad_dir = tmp.path().join("bad-plugin");
    std::fs::create_dir_all(&bad_dir).expect("mkdir bad");
    std::fs::write(bad_dir.join("plugin.toml"), "id = \"BAD_UPPER\"\n").expect("write bad");
    let out_bad = Command::new(&preview_bin)
        .arg(&bad_dir)
        .output()
        .expect("run bad preview");
    assert!(
        !out_bad.status.success(),
        "invalid manifest must fail with non-zero exit code"
    );
}
