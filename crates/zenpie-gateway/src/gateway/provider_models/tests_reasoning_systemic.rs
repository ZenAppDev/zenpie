//! Meta Muse 离线规则与全供应商系统性 `models.dev` 思考档位富化测试。

use serde_json::json;
use zenpie_api::ProviderModelItem;

use super::models_dev::parse_models_dev_catalog;
use super::reasoning::fallback_reasoning_efforts;
use super::store::{ProviderMeta, ProviderModelsStore};

#[test]
fn meta_muse_reasoning_efforts_resolve_via_models_dev_offline_and_upgrade_stale_cache() {
    let expected_full = vec!["minimal", "low", "medium", "high", "xhigh", "max"];
    let expected_no_max = vec!["minimal", "low", "medium", "high", "xhigh"];
    let expected_open = vec!["low", "medium", "high", "xhigh"];

    // 1. Offline fallback matrix for Meta Muse family
    let open_protos = vec!["openai".to_string()];
    assert_eq!(
        fallback_reasoning_efforts("meta/muse-ember-1.1", &open_protos, None, &[], &None),
        expected_full
    );
    assert_eq!(
        fallback_reasoning_efforts("muse-wonder-1.0", &open_protos, None, &[], &None),
        expected_full
    );
    assert_eq!(
        fallback_reasoning_efforts("meta/muse-spark-1.3", &open_protos, None, &[], &None),
        expected_full
    );
    assert_eq!(
        fallback_reasoning_efforts(
            "meta/muse-spark-1.3-contributor",
            &open_protos,
            None,
            &[],
            &None
        ),
        expected_no_max
    );
    assert_eq!(
        fallback_reasoning_efforts("meta/muse-spark-1.2", &open_protos, None, &[], &None),
        expected_no_max
    );
    assert_eq!(
        fallback_reasoning_efforts("meta/muse-spark-1.1", &open_protos, None, &[], &None),
        expected_no_max
    );
    assert_eq!(
        fallback_reasoning_efforts("meta/muse-spark-open", &open_protos, None, &[], &None),
        expected_open
    );
    assert_eq!(
        fallback_reasoning_efforts("muse-glimmer-1.0", &open_protos, None, &[], &None),
        expected_open
    );

    // 2. Store with stale generic ["low", "medium", "high"] cached under provider_id = "zenmux-builder"
    //    MUST upgrade both offline (no models.dev cache) and with models.dev cache.
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
    let stale_item = ProviderModelItem {
        id: "meta/muse-ember-1.1".to_string(),
        name: "Muse Ember 1.1".to_string(),
        protocols: vec!["openai".to_string()],
        capabilities: Some(json!({"reasoning": true})),
        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
        ..ProviderModelItem::default()
    };
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-zenmux",
            provider_id: "zenmux-builder",
            label: "ZenMux Builder",
            pool: "zenmux-builder",
            protocols: &open_protos,
        },
        Ok(vec![stale_item.clone()]),
        10,
        1_000,
    );
    // Also record under a non-zenmux custom relay with stale generic ["low","medium","high"]
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-custom",
            provider_id: "my-relay",
            label: "My Relay",
            pool: "my-relay",
            protocols: &open_protos,
        },
        Ok(vec![
            stale_item,
            ProviderModelItem {
                id: "custom/explicit-ladder".to_string(),
                name: "Explicit".to_string(),
                protocols: vec!["openai".to_string()],
                capabilities: Some(json!({"reasoning": true})),
                reasoning_efforts: vec!["low".into(), "high".into()],
                ..ProviderModelItem::default()
            },
        ]),
        10,
        1_000,
    );

    // Offline upgrade (before models.dev is populated)
    let snap_offline = store.snapshot(1_010);
    let zm_offline = snap_offline
        .providers
        .iter()
        .find(|p| p.provider_id == "zenmux-builder")
        .expect("zenmux-builder");
    assert_eq!(zm_offline.models[0].reasoning_efforts, expected_full);
    let (_, found_offline) = store
        .find_model("provider-zenmux", "zenmux-builder", "meta/muse-ember-1.1")
        .expect("find_model offline");
    assert_eq!(found_offline.reasoning_efforts, expected_full);

    let custom_offline = snap_offline
        .providers
        .iter()
        .find(|p| p.provider_id == "my-relay")
        .expect("my-relay");
    assert_eq!(custom_offline.models[0].reasoning_efforts, expected_full);
    // Non-generic explicit upstream ladder on custom provider MUST be preserved
    assert_eq!(
        custom_offline.models[1].reasoning_efforts,
        vec!["low", "high"]
    );

    // With models.dev catalog populated (meta maker catalog + zenmux provider catalog)
    let catalog_json = json!({
        "meta": {
            "models": {
                "muse-ember-1.1": {
                    "id": "muse-ember-1.1",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["minimal", "low", "medium", "high", "xhigh", "max"]}
                    ]
                }
            }
        },
        "zenmux": {
            "models": {
                "meta/muse-ember-1.1": {
                    "id": "meta/muse-ember-1.1",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["low", "medium", "high"]}
                    ]
                }
            }
        }
    });
    store
        .models_dev
        .save_catalog(parse_models_dev_catalog(&catalog_json), 1_000);

    let snap_live = store.snapshot(1_020);
    let zm_live = snap_live
        .providers
        .iter()
        .find(|p| p.provider_id == "zenmux-builder")
        .expect("zenmux-builder");
    assert_eq!(
        zm_live.models[0].reasoning_efforts, expected_full,
        "maker catalog providers.meta.muse-ember-1.1 must win over lagging zenmux catalog"
    );
    let (_, found_live) = store
        .find_model("provider-zenmux", "zenmux-builder", "meta/muse-ember-1.1")
        .expect("find_model live");
    assert_eq!(found_live.reasoning_efforts, expected_full);
}

