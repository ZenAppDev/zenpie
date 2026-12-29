//! Offline upgrade-compatibility & reserved-skill regression tests for 0.2.x / 0.3.x -> 0.4.0-rc.1.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use zenpie_agent::skills_external::scan_external_skills_with_roots;
use zenpie_agent::{AgentSkillRoot, DYNAMIC_SKILLS_ROUTER_NAME};
use zenpie_core::Strategy;
use zenpie_core::config::{GatewayConfig, PoolSpec, StoredKey, key_context};
use zenpie_core::crypto::MasterKey;
use zenpie_gui_model::federation::DesktopNodeStore;
use zenpie_gui_model::prefs::DesktopPrefs;
use zenpie_gui_model::tokens::AppearanceMode;

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("unix epoch")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "zenpie-upgrade-{tag}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn legacy_v02_v03_data_directory_upgrades_cleanly_to_v04_rc1_without_losing_keys_or_nodes() {
    let root = temp_dir("v02-v03");
    let config_dir = root.join("config");
    let data_dir = root.join("data");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&data_dir).expect("mkdir data");

    // 1. Legacy 0.2.x / 0.3.x desktop.json (missing new `favorite_models` and extra keys).
    let legacy_desktop = zenpie_x::json::json!({
        "schema_version": 1,
        "appearance_mode": "dark",
        "close_to_tray": false,
        "reduce_motion": true,
        "hide_accounts": true,
        "last_page": "overview",
        "last_scope": "local",
        "oobe_completed": true
    });
    fs::write(
        config_dir.join("desktop.json"),
        zenpie_x::json::to_vec_pretty(&legacy_desktop).expect("serialize legacy desktop.json"),
    )
    .expect("write legacy desktop.json");

    // 2. Legacy 0.3.x desktop-nodes.json (remote workspace registry).
    let legacy_nodes = zenpie_x::json::json!([
        {
            "id": "office-mac",
            "name": "Office Mac Studio",
            "zone": "intranet",
            "inference_url": "http://192.168.1.20:3625",
            "admin_url": "http://192.168.1.20:3626",
            "admin_key": "zpa_legacy_test_only_key_123456"
        }
    ]);
    fs::write(
        data_dir.join("desktop-nodes.json"),
        zenpie_x::json::to_vec_pretty(&legacy_nodes).expect("serialize legacy desktop-nodes.json"),
    )
    .expect("write legacy desktop-nodes.json");

    // 3. Legacy master.key + encrypted gateway.json key pool.
    let master_path = data_dir.join("master.key");
    let master_key = MasterKey::load(&master_path, true).expect("create legacy master.key");
    let aad = key_context("provider-custom", "anthropic", 1);
    let encrypted_secret = master_key
        .seal(&aad, b"sk-ant-legacy-test-key-987654")
        .expect("seal legacy api key");

    let mut legacy_gw = GatewayConfig::default();
    legacy_gw.keypools.insert(
        "provider-custom".into(),
        BTreeMap::from([(
            "anthropic".into(),
            PoolSpec {
                strategy: Strategy::Failover,
                keys: vec![StoredKey {
                    id: 1,
                    label: "primary-legacy".into(),
                    secret: encrypted_secret,
                    weight: 1,
                    priority: 0,
                }],
            },
        )]),
    );
    let gw_path = data_dir.join("gateway.json");
    legacy_gw.save(&gw_path).expect("save legacy gateway.json");

    // --- Upgrade & reload under 0.4.0-rc.1 ---
    let (mut prefs, warning) = DesktopPrefs::load(&config_dir);
    assert!(
        warning.is_none(),
        "legacy desktop.json should load cleanly without warning: {warning:?}"
    );
    assert_eq!(prefs.appearance_mode, AppearanceMode::Dark);
    assert!(!prefs.close_to_tray);
    assert!(prefs.reduce_motion);
    assert!(prefs.hide_accounts);
    assert!(prefs.favorite_models.is_empty());

    // Saving new 0.4.0-rc.1 fields preserves all legacy preferences.
    prefs.favorite_models = vec!["anthropic/claude-sonnet-4-6".into()];
    prefs.save(&config_dir).expect("save upgraded desktop.json");
    let (reloaded_prefs, reload_warn) = DesktopPrefs::load(&config_dir);
    assert!(reload_warn.is_none());
    assert_eq!(reloaded_prefs.appearance_mode, AppearanceMode::Dark);
    assert_eq!(
        reloaded_prefs.favorite_models,
        vec!["anthropic/claude-sonnet-4-6"]
    );

    // Remote node registry survives cleanly.
    let nodes = DesktopNodeStore::in_data_dir(&data_dir)
        .load()
        .expect("load legacy desktop-nodes.json");
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].id, "office-mac");
    assert_eq!(nodes[0].name, "Office Mac Studio");
    assert_eq!(
        nodes[0].admin_key.as_deref(),
        Some("zpa_legacy_test_only_key_123456")
    );

    // Master key + encrypted gateway.json key pool decrypt identically with zero loss.
    let reloaded_key = MasterKey::load(&master_path, false).expect("reload master.key");
    let reloaded_gw =
        GatewayConfig::load(&gw_path, &reloaded_key).expect("reload legacy gateway.json");
    let pool = reloaded_gw
        .keypools
        .get("provider-custom")
        .and_then(|m| m.get("anthropic"))
        .expect("legacy key pool preserved");
    assert_eq!(pool.keys.len(), 1);
    let decrypted = reloaded_key
        .open(&aad, &pool.keys[0].secret)
        .expect("open legacy secret after upgrade");
    assert_eq!(decrypted, b"sk-ant-legacy-test-key-987654");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn external_skill_scan_excludes_reserved_zenpie_skills_router_dir() {
    let root = temp_dir("reserved-skill");
    let home_dir = root.join("home");
    let data_dir = root.join("data");
    let skills_root = home_dir.join(".claude/skills");
    let reserved = skills_root.join(DYNAMIC_SKILLS_ROUTER_NAME);
    let user_skill = skills_root.join("my-real-skill");
    fs::create_dir_all(&reserved).expect("mkdir reserved router skill");
    fs::create_dir_all(&user_skill).expect("mkdir user skill");
    fs::write(
        reserved.join("SKILL.md"),
        "---\nname: zenpie-skills\ndescription: internal router\n---\n",
    )
    .expect("write reserved SKILL.md");
    fs::write(
        user_skill.join("SKILL.md"),
        "---\nname: my-real-skill\ndescription: real user skill\n---\n",
    )
    .expect("write user SKILL.md");

    let agent_roots = vec![AgentSkillRoot {
        agent_id: "agent-claude".into(),
        source_label: "Claude Code".into(),
        dir: skills_root,
    }];
    let scanned =
        scan_external_skills_with_roots(&home_dir, &data_dir, &agent_roots, &BTreeSet::new())
            .expect("scan external skills");

    assert!(
        scanned
            .iter()
            .all(|s| !s.id.eq_ignore_ascii_case(DYNAMIC_SKILLS_ROUTER_NAME)),
        "reserved `{DYNAMIC_SKILLS_ROUTER_NAME}` must never surface as an external skill: {scanned:?}"
    );
    assert!(
        scanned.iter().any(|s| s.id == "my-real-skill"),
        "legitimate external skill must still be discovered"
    );

    let _ = fs::remove_dir_all(&root);
}
