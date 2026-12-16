use serde_json::json;
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, ModelProviderOrigin, ProviderModelFetchStatus,
    ProviderModelItem, ProviderModelLimit, ProviderModelsEntry, ProviderModelsResponse,
};

use super::models::merge_live_or_fallback_models;
use super::*;

#[test]
fn fallback_without_router_settings_emits_provider_qualified_models() {
    let pm = ProviderModelsResponse {
        providers: vec![ProviderModelsEntry {
            plugin_id: "provider-mimo".into(),
            provider_id: "mimo".into(),
            label: "Xiaomi MiMo".into(),
            status: ProviderModelFetchStatus::Ok,
            models: vec![ProviderModelItem {
                id: "mimo-v2.6-pro".into(),
                name: "MiMo V2.6 Pro".into(),
                enabled: true,
                protocols: vec!["openai_chat".into()],
                ..ProviderModelItem::default()
            }],
            ..ProviderModelsEntry::default()
        }],
        ..ProviderModelsResponse::default()
    };
    let models = merge_live_or_fallback_models(None, None, Some(&pm));
    assert_eq!(models, vec!["mimo/mimo-v2.6-pro"]);
}

#[test]
fn build_agent_model_details_falls_back_to_route_candidates_for_live_custom_route() {
    let catalog = ProviderModelsResponse {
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
                    capabilities: Some(json!({"input": {"image": true}})),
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
                    reasoning_efforts: vec!["low".into(), "high".into(), "max".into()],
                    ..Default::default()
                }],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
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
                "name": "my-capped-effort",
                "strategy": "failover",
                "reasoning_efforts": ["low", "medium"],
                "candidates": [
                    {"plugin": "provider-std", "provider": "openai", "model": "gpt-5"}
                ]
            }
        ]
    });
    // Live /v1/models entry exists for custom route, but has empty efforts & no limit (e.g. older gateway or partial metadata)
    let live = [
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
            reasoning_efforts: vec![],
            limit: None,
            ..Default::default()
        },
        InferenceModelItem {
            id: "my-capped-effort".into(),
            owned_by: "zenpie".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-std".into(),
                provider: "openai".into(),
                label: "OpenAI".into(),
            }],
            reasoning_efforts: vec![],
            limit: None,
            ..Default::default()
        },
    ];
    let ids = ["my-coding".to_string(), "my-capped-effort".to_string()];
    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(256_000),
        ..Default::default()
    };

    let details = build_agent_model_details(
        &ids,
        &live,
        Some(&catalog),
        Some(&router),
        Some(&policy),
        None,
    );
    assert_eq!(details.len(), 2);

    let coding = &details[0];
    assert_eq!(coding.id, "my-coding");
    assert_eq!(coding.max_tokens, Some(256_000));
    assert_eq!(coding.max_output_tokens, Some(128_000));
    assert_eq!(
        coding.reasoning_efforts,
        vec!["low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(coding.supports_images, Some(true));

    let capped = &details[1];
    assert_eq!(capped.id, "my-capped-effort");
    assert_eq!(capped.reasoning_efforts, vec!["low", "medium"]);
}
