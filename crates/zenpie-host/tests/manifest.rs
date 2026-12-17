//! `plugin.toml` 与 Stage 0/1 的外部验收测试。
//!
//! 用例对应 `zenpie-host/src/manifest.rs` 的清单规则，包括那份完整的
//! `mcp-hub` 示例清单——如果我们的解析器装不下这份示例，就是实现错了。

use zenpie_host::{
    Activation, Cardinality, HostPolicy, Manifest, ManifestError, NavSlot, PluginKind, Slot,
    combine_sha256, scan_dir,
};

/// 完整的 `mcp-hub` 示例清单，原样照抄。
const MCP_HUB: &str = r#"
schema_version = 1
id = "mcp-hub"
name = "MCP Hub"
version = "1.0.0"
abi_version = "1.0"
decl_version = "1.0"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/ZenAppDev/zenpie-plugins"
license = "MIT"
description = "Unified MCP hub exposing external MCP servers and web_search/fetch tools with KeyPool scheduling"

[[modules]]
slot = "mcp"
name = "default"
cardinality = "exclusive"

[ui]
nav_slot = "capability"
layout = "master_detail"
label = "MCP"
icon = "icon.svg"

[capabilities]
http_allow_hosts = ["api.tavily.com", "api.exa.ai", "api.search.brave.com"]
use_slots = ["skills"]
storage = true
agent_paths = []
probe_binaries = []

[limits]
max_memory_mb = 64
call_timeout_ms = 15000
idle_reclaim_secs = 300
"#;

/// 本地 Agent 插件形态的示例清单。
const AGENT_CODEX: &str = r#"
schema_version = 1
id = "agent-codex"
name = "Codex Agent"
version = "1.0.0"
abi_version = "1.0"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/ZenAppDev/zenpie-plugins"
description = "Codex 配置适配"

[[modules]]
slot = "agent"
name = "default"
cardinality = "multi"

[ui]
nav_slot = "none"

[capabilities]
http_allow_hosts = []
agent_paths = ["$HOME/.codex/**"]
probe_binaries = ["codex"]
"#;

fn parse_ok(text: &str) -> Manifest {
    let m = Manifest::parse(text).expect("清单必须能解析");
    m.validate(&HostPolicy::default())
        .expect("清单必须通过校验");
    m
}

// ---------- 规范原文示例 ----------

#[test]
fn parses_the_spec_example_verbatim() {
    let m = parse_ok(MCP_HUB);
    assert_eq!(m.id, "mcp-hub");
    assert_eq!(m.kind, PluginKind::Wasm);
    assert_eq!(m.activation, Activation::Lazy);
    assert_eq!(m.primary_slot(), Some(Slot::Mcp));
    assert_eq!(m.capabilities.http_allow_hosts.len(), 3);
    assert!(m.capabilities.storage);
    assert_eq!(m.limits.max_memory_mb, Some(64));
    assert_eq!(m.ui.as_ref().map(|u| u.nav_slot), Some(NavSlot::Capability));
}

#[test]
fn parses_local_agent_example() {
    let m = parse_ok(AGENT_CODEX);
    assert_eq!(m.primary_slot(), Some(Slot::Agent));
    assert_eq!(
        m.modules[0].cardinality,
        Cardinality::Multi,
        "agent 槽位是多例"
    );
    assert_eq!(m.ui.as_ref().map(|u| u.nav_slot), Some(NavSlot::None));
    assert_eq!(m.capabilities.agent_paths, vec!["$HOME/.codex/**"]);
    assert_eq!(m.capabilities.probe_binaries, vec!["codex"]);
}

// ---------- 槽位与基数 ----------

#[test]
fn slot_cardinality_is_a_host_rule() {
    assert_eq!(Slot::ALL.len(), 9);
    for exclusive in [Slot::Router, Slot::Mcp, Slot::Skills, Slot::Protocol] {
        assert_eq!(exclusive.cardinality(), Cardinality::Exclusive);
    }
    for multi in [
        Slot::Provider,
        Slot::Agent,
        Slot::Middleware,
        Slot::Observer,
        Slot::Tools,
    ] {
        assert_eq!(multi.cardinality(), Cardinality::Multi);
    }
    assert_eq!(Slot::Tools.as_str(), "tools");
    assert_eq!(Slot::parse("tools"), Some(Slot::Tools));
}

