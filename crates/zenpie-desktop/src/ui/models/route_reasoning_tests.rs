//! Unit and offscreen rendering tests for route-level reasoning effort derivation,
//! plugin validation preservation, and route detail / composer UI.

use std::collections::BTreeMap;

use cpui::{Context, Offscreen, Theme};
use serde_json::json;
use zenpie_api::{
    FederationModel, InferenceModelItem, NetworkZone, PeerHealth, PeerInfo, ProviderCapabilityInfo,
    ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry, ProviderModelsResponse,
    RouterCandidateDto, RouterConfigDto, RouterRouteDto,
};

use super::catalog::effective_provider_capabilities;
use super::route_editor::RouteEditorState;
use super::route_schema::apply_validated_route_response;
use super::route_tests::{active_router_status, sample_router_describe};
use crate::session::Command;
use crate::shell::PageId;
use crate::tokens::ThemeMode;
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

#[core::prelude::v1::test]
fn apply_validated_route_response_preserves_reasoning_efforts_when_plugin_omits_field() {
    let staged = RouterConfigDto {
        default_route: Some("old-coding".into()),
        aliases: BTreeMap::new(),
        routes: vec![RouterRouteDto {
            name: "coding".into(),
            strategy: "failover".into(),
            reasoning_efforts: vec!["low".into(), "high".into()],
            candidates: vec![RouterCandidateDto {
                plugin: Some("provider-std".into()),
                provider: Some("openai".into()),
                model: "gpt-5".into(),
                ..RouterCandidateDto::default()
            }],
            ..RouterRouteDto::default()
        }],
    };

    // External `router-core` plugin omits `reasoning_efforts` completely:
    let omitted = apply_validated_route_response(
        staged.clone(),
        Some("old-coding"),
        "coding",
        &json!({
            "name": "coding-norm",
            "strategy": "round_robin",
            "allow_cross_zone_fallback": true
        }),
    );
    assert_eq!(omitted.routes[0].name, "coding-norm");
    assert_eq!(omitted.routes[0].strategy, "round_robin");
    assert!(omitted.routes[0].allow_cross_zone_fallback);
    assert_eq!(
        omitted.routes[0].reasoning_efforts,
        vec!["low", "high"],
        "must preserve staged reasoning_efforts when validate_route omits the field"
    );
    assert_eq!(omitted.default_route.as_deref(), Some("coding-norm"));

    // External plugin echoing an empty array must also not wipe staged efforts:
    let empty_echo = apply_validated_route_response(
        staged.clone(),
        None,
        "coding",
        &json!({
            "name": "coding",
            "strategy": "failover",
            "reasoning_efforts": []
        }),
    );
    assert_eq!(empty_echo.routes[0].reasoning_efforts, vec!["low", "high"]);

    // Future plugin echoing normalized non-empty array is accepted and canonicalized:
    let echoed = apply_validated_route_response(
        staged,
        None,
        "coding",
        &json!({
            "name": "coding",
            "reasoning_efforts": ["max", "medium", "max"]
        }),
    );
    assert_eq!(echoed.routes[0].reasoning_efforts, vec!["medium", "max"]);
}