#[test]
fn models_dev_systemic_lookup_covers_dynamic_vendors_plan_suffixes_bare_cross_catalog_and_all_aggregators()
 {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open_with_ttl(dir.path(), 1800);

    let catalog_json = json!({
        "acme": {
            "models": {
                "quantum-2.0": {
                    "id": "quantum-2.0",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["low", "medium", "high", "xhigh", "max"]}
                    ]
                }
            }
        },
        "upstage": {
            "models": {
                "solar-pro4": {
                    "id": "solar-pro4",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["minimal", "low", "medium", "high", "xhigh"]}
                    ]
                }
            }
        },
        "meta": {
            "models": {
                "muse-ember-1.1": {
                    "id": "muse-ember-1.1",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["minimal", "low", "medium", "high", "xhigh", "max"]}
                    ]
                }
            }
        },
        "openrouter": {
            "models": {
                "futurevendor/future-brand-model-2.0": {
                    "id": "futurevendor/future-brand-model-2.0",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["low", "medium", "high", "max"]}
                    ]
                },
                "vendor-a/shared-model-x": {
                    "id": "vendor-a/shared-model-x",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["low", "high"]}
                    ]
                },
                "vendor-b/shared-model-x": {
                    "id": "vendor-b/shared-model-x",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["minimal", "low", "medium", "high", "xhigh", "max"]}
                    ]
                }
            }
        },
        "siliconflow": {
            "models": {
                "sf-thinker-1": {
                    "id": "sf-thinker-1",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["low", "high", "max"]}
                    ]
                }
            }
        },
        "github-copilot": {
            "models": {
                "copilot-reasoner-1": {
                    "id": "copilot-reasoner-1",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["minimal", "low", "medium", "high", "max"]}
                    ]
                }
            }
        }
    });
    store
        .models_dev
        .save_catalog(parse_models_dev_catalog(&catalog_json), 2_000);

    let open_protos = vec!["openai".to_string()];
    let make_item = |id: &str, cached: Vec<&str>| ProviderModelItem {
        id: id.to_string(),
        name: id.to_string(),
        protocols: vec!["openai".to_string()],
        capabilities: Some(json!({"reasoning": true})),
        reasoning_efforts: cached.into_iter().map(str::to_string).collect(),
        ..ProviderModelItem::default()
    };

    // 1. Dynamic un-hardcoded vendor prefix + known vendor + bare cross-catalog on custom relay
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-std",
            provider_id: "my-custom-gateway",
            label: "My Custom Gateway",
            pool: "my-custom-gateway",
            protocols: &open_protos,
        },
        Ok(vec![
            make_item("acme-labs/quantum-2.0", vec!["low", "medium", "high"]),
            make_item("upstage/solar-pro4", vec!["low", "medium", "high"]),
            make_item("solar-pro4", vec!["low", "medium", "high"]),
            make_item("muse-ember-1.1", vec!["low", "medium", "high"]),
            make_item("future-brand-model-2.0", vec![]),
            make_item("vendor-a/shared-model-x", vec![]),
        ]),
        10,
        2_000,
    );

    // 2. Plan-suffixed provider_id (openrouter-enterprise, siliconflow-pro)
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-openrouter",
            provider_id: "openrouter-enterprise",
            label: "OpenRouter Enterprise",
            pool: "openrouter-enterprise",
            protocols: &open_protos,
        },
        Ok(vec![make_item(
            "futurevendor/future-brand-model-2.0",
            vec!["low", "medium", "high"],
        )]),
        10,
        2_000,
    );
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-std",
            provider_id: "siliconflow-pro",
            label: "SiliconFlow Pro",
            pool: "siliconflow-pro",
            protocols: &open_protos,
        },
        Ok(vec![make_item(
            "sf-thinker-1",
            vec!["low", "medium", "high"],
        )]),
        10,
        2_000,
    );

    // 3. Non-zenmux aggregator (provider-copilot) upgrading stale generic cache
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-copilot",
            provider_id: "copilot",
            label: "GitHub Copilot",
            pool: "copilot",
            protocols: &open_protos,
        },
        Ok(vec![make_item(
            "copilot-reasoner-1",
            vec!["low", "medium", "high"],
        )]),
        10,
        2_000,
    );

    let snap = store.snapshot(2_010);
    let find = |prov: &str, model: &str| -> Vec<String> {
        snap.providers
            .iter()
            .find(|p| p.provider_id == prov)
            .expect("provider")
            .models
            .iter()
            .find(|m| m.id == model)
            .expect("model")
            .reasoning_efforts
            .clone()
    };

    assert_eq!(
        find("my-custom-gateway", "acme-labs/quantum-2.0"),
        vec!["low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(
        find("my-custom-gateway", "upstage/solar-pro4"),
        vec!["minimal", "low", "medium", "high", "xhigh"]
    );
    assert_eq!(
        find("my-custom-gateway", "solar-pro4"),
        vec!["minimal", "low", "medium", "high", "xhigh"]
    );
    assert_eq!(
        find("my-custom-gateway", "muse-ember-1.1"),
        vec!["minimal", "low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(
        find("my-custom-gateway", "future-brand-model-2.0"),
        vec!["low", "medium", "high", "max"]
    );
    assert_eq!(
        find(
            "openrouter-enterprise",
            "futurevendor/future-brand-model-2.0"
        ),
        vec!["low", "medium", "high", "max"]
    );
    assert_eq!(
        find("siliconflow-pro", "sf-thinker-1"),
        vec!["low", "high", "max"]
    );
    assert_eq!(
        find("copilot", "copilot-reasoner-1"),
        vec!["minimal", "low", "medium", "high", "max"]
    );
    assert_eq!(
        find("my-custom-gateway", "vendor-a/shared-model-x"),
        vec!["low", "high"],
        "Priority 4b must prefer explicit_vendor match over cross-vendor entry with more levels"
    );
}
