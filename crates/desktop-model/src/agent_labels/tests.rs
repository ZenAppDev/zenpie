use super::*;

#[test]
fn list_agents_json_registers_label_short_label_aliases_and_skills_dir() {
    let mut reg = AgentLabelRegistry::new();
    let payload = json!([
        {
            "id": "nova",
            "label": "Nova Coder",
            "short_label": "Nova",
            "aliases": ["nova-coder", "nova_cli"],
            "binary": "nova",
            "scopes": ["global", "workspace"],
            "skills": true,
            "skills_dir": "~/.nova/agent/skills"
        }
    ]);

    assert_eq!(
        reg.register_from_list_agents_json(&payload, Some("agent-nova")),
        1
    );
    assert_eq!(reg.canonical_key("nova"), "nova");
    assert_eq!(reg.canonical_key("agent-nova"), "nova");
    assert_eq!(reg.canonical_key("nova-coder"), "nova");
    assert_eq!(reg.canonical_key("nova_cli"), "nova");
    assert_eq!(reg.canonical_key("Nova Coder Adapter"), "nova");
    assert_eq!(reg.canonical_key("novacoder"), "nova");

    assert_eq!(reg.resolve_label("nova-coder"), "Nova Coder");
    assert_eq!(reg.resolve_label("agent-nova"), "Nova Coder");
    assert_eq!(reg.resolve_short_label("nova-coder"), "Nova");
    assert_eq!(reg.resolve_short_label("agent-nova"), "Nova");
    assert_eq!(
        reg.entry("nova-coder")
            .and_then(|e| e.skills_dir.as_deref()),
        Some("~/.nova/agent/skills")
    );
}

#[test]
fn list_agents_json_supports_tool_and_name_fields_and_defaults_short_label() {
    let mut reg = AgentLabelRegistry::new();
    let payload = json!({
        "agents": [
            {
                "tool": "agent-spark",
                "name": "Spark Studio Adapter",
                "aliases": ["spark-cli"]
            }
        ]
    });

    assert_eq!(reg.register_from_list_agents_json(&payload, None), 1);
    assert_eq!(reg.canonical_key("spark-cli"), "spark");
    assert_eq!(reg.resolve_label("spark-cli"), "Spark Studio");
    assert_eq!(reg.resolve_short_label("spark-cli"), "Spark Studio");
}

#[test]
fn authority_precedence_prefers_list_agents_over_display_name_and_catalog() {
    let mut reg = AgentLabelRegistry::new();
    reg.register_plugin_name("agent-comet", "Comet Adapter", AgentLabelSource::Catalog);
    assert_eq!(reg.resolve_label("comet"), "Comet");

    reg.register_plugin_name(
        "agent-comet",
        "Comet Code Adapter",
        AgentLabelSource::DisplayName,
    );
    assert_eq!(reg.resolve_label("comet"), "Comet Code");

    let list_json = json!([{
        "id": "comet",
        "label": "Comet Pro",
        "short_label": "CMT",
        "aliases": ["comet-pro"]
    }]);
    reg.register_from_list_agents_json(&list_json, Some("agent-comet"));
    assert_eq!(reg.resolve_label("comet"), "Comet Pro");
    assert_eq!(reg.resolve_short_label("comet"), "CMT");
    assert_eq!(reg.canonical_key("comet-pro"), "comet");

    reg.register_plugin_name("agent-comet", "Old Catalog Name", AgentLabelSource::Catalog);
    assert_eq!(reg.resolve_label("comet"), "Comet Pro");
    assert_eq!(reg.resolve_short_label("comet"), "CMT");
}