#[core::prelude::v1::test]
fn route_editor_and_composer_render_derive_and_save_reasoning_efforts() {
    let (mut live, mut rx) = LiveMatrix::new_for_test();
    live.router_status = Some(active_router_status());
    live.plugin_ui_cache
        .insert("router-core".into(), sample_router_describe());
    live.provider_capabilities = vec![ProviderCapabilityInfo {
        plugin_id: "provider-std".into(),
        plugin_name: "OpenAI".into(),
        provider_id: "openai".into(),
        name: "OpenAI".into(),
        protocols: vec!["openai_responses".into()],
        ..ProviderCapabilityInfo::default()
    }];
    live.provider_models = ProviderModelsResponse {
        providers: vec![ProviderModelsEntry {
            plugin_id: "provider-std".into(),
            provider_id: "openai".into(),
            label: "OpenAI".into(),
            status: ProviderModelFetchStatus::Ok,
            models: vec![ProviderModelItem {
                id: "gpt-5".into(),
                name: "GPT-5".into(),
                enabled: true,
                protocols: vec!["openai_responses".into()],
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                ..ProviderModelItem::default()
            }],
            ..ProviderModelsEntry::default()
        }],
        ..ProviderModelsResponse::default()
    };
    live.peers = vec![PeerInfo {
        id: "cloud-hk".into(),
        name: "香港服务器".into(),
        zone: NetworkZone::External,
        inference_url: "https://hk.example.com".into(),
        enabled: true,
        health: PeerHealth::Online,
        model_count: 1,
        models: vec![FederationModel {
            id: "o3-remote".into(),
            protocols: vec!["openai_chat".into()],
            health: "healthy".into(),
            reasoning_efforts: vec!["high".into(), "xhigh".into()],
            ..FederationModel::default()
        }],
        ..PeerInfo::default()
    }];
    live.detailed_models = vec![InferenceModelItem {
        id: "cloud-hk/o3-remote".into(),
        owned_by: "peer:cloud-hk".into(),
        reasoning_efforts: vec!["high".into(), "xhigh".into()],
        ..InferenceModelItem::default()
    }];
    live.router_config = RouterConfigDto {
        default_route: Some("coding-auto".into()),
        aliases: BTreeMap::new(),
        routes: vec![
            RouterRouteDto {
                name: "coding-auto".into(),
                strategy: "failover".into(),
                candidates: vec![
                    RouterCandidateDto {
                        target: Some("provider".into()),
                        plugin: Some("provider-std".into()),
                        provider: Some("openai".into()),
                        model: "gpt-5".into(),
                        protocol: Some("openai_responses".into()),
                        ..RouterCandidateDto::default()
                    },
                    RouterCandidateDto {
                        target: Some("peer".into()),
                        peer_id: Some("cloud-hk".into()),
                        model: "o3-remote".into(),
                        ..RouterCandidateDto::default()
                    },
                ],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "coding-custom".into(),
                strategy: "failover".into(),
                reasoning_efforts: vec!["low".into(), "high".into()],
                candidates: vec![RouterCandidateDto {
                    target: Some("provider".into()),
                    plugin: Some("provider-std".into()),
                    provider: Some("openai".into()),
                    model: "gpt-5".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
        ],
    };

    let caps = effective_provider_capabilities(&live);
    let snap = RouteEditorState::build_snapshot(&live, &caps, &live.router_config);
    assert_eq!(
        snap.catalog
            .effective_route_reasoning_efforts(&live.router_config.routes[0]),
        (
            vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
            false
        )
    );
    assert_eq!(
        snap.catalog
            .effective_route_reasoning_efforts(&live.router_config.routes[1]),
        (vec!["low".into(), "high".into()], true)
    );

    let mut shell = ShellView::new(PageId::Routing, ThemeMode::Light, true);
    shell.live = Some(live);
    shell.models_ui.route_editor.selected_item = Some("route::coding-auto".into());

    let collect_labels = |shell: &mut ShellView| -> Vec<String> {
        let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("cpui offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut off, shell);
        ctx.accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
            .collect()
    };

    let auto_labels = collect_labels(&mut shell);
    assert!(
        auto_labels.iter().any(|l| l == "自动推导自候选节点"),
        "expected auto-derived badge in route detail, got {auto_labels:?}"
    );
    assert!(
        auto_labels.iter().any(|l| l == "推理：low / medium / high"),
        "expected local candidate reasoning pill, got {auto_labels:?}"
    );
    assert!(
        auto_labels.iter().any(|l| l == "推理：high / xhigh"),
        "expected peer candidate reasoning pill, got {auto_labels:?}"
    );

    // Switch to custom-effort route and verify custom badge + chips:
    shell.models_ui.route_editor.selected_item = Some("route::coding-custom".into());
    let custom_labels = collect_labels(&mut shell);
    assert!(
        custom_labels.iter().any(|l| l == "自定义范围"),
        "expected custom effort range badge in route detail, got {custom_labels:?}"
    );

    // Open edit composer on `coding-custom` -> loads existing `reasoning_efforts` and renders composer controls:
    let custom_route = shell.live.as_ref().expect("live").router_config.routes[1].clone();
    shell
        .models_ui
        .route_editor
        .open_edit_composer(&snap, custom_route, false);
    assert!(shell.models_ui.route_editor.composer_custom_efforts_enabled);
    assert_eq!(
        shell.models_ui.route_editor.composer_reasoning_efforts,
        vec!["low", "high"]
    );
    let composer_labels = collect_labels(&mut shell);
    assert!(
        composer_labels.iter().any(|l| l == "可用推理级别范围"),
        "expected reasoning effort range section in composer, got {composer_labels:?}"
    );
    assert!(
        composer_labels.iter().any(|l| l == "支持推理级别："),
        "expected candidate reasoning hint in composer, got {composer_labels:?}"
    );

    // Custom mode with empty selection must reject with clear validation error:
    let tx = shell.live.as_ref().expect("live").tx.clone();
    shell
        .models_ui
        .route_editor
        .composer_reasoning_efforts
        .clear();
    shell.models_ui.route_editor.save_composed_route(&tx, &snap);
    assert!(
        shell
            .models_ui
            .route_editor
            .composer_error
            .as_deref()
            .is_some_and(|e| e.contains("推理级别")),
        "expected empty custom efforts validation error"
    );

    // Saving non-empty custom range preserves `reasoning_efforts`:
    shell.models_ui.route_editor.composer_reasoning_efforts =
        vec!["max".into(), "low".into(), "max".into()];
    let mut no_plugin_snap = snap.clone();
    no_plugin_snap.router_schema.plugin_id = None;
    shell
        .models_ui
        .route_editor
        .save_composed_route(&tx, &no_plugin_snap);
    assert!(shell.models_ui.route_editor.composer_error.is_none());
    match rx.try_recv().expect("expected SaveRouterConfig command") {
        Command::SaveRouterConfig(cfg) => {
            assert_eq!(cfg.routes[0].name, "coding-custom");
            assert_eq!(cfg.routes[0].reasoning_efforts, vec!["low", "max"]);
        }
        other => panic!("unexpected command: {other:?}"),
    }
}
