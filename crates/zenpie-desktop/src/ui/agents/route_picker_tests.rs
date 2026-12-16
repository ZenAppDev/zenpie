use serde_json::json;
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, ModelProviderOrigin, ProviderModelFetchStatus,
    ProviderModelItem, ProviderModelLimit, ProviderModelsEntry, ProviderModelsResponse,
};

use super::model_picker::{build_model_picker_entries_with_keypools, resolve_model_entry};

fn allowlist_provider_models() -> ProviderModelsResponse {
    ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                label: "OpenAI".into(),
                selection_mode: "allowlist".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "gpt-5".into(),
                    name: "GPT-5".into(),
                    enabled: true,
                    limit: Some(ProviderModelLimit {
                        context: Some(400_000),
                        output: Some(128_000),
                    }),
                    reasoning_efforts: vec![
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "xhigh".into(),
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                selection_mode: "allowlist".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "claude-sonnet-4".into(),
                    name: "Claude Sonnet 4".into(),
                    enabled: true,
                    limit: Some(ProviderModelLimit {
                        context: Some(200_000),
                        output: Some(64_000),
                    }),
                    reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    ..Default::default()
                }],
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

#[test]
fn allowlist_custom_route_in_detailed_models_preserves_rich_metadata() {
    let pm = allowlist_provider_models();
    let router = json!({
        "routes": [
            {
                "name": "my-coding",
                "strategy": "failover",
                "candidates": [
                    {"plugin": "provider-std", "provider": "openai", "model": "gpt-5"},
                    {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4"}
                ]
            },
            {
                "name": "peer-route",
                "strategy": "failover",
                "candidates": [
                    {"target": "peer", "peer_id": "cloud-hk", "model": "o3-remote"}
                ]
            }
        ]
    });
    let detailed = vec![
        InferenceModelItem {
            id: "my-coding".into(),
            owned_by: "zenpie".into(),
            providers: vec![
                ModelProviderOrigin {
                    plugin: "provider-std".into(),
                    provider: "openai".into(),
                    label: "OpenAI".into(),
                },
                ModelProviderOrigin {
                    plugin: "provider-std".into(),
                    provider: "anthropic".into(),
                    label: "Anthropic".into(),
                },
            ],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
            limit: Some(ProviderModelLimit {
                context: Some(400_000),
                output: Some(128_000),
            }),
            ..Default::default()
        },
        InferenceModelItem {
            id: "peer-route".into(),
            owned_by: "zenpie".into(),
            providers: vec![],
            reasoning_efforts: vec!["medium".into(), "high".into()],
            limit: Some(ProviderModelLimit {
                context: Some(200_000),
                output: None,
            }),
            ..Default::default()
        },
    ];
    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(256_000),
        ..Default::default()
    };

    let entries = build_model_picker_entries_with_keypools(
        &detailed, &pm, &router, &policy, "opencode", None,
    );

    let coding = resolve_model_entry("my-coding", &entries).expect("my-coding must be preserved");
    assert_eq!(coding.provider_label, "OpenAI → Anthropic");
    assert_eq!(coding.native_context, Some(400_000));
    assert_eq!(coding.effective_context, Some(256_000));
    assert!(coding.context_capped);
    assert_eq!(
        coding.reasoning_efforts,
        vec!["low", "medium", "high", "xhigh"]
    );

    let peer_route =
        resolve_model_entry("peer-route", &entries).expect("peer-route must be preserved");
    assert_eq!(peer_route.provider_label, "远程服务器 cloud-hk");
    assert_eq!(peer_route.native_context, Some(200_000));
    assert_eq!(peer_route.effective_context, Some(200_000));
    assert!(!peer_route.context_capped);
    assert_eq!(peer_route.reasoning_efforts, vec!["medium", "high"]);
}

#[test]
fn router_fallback_derives_efforts_context_and_provider_label_for_custom_routes() {
    let pm = allowlist_provider_models();
    let router = json!({
        "routes": [
            {
                "name": "coding-auto-efforts",
                "strategy": "failover",
                "candidates": [
                    {"plugin": "provider-std", "provider": "openai", "model": "gpt-5"},
                    {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4"}
                ]
            },
            {
                "name": "coding-explicit-efforts",
                "strategy": "failover",
                "reasoning_efforts": ["high", "low"],
                "candidates": [
                    {"plugin": "provider-std", "provider": "openai", "model": "gpt-5"}
                ]
            }
        ]
    });
    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(256_000),
        ..Default::default()
    };

    // Empty detailed_models forces the `router_active` fallback branch.
    let entries =
        build_model_picker_entries_with_keypools(&[], &pm, &router, &policy, "opencode", None);

    let auto = resolve_model_entry("coding-auto-efforts", &entries).expect("auto fallback route");
    assert_eq!(auto.provider_label, "OpenAI → Anthropic");
    assert_eq!(auto.native_context, Some(400_000));
    assert_eq!(auto.effective_context, Some(256_000));
    assert!(auto.context_capped);
    assert_eq!(
        auto.reasoning_efforts,
        vec!["low", "medium", "high", "xhigh"]
    );

    let explicit =
        resolve_model_entry("coding-explicit-efforts", &entries).expect("explicit fallback route");
    assert_eq!(explicit.provider_label, "OpenAI");
    assert_eq!(explicit.native_context, Some(400_000));
    assert_eq!(explicit.effective_context, Some(256_000));
    assert_eq!(explicit.reasoning_efforts, vec!["low", "high"]);
}

#[test]
fn peer_backed_custom_route_fallback_derives_metadata_from_peer_detailed_models() {
    let pm = allowlist_provider_models();
    let router = json!({
        "routes": [{
            "name": "remote-reasoner",
            "strategy": "failover",
            "candidates": [
                {"target": "peer", "peer_id": "cloud-hk", "model": "o3-remote"}
            ]
        }]
    });
    // Only the peer's own model entry is in detailed_models; custom route falls back to router_settings.
    let detailed = vec![InferenceModelItem {
        id: "cloud-hk/o3-remote".into(),
        owned_by: "peer:cloud-hk".into(),
        reasoning_efforts: vec!["medium".into(), "high".into()],
        limit: Some(ProviderModelLimit {
            context: Some(300_000),
            output: Some(64_000),
        }),
        ..Default::default()
    }];
    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(200_000),
        ..Default::default()
    };

    let entries = build_model_picker_entries_with_keypools(
        &detailed, &pm, &router, &policy, "opencode", None,
    );
    let remote =
        resolve_model_entry("remote-reasoner", &entries).expect("remote-reasoner fallback");
    assert_eq!(remote.provider_label, "远程服务器 cloud-hk");
    assert_eq!(remote.native_context, Some(300_000));
    assert_eq!(remote.effective_context, Some(200_000));
    assert!(remote.context_capped);
    assert_eq!(remote.reasoning_efforts, vec!["medium", "high"]);
}