#[test]
fn generic_fallback_strips_prefix_and_adapter_suffix_without_hardcoding() {
    let reg = AgentLabelRegistry::new();

    assert_eq!(reg.resolve_label("agent-my-tool"), "My Tool");
    assert_eq!(reg.resolve_label("agent_acme_cli"), "Acme Cli");
    assert_eq!(reg.resolve_label("OpenCode Adapter"), "OpenCode");
    assert_eq!(reg.resolve_label("Zed adapter"), "Zed");
    assert_eq!(reg.resolve_label("My Tool 适配器"), "My Tool");
    assert_eq!(reg.resolve_label("   "), "");
    assert_eq!(reg.resolve_label("Adapter"), "");

    assert_eq!(
        reg.resolve_label_with_fallback("agent-custom", "Cursor Adapter"),
        "Cursor"
    );
    assert_eq!(
        reg.resolve_label_with_fallback("agent-custom", " Adapter"),
        "Custom"
    );
    assert_eq!(reg.resolve_short_label("agent-my-tool"), "My Tool");
    assert_eq!(reg.canonical_key("OpenCode Adapter"), "opencode");
    assert_eq!(reg.canonical_key("agent-my-tool"), "my-tool");
}

#[test]
fn parse_manifest_ui_label_extracts_only_ui_section_label() {
    let toml = r#"
id = "agent-orbit"
name = "Orbit Adapter"
label = "Should Not Match Top Level"

[ui]
nav_slot = "agents"
label = "Orbit IDE" # inline comment

[capabilities]
label = "Also Ignored"
"#;
    assert_eq!(parse_manifest_ui_label(toml).as_deref(), Some("Orbit IDE"));
}

#[test]
fn live_agent_rows_and_plugin_snapshots_hydrate_registry_dynamically() {
    use crate::agent_sync::{AgentPrivateState, AgentRulesSupport, AgentSyncPolicy};
    use crate::plugins::{
        CatalogPluginRow, InstalledPluginRow, LocalPluginsSnapshot, PluginHost,
        RemoteCatalogSnapshot,
    };
    use zenpie_api::{RegistryEntryInfo, RegistrySlot};

    let mut reg = AgentLabelRegistry::new();
    let catalog = RemoteCatalogSnapshot {
        catalog: vec![CatalogPluginRow {
            source_id: "official".into(),
            entry: RegistryEntryInfo {
                id: "agent-zephyr".into(),
                name: "Zephyr IDE Adapter".into(),
                slots: vec![RegistrySlot {
                    slot: "agent".into(),
                    cardinality: "multi".into(),
                }],
                ..RegistryEntryInfo::default()
            },
            host: PluginHost::Local,
            installed: false,
            new_in_registry: false,
            incompatible: None,
        }],
        ..RemoteCatalogSnapshot::default()
    };
    reg.register_remote_catalog(&catalog);
    assert_eq!(reg.resolve_label("zephyr"), "Zephyr IDE");
    assert_eq!(reg.canonical_key("Zephyr IDE"), "zephyr");

    let local = LocalPluginsSnapshot {
        installed: vec![InstalledPluginRow {
            id: "agent-zephyr".into(),
            name: "Zephyr Pro Adapter".into(),
            version: "1.0.0".into(),
            kind: "wasm".into(),
            slots: vec!["agent".into()],
            host: PluginHost::Local,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "运行中".into(),
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: vec![],
            capabilities: Value::Null,
        }],
        ..LocalPluginsSnapshot::default()
    };
    reg.register_local_plugins(&local);
    assert_eq!(reg.resolve_label("zephyr"), "Zephyr Pro");

    let rows = vec![LiveAgentRow {
        plugin_id: "agent-quasar".into(),
        name: "Quasar Code Adapter".into(),
        version: "0.1.0".into(),
        active: true,
        detected: true,
        binary_path: Some("/usr/local/bin/quasar".into()),
        last_snapshot: None,
        rules_support: AgentRulesSupport::default(),
        private_state: AgentPrivateState::default(),
        policy: AgentSyncPolicy::default(),
        launch_status: None,
    }];
    reg.register_live_agent_rows(&rows);
    assert_eq!(reg.resolve_label("quasar"), "Quasar Code");
    assert_eq!(reg.canonical_key("quasar-code"), "quasar");
    assert_eq!(reg.resolve_label("quasar_code"), "Quasar Code");
}