#[test]
fn plugin_kind_as_str_matches_kebab_case_serde() {
    for (kind, expected) in [
        (PluginKind::Declarative, "declarative"),
        (PluginKind::Wasm, "wasm"),
        (PluginKind::RustDylib, "rust-dylib"),
    ] {
        assert_eq!(kind.as_str(), expected);
        let serialized = serde_json::to_value(kind).expect("serialize kind");
        assert_eq!(serialized, serde_json::Value::String(expected.to_string()));
    }
}

#[test]
fn parses_and_validates_tools_slot_manifest() {
    let tools_manifest = r#"
schema_version = 1
id = "tool-cleaner"
name = "Cache & Plugin Cleaner"
version = "0.0.1"
abi_version = "1.0"
decl_version = "1.0"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/ZenAppDev/zenpie-plugins"
description = "清理残留插件缓存与孤儿快照的维护工具"

[[modules]]
slot = "tools"
name = "default"
cardinality = "multi"

[ui]
nav_slot = "none"

[capabilities]
storage = true
"#;
    let m = parse_ok(tools_manifest);
    assert_eq!(m.primary_slot(), Some(Slot::Tools));
    assert_eq!(m.modules[0].cardinality, Cardinality::Multi);

    let bad_exclusive =
        tools_manifest.replace(r#"cardinality = "multi""#, r#"cardinality = "exclusive""#);
    let err = Manifest::parse(&bad_exclusive)
        .expect("parse")
        .validate(&HostPolicy::default())
        .expect_err("tools 伪报为 exclusive 必须拒绝");
    assert!(matches!(err, ManifestError::CardinalityMismatch { .. }));

    let bad_nav = tools_manifest.replace(
        "nav_slot = \"none\"",
        "nav_slot = \"capability\"\nlayout = \"dashboard\"",
    );
    let err_nav = Manifest::parse(&bad_nav)
        .expect("parse")
        .validate(&HostPolicy::default())
        .expect_err("tools 多例槽位不得进入能力中心侧栏");
    assert!(matches!(err_nav, ManifestError::InvalidNavSlot { .. }));
}

#[test]
fn rejects_lying_about_cardinality() {
    // 清单伪报：独占槽位声明成 multi，必须拒绝（清单 `cardinality` 一致性，规则在 `manifest.rs`）。
    let text = MCP_HUB.replace(r#"cardinality = "exclusive""#, r#"cardinality = "multi""#);
    let m = Manifest::parse(&text).expect("语法仍合法");
    let err = m.validate(&HostPolicy::default()).expect_err("必须拒绝");
    assert!(matches!(err, ManifestError::CardinalityMismatch { .. }));
}

#[test]
fn local_slots_do_not_run_in_gateway() {
    assert!(!Slot::Skills.runs_in_gateway());
    assert!(!Slot::Agent.runs_in_gateway());
    assert!(Slot::Provider.runs_in_gateway());
    assert!(Slot::Mcp.runs_in_gateway());
    assert!(Slot::Protocol.runs_in_gateway());
    assert!(Slot::Tools.runs_in_gateway());
}

// ---------- 版本兼容 ----------

#[test]
fn rejects_wrong_schema_version() {
    let text = MCP_HUB.replace("schema_version = 1", "schema_version = 2");
    let m = Manifest::parse(&text).expect("语法合法");
    let err = m.validate(&HostPolicy::default()).expect_err("必须拒绝");
    assert!(matches!(
        err,
        ManifestError::UnsupportedSchemaVersion { actual: 2, .. }
    ));
}

fn with_abi(abi: &str) -> Manifest {
    let text = MCP_HUB.replace(
        r#"abi_version = "1.0""#,
        &format!(r#"abi_version = "{abi}""#),
    );
    Manifest::parse(&text).expect("语法合法")
}

#[test]
fn accepts_current_and_legacy_1_0_abi() {
    // 1.1 是当前代，1.0 是同主版本兼容代；预发布 0.1 已退役（ADR-0011）。
    for abi in ["1.1", "1.0"] {
        with_abi(abi)
            .validate(&HostPolicy::default())
            .unwrap_or_else(|e| panic!("{abi} 应兼容：{e}"));
    }
}

#[test]
fn rejects_unsupported_abi() {
    // 预发布 0.1 已退役；1.x 次版本高于宿主、主版本不同、格式不对：一律拒绝
    for abi in [
        "0.1", "0.0.1", "1.2", "2.0", "0.9", "0.2", "1.0.0", "x.y", "",
    ] {
        let err = with_abi(abi)
            .validate(&HostPolicy::default())
            .expect_err(abi);
        assert!(
            matches!(err, ManifestError::IncompatibleAbiVersion { .. }),
            "{abi}: {err}"
        );
    }
}

#[test]
fn rejects_legacy_0_1_decl_version() {
    let text = MCP_HUB.replace(r#"decl_version = "1.0""#, r#"decl_version = "0.1""#);
    let m = Manifest::parse(&text).expect("语法合法");
    let err = m
        .validate(&HostPolicy::default())
        .expect_err("0.1 decl 必须拒绝");
    assert!(
        matches!(err, ManifestError::IncompatibleDeclVersion { .. }),
        "{err}"
    );
}

#[test]
fn version_matching_follows_semver_from_1_0() {
    use zenpie_host::version_supported;
    let host = ["1.2"];
    assert!(version_supported("1.0", &host), "1.x 次版本向下兼容");
    assert!(version_supported("1.2", &host));
    assert!(!version_supported("1.3", &host));
    assert!(!version_supported("0.1", &host), "0.x 预发布版本不再受支持");
    assert!(!version_supported("0.2", &host));
    assert!(version_supported("1", &host), "缺省次版本视为 0");
}

// ---------- 字段校验 ----------

#[test]
fn rejects_bad_plugin_ids() {
    for bad in ["", "A", "1", "-abc", "a b", "ab_c", &"x".repeat(64)] {
        let text = MCP_HUB.replace(r#"id = "mcp-hub""#, &format!(r#"id = "{bad}""#));
        let Ok(m) = Manifest::parse(&text) else {
            continue;
        };
        let err = m
            .validate(&HostPolicy::default())
            .expect_err("必须拒绝该 id");
        assert!(
            matches!(err, ManifestError::InvalidId { .. }),
            "id {bad:?} 应报 InvalidId，实际 {err:?}"
        );
    }
}

#[test]
fn accepts_two_char_id_at_the_lower_bound() {
    let text = MCP_HUB.replace(r#"id = "mcp-hub""#, r#"id = "ab""#);
    parse_ok(&text);
}

#[test]
fn rejects_non_https_repository() {
    let text = MCP_HUB.replace(
        r#"repository = "https://github.com/ZenAppDev/zenpie-plugins""#,
        r#"repository = "http://example.com/x""#,
    );
    let m = Manifest::parse(&text).expect("语法合法");
    assert!(matches!(
        m.validate(&HostPolicy::default()).expect_err("必须拒绝"),
        ManifestError::InvalidRepository { .. }
    ));
}

#[test]
fn rejects_manifest_without_modules() {
    let text = r#"
schema_version = 1
id = "empty"
name = "Empty"
version = "1.0.0"
abi_version = "1.0"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/x/y"
description = "没有模块"
"#;
    let m = Manifest::parse(text).expect("语法合法");
    assert!(matches!(
        m.validate(&HostPolicy::default()).expect_err("必须拒绝"),
        ManifestError::NoModules
    ));
}

#[test]
fn rejects_duplicate_module_names() {
    let text = MCP_HUB.replace(
        r#"[[modules]]
slot = "mcp"
name = "default"
cardinality = "exclusive""#,
        r#"[[modules]]
slot = "mcp"
name = "default"
cardinality = "exclusive"

[[modules]]
slot = "mcp"
name = "default"
cardinality = "exclusive""#,
    );
    let m = Manifest::parse(&text).expect("语法合法");
    assert!(matches!(
        m.validate(&HostPolicy::default()).expect_err("必须拒绝"),
        ManifestError::DuplicateModuleName { .. }
    ));
}

// ---------- 导航槽位防膨胀 ----------

#[test]
fn multi_slot_plugin_cannot_enter_capability_sidebar() {
    // 02-layout.md 的「侧栏不随插件数量变长」一节：多例插件不得直插主侧边栏。
    let text = AGENT_CODEX.replace(r#"nav_slot = "none""#, r#"nav_slot = "capability""#);
    let m = Manifest::parse(&text).expect("语法合法");
    assert!(matches!(
        m.validate(&HostPolicy::default()).expect_err("必须拒绝"),
        ManifestError::InvalidNavSlot { .. }
    ));
}

#[test]
fn capability_plugin_must_declare_a_layout() {
    let text = MCP_HUB.replace(r#"layout = "master_detail""#, "");
    let m = Manifest::parse(&text).expect("语法合法");
    let err = m.validate(&HostPolicy::default()).expect_err("必须拒绝");
    assert!(matches!(err, ManifestError::InvalidField { field, .. } if field == "ui.layout"));
}

// ---------- 最小权限 ----------

#[test]
fn capabilities_default_to_nothing() {
    let caps = zenpie_host::Capabilities::default();
    assert!(caps.is_empty());
    assert!(!caps.storage);
}

#[test]
fn rejects_agent_paths_outside_home() {
    let text = AGENT_CODEX.replace(
        r#"agent_paths = ["$HOME/.codex/**"]"#,
        r#"agent_paths = ["/etc/**"]"#,
    );
    let m = Manifest::parse(&text).expect("语法合法");
    assert!(matches!(
        m.validate(&HostPolicy::default()).expect_err("必须拒绝"),
        ManifestError::InvalidAgentPath { .. }
    ));
}

#[test]
fn rejects_agent_paths_with_traversal() {
    let text = AGENT_CODEX.replace(
        r#"agent_paths = ["$HOME/.codex/**"]"#,
        r#"agent_paths = ["$HOME/../etc/**"]"#,
    );
    let m = Manifest::parse(&text).expect("语法合法");
    assert!(matches!(
        m.validate(&HostPolicy::default()).expect_err("必须拒绝"),
        ManifestError::InvalidAgentPath { .. }
    ));
}

#[test]
fn rejects_probe_binaries_with_path_separators() {
    let text = AGENT_CODEX.replace(
        r#"probe_binaries = ["codex"]"#,
        r#"probe_binaries = ["/usr/bin/codex"]"#,
    );
    let m = Manifest::parse(&text).expect("语法合法");
    assert!(matches!(
        m.validate(&HostPolicy::default()).expect_err("必须拒绝"),
        ManifestError::InvalidProbeBinary { .. }
    ));
}

#[test]
fn non_local_slot_cannot_claim_agent_paths() {
    let text = MCP_HUB.replace(
        r#"agent_paths = []"#,
        r#"agent_paths = ["$HOME/.codex/**"]"#,
    );
    let m = Manifest::parse(&text).expect("语法合法");
    let err = m
        .validate(&HostPolicy::default())
        .expect_err("mcp 槽位不得探测本地路径");
    assert!(matches!(
        err,
        ManifestError::CapabilityNotAllowedForSlot { capability, .. } if capability == "agent_paths"
    ));
}

#[test]
fn private_network_capability_is_provider_only() {
    let provider = AGENT_CODEX
        .replace("slot = \"agent\"", "slot = \"provider\"")
        .replace(
            "agent_paths = [\"$HOME/.codex/**\"]",
            "agent_paths = []\nallow_private_network = true",
        )
        .replace("probe_binaries = [\"codex\"]", "probe_binaries = []");
    let m = parse_ok(&provider);
    assert!(m.capabilities.allow_private_network);

    let observer = MCP_HUB.replace(
        "storage = true",
        "storage = true\nallow_private_network = true",
    );
    let m = Manifest::parse(&observer).expect("语法合法");
    let err = m
        .validate(&HostPolicy::default())
        .expect_err("非 provider 不得声明内网能力");
    assert!(matches!(
        err,
        ManifestError::CapabilityNotAllowedForSlot { capability, .. }
            if capability == "allow_private_network"
    ));
}

#[test]
fn local_http_and_stdio_capabilities_are_mcp_only() {
    let mcp = MCP_HUB.replace(
        "storage = true",
        "storage = true\nallow_local_http = true\nmcp_stdio = true",
    );
    let m = parse_ok(&mcp);
    assert!(m.capabilities.allow_local_http);
    assert!(m.capabilities.mcp_stdio);

    let provider = mcp
        .replace("slot = \"mcp\"", "slot = \"provider\"")
        .replace("cardinality = \"exclusive\"", "cardinality = \"multi\"")
        .replace("nav_slot = \"capability\"", "nav_slot = \"none\"");
    let m = Manifest::parse(&provider).expect("语法合法");
    let err = m
        .validate(&HostPolicy::default())
        .expect_err("非 mcp 不得声明本机 MCP 能力");
    assert!(matches!(
        err,
        ManifestError::CapabilityNotAllowedForSlot { capability, .. }
            if capability == "allow_local_http"
    ));

    let provider_stdio_only = MCP_HUB
        .replace("storage = true", "storage = true\nmcp_stdio = true")
        .replace("slot = \"mcp\"", "slot = \"provider\"")
        .replace("cardinality = \"exclusive\"", "cardinality = \"multi\"")
        .replace("nav_slot = \"capability\"", "nav_slot = \"none\"");
    let m = Manifest::parse(&provider_stdio_only).expect("语法合法");
    let err = m
        .validate(&HostPolicy::default())
        .expect_err("非 mcp 不得单独声明 mcp_stdio");
    assert!(matches!(
        err,
        ManifestError::CapabilityNotAllowedForSlot { capability, .. }
            if capability == "mcp_stdio"
    ));
}

#[test]
fn rejects_allow_hosts_with_scheme_or_port() {
    for bad in [
        "https://api.tavily.com",
        "api.tavily.com:443",
        "api.tavily.com/v1",
        "*.tavily.com",
    ] {
        let text = MCP_HUB.replace(
            r#"http_allow_hosts = ["api.tavily.com", "api.exa.ai", "api.search.brave.com"]"#,
            &format!(r#"http_allow_hosts = ["{bad}"]"#),
        );
        let m = Manifest::parse(&text).expect("语法合法");
        let err = m.validate(&HostPolicy::default()).expect_err("必须拒绝");
        assert!(
            matches!(err, ManifestError::InvalidAllowHost { .. }),
            "{bad} 应报 InvalidAllowHost，实际 {err:?}"
        );
    }
}

#[test]
fn accepts_plain_hostnames() {
    parse_ok(MCP_HUB);
}

// ---------- 宿主策略 ----------

#[test]
fn headless_host_rejects_dylib_plugins() {
    // 03-plugin-abi.md 的「加载器的七个阶段」一节，准入阶段：远端无头默认 --allow-dylib-plugins=false。
    let text = MCP_HUB.replace(r#"kind = "wasm""#, r#"kind = "rust-dylib""#);
    let m = Manifest::parse(&text).expect("语法合法");
    assert!(
        m.validate(&HostPolicy::headless()).is_err(),
        "无头宿主必须拒绝 dylib 插件"
    );
    m.validate(&HostPolicy::default())
        .expect("桌面宿主允许 dylib");
}

// ---------- Stage 0/1 扫描 ----------

fn write_plugin(dir: &std::path::Path, manifest: &str, files: &[&str]) {
    std::fs::create_dir_all(dir).expect("建目录");
    std::fs::write(dir.join("plugin.toml"), manifest).expect("写清单");
    for file in files {
        let path = dir.join(file);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("建子目录");
        }
        std::fs::write(path, b"stub").expect("写产物");
    }
}

#[test]
fn scan_reports_missing_manifest() {
    let tmp = tempfile::tempdir().expect("临时目录");
    let dir = tmp.path().join("empty");
    std::fs::create_dir(&dir).expect("建目录");
    let err = scan_dir(&dir, &HostPolicy::default()).expect_err("必须报错");
    assert!(format!("{err}").contains("plugin.toml"));
}

#[test]
fn scan_reports_missing_wasm_entry() {
    let tmp = tempfile::tempdir().expect("临时目录");
    let dir = tmp.path().join("mcp-hub");
    write_plugin(&dir, MCP_HUB, &[]);
    let err = scan_dir(&dir, &HostPolicy::default()).expect_err("缺 plugin.wasm 必须报错");
    assert!(format!("{err}").contains("plugin.wasm"), "实际：{err}");
}

#[test]
fn scan_succeeds_when_all_entries_present() {
    let tmp = tempfile::tempdir().expect("临时目录");
    let dir = tmp.path().join("mcp-hub");
    write_plugin(&dir, MCP_HUB, &["plugin.wasm", "icon.svg"]);
    let (plugin, manifest) = scan_dir(&dir, &HostPolicy::default()).expect("应当扫描成功");
    assert_eq!(manifest.id, "mcp-hub");
    assert!(plugin.dir_name_matches_id);
}

#[test]
fn scan_does_not_require_icon_when_ui_absent() {
    let tmp = tempfile::tempdir().expect("临时目录");
    let dir = tmp.path().join("agent-codex");
    write_plugin(&dir, AGENT_CODEX, &["plugin.wasm"]);
    scan_dir(&dir, &HostPolicy::default()).expect("无 UI 的插件不需要 icon.svg");
}

#[test]
fn scan_root_is_isolated_per_plugin() {
    // 一个坏插件不能拖垮整次扫描。
    let tmp = tempfile::tempdir().expect("临时目录");
    write_plugin(
        &tmp.path().join("mcp-hub"),
        MCP_HUB,
        &["plugin.wasm", "icon.svg"],
    );
    write_plugin(
        &tmp.path().join("agent-codex"),
        AGENT_CODEX,
        &["plugin.wasm"],
    );
    std::fs::create_dir(tmp.path().join("broken")).expect("建目录");

    let report = zenpie_host::scan_root(tmp.path(), &HostPolicy::default());
    assert_eq!(report.plugins.len(), 2, "两个好插件都应加载");
    assert_eq!(report.failures.len(), 1, "坏目录应被单独记录");
}

#[test]
fn combined_hash_is_deterministic_across_scans() {
    let tmp = tempfile::tempdir().expect("临时目录");
    let dir = tmp.path().join("mcp-hub");
    write_plugin(&dir, MCP_HUB, &["plugin.wasm", "icon.svg"]);

    let read = |dir: &std::path::Path| {
        let mut map = std::collections::BTreeMap::new();
        for name in ["plugin.toml", "plugin.wasm", "icon.svg"] {
            map.insert(
                name.to_string(),
                std::fs::read(dir.join(name)).expect("读文件"),
            );
        }
        combine_sha256(&map)
    };
    let first = read(&dir);
    let second = read(&dir);
    assert_eq!(first, second);
    assert_eq!(first.len(), 64, "SHA-256 十六进制应为 64 字符");
}

#[test]
fn accepts_valid_replaces_and_rejects_self_or_invalid_id() {
    let valid = format!("replaces = [\"legacy-mcp\"]\n{MCP_HUB}");
    let m = parse_ok(&valid);
    assert_eq!(m.replaces, vec!["legacy-mcp".to_string()]);

    let self_rep = format!("replaces = [\"mcp-hub\"]\n{MCP_HUB}");
    let m_self = Manifest::parse(&self_rep).expect("parse");
    assert!(matches!(
        m_self.validate(&HostPolicy::default()).expect_err("self replace"),
        ManifestError::InvalidField { field, .. } if field == "replaces"
    ));

    let bad_rep = format!("replaces = [\"BAD_ID\"]\n{MCP_HUB}");
    let m_bad = Manifest::parse(&bad_rep).expect("parse");
    assert!(matches!(
        m_bad.validate(&HostPolicy::default()).expect_err("bad replace id"),
        ManifestError::InvalidField { field, .. } if field == "replaces"
    ));
}

#[test]
fn zenpie_skills_virtual_root_is_restricted_to_skills_slot() {
    let skills_manifest = r#"
schema_version = 1
id = "skills-hub"
name = "Skills Hub"
version = "1.1.0"
abi_version = "1.0"
decl_version = "1.0"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/ZenAppDev/zenpie-plugins"
description = "Skills hub with read-only lazy skill store access"

[[modules]]
slot = "skills"
name = "default"
cardinality = "exclusive"

[capabilities]
agent_paths = ["$ZENPIE_SKILLS/**"]
"#;
    parse_ok(skills_manifest);

    // agent 槽位不得声明 $ZENPIE_SKILLS/
    let agent_with_skills_root = AGENT_CODEX.replace(
        r#"agent_paths = ["$HOME/.codex/**"]"#,
        r#"agent_paths = ["$HOME/.codex/**", "$ZENPIE_SKILLS/**"]"#,
    );
    let m = Manifest::parse(&agent_with_skills_root).expect("parse");
    assert!(matches!(
        m.validate(&HostPolicy::default())
            .expect_err("agent cannot claim $ZENPIE_SKILLS"),
        ManifestError::CapabilityNotAllowedForSlot { .. }
    ));
}

#[test]
fn shell_wrapper_capability_defaults_false_and_is_agent_only() {
    let legacy = parse_ok(AGENT_CODEX);
    assert!(!legacy.capabilities.shell_wrapper);

    let agent_with_wrapper = AGENT_CODEX.replace(
        r#"probe_binaries = ["codex"]"#,
        "probe_binaries = [\"codex\"]\nshell_wrapper = true",
    );
    let parsed = parse_ok(&agent_with_wrapper);
    assert!(parsed.capabilities.shell_wrapper);
    assert!(!parsed.capabilities.is_empty());

    let mcp_with_wrapper =
        MCP_HUB.replace("storage = true", "storage = true\nshell_wrapper = true");
    let m = Manifest::parse(&mcp_with_wrapper).expect("parse");
    let err = m
        .validate(&HostPolicy::default())
        .expect_err("non-agent slot must not declare shell_wrapper");
    assert!(matches!(
        err,
        ManifestError::CapabilityNotAllowedForSlot { capability, .. }
            if capability == "shell_wrapper"
    ));
}