#[tokio::test]
async fn sync_from_local_host_prefers_manifest_ui_label() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = zenpie_x::dirs::Dirs::under(tmp.path());
    dirs.ensure().expect("dirs");
    let pdir = dirs.plugins().join("agent-helios");
    std::fs::create_dir_all(&pdir).expect("mkdir");
    std::fs::write(
        pdir.join("plugin.toml"),
        r#"
schema_version = 1
id = "agent-helios"
name = "Helios Adapter"
version = "1.0.0"
abi_version = "1.0"
decl_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/agent-helios"
description = "test agent"

[ui]
nav_slot = "none"
layout = "grid_cards"
label = "Helios Studio"

[[modules]]
slot = "agent"
name = "helios"
cardinality = "multi"
"#,
    )
    .expect("write manifest");

    let host = LocalHost::open_for_current_user_dirs(dirs).expect("open host");
    host.refresh().await.expect("refresh");
    assert!(
        host.has_plugin("agent-helios"),
        "manifest must scan into LocalHost"
    );
    sync_from_local_host(&host);

    assert_eq!(resolve_agent_label("agent-helios"), "Helios Studio");
    assert_eq!(resolve_agent_label("helios-studio"), "Helios Studio");
    assert_eq!(canonical_agent_key("Helios Studio"), "helios");
}

#[test]
fn parses_valid_launch_spec_binary_and_probe_paths_and_rejects_invalid_launch() {
    let mut reg = AgentLabelRegistry::new();
    let payload = json!([
        {
            "id": "nova",
            "label": "Nova CLI",
            "binary": "nova",
            "probe_paths": ["~/.local/bin/nova"],
            "auth_delivery": {
                "kind": "env_vars",
                "agent_key_id": "nova",
                "notice": "Shell wrapper enabled"
            },
            "launch": {
                "env": {
                    "NOVA_API_KEY": "{key}",
                    "NOVA_BASE_URL": "{url}"
                },
                "args": ["--settings", "{config}"],
                "config_path": "~/.nova/zenpie-settings.json",
                "model_field": "model",
                "model_flag": "--model",
                "plain_args": ["remote-control", "--remote-control"]
            }
        },
        {
            "id": "broken-launch",
            "label": "Broken",
            "launch": {
                "env": { "bad_lower": "{key}" }
            }
        }
    ]);
    assert_eq!(
        reg.register_from_list_agents_json(&payload, Some("agent-nova")),
        2
    );

    let nova = reg.entry("agent-nova").expect("nova entry");
    let spec = nova.launch.clone().expect("valid launch spec");
    assert_eq!(
        spec.env.get("NOVA_API_KEY").map(String::as_str),
        Some("{key}")
    );
    assert_eq!(spec.args, vec!["--settings", "{config}"]);
    assert_eq!(
        spec.config_path.as_deref(),
        Some("~/.nova/zenpie-settings.json")
    );
    assert_eq!(spec.model_field.as_deref(), Some("model"));
    assert_eq!(spec.model_flag.as_deref(), Some("--model"));
    assert_eq!(nova.binary.as_deref(), Some("nova"));
    assert_eq!(nova.probe_paths, vec!["~/.local/bin/nova"]);

    // Lower-authority DisplayName update must not clobber launch / binary / probe_paths.
    reg.register_plugin_name("agent-nova", "Nova", AgentLabelSource::DisplayName);
    let preserved = reg.entry("nova").expect("preserved");
    assert_eq!(preserved.launch.as_ref(), Some(&spec));
    assert_eq!(preserved.binary.as_deref(), Some("nova"));
    assert_eq!(preserved.probe_paths, vec!["~/.local/bin/nova"]);

    // Invalid launch spec must be dropped while keeping display metadata intact.
    let broken = reg.entry("broken-launch").expect("broken entry");
    assert!(broken.launch.is_none());
}
