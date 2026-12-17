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
        disabled_direct_models: Default::default(),
    };

    // External `router-core` plugin omits `reasoning_efforts` completely:
    let omitted = apply_validated_route_response(
        staged.clone(),
        Some("old-coding"),
        "coding",
        &json!({
            "name": "coding-norm",
            "strategy": "round_robin"
        }),
    );
    assert_eq!(omitted.routes[0].name, "coding-norm");
    assert_eq!(omitted.routes[0].strategy, "round_robin");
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
    live.provider_capabilities = vec![
        ProviderCapabilityInfo {
            plugin_id: "provider-std".into(),
            plugin_name: "OpenAI".into(),
            provider_id: "openai".into(),
            name: "OpenAI".into(),
            protocols: vec!["openai_responses".into()],
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-std".into(),
            plugin_name: "OpenAI CN".into(),
            provider_id: "openai-cn".into(),
            name: "OpenAI (CN)".into(),
            protocols: vec!["openai_responses".into()],
            ..ProviderCapabilityInfo::default()
        },
    ];
    live.keypools = vec![
        zenpie_api::PoolStatus {
            plugin: "provider-std".into(),
            pool: "openai".into(),
            strategy: "failover".into(),
            keys: vec![zenpie_api::PoolKeyStatus {
                id: 1,
                label: "default".into(),
                ..zenpie_api::PoolKeyStatus::default()
            }],
        },
        zenpie_api::PoolStatus {
            plugin: "provider-std".into(),
            pool: "openai-cn".into(),
            strategy: "failover".into(),
            keys: vec![zenpie_api::PoolKeyStatus {
                id: 2,
                label: "cn".into(),
                ..zenpie_api::PoolKeyStatus::default()
            }],
        },
    ];
    live.provider_models = ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                label: "OpenAI".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "gpt-5".into(),
                    name: "GPT-5".into(),
                    enabled: true,
                    protocols: vec!["openai_responses".into()],
                    limit: Some(zenpie_api::ProviderModelLimit {
                        context: Some(1_000_000),
                        output: None,
                    }),
                    reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    ..ProviderModelItem::default()
                }],
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai-cn".into(),
                label: "OpenAI (CN)".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "gpt-5".into(),
                    name: "GPT-5".into(),
                    enabled: true,
                    protocols: vec!["openai_responses".into()],
                    limit: Some(zenpie_api::ProviderModelLimit {
                        context: Some(1_000_000),
                        output: None,
                    }),
                    reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    ..ProviderModelItem::default()
                }],
                ..ProviderModelsEntry::default()
            },
        ],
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
            limit: Some(zenpie_api::ProviderModelLimit {
                context: Some(200_000),
                output: None,
            }),
            reasoning_efforts: vec!["high".into(), "xhigh".into()],
            ..FederationModel::default()
        }],
        ..PeerInfo::default()
    }];
    live.detailed_models = vec![InferenceModelItem {
        id: "cloud-hk/o3-remote".into(),
        owned_by: "peer:cloud-hk".into(),
        limit: Some(zenpie_api::ProviderModelLimit {
            context: Some(200_000),
            output: None,
        }),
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
        disabled_direct_models: Default::default(),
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
    assert_eq!(
        snap.catalog
            .candidate_context_window(&live.router_config.routes[0].candidates[0]),
        Some(1_000_000)
    );
    assert_eq!(
        snap.catalog
            .candidate_context_window(&live.router_config.routes[0].candidates[1]),
        Some(200_000)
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
        auto_labels.iter().any(|l| l == "自定义路由（2）"),
        "expected 自定义路由（2） rail heading, got {auto_labels:?}"
    );
    assert!(
        auto_labels.iter().any(|l| l == "默认路由"),
        "expected 默认路由 rail footer heading, got {auto_labels:?}"
    );
    assert!(
        auto_labels.iter().any(|l| l == "删除路由"),
        "expected 删除路由 detail action, got {auto_labels:?}"
    );
    assert!(
        auto_labels.iter().any(|l| l == "3/3"),
        "expected direct models rail badge 3/3 when all 3 models are enabled, got {auto_labels:?}"
    );
    assert!(
        !auto_labels.iter().any(|l| l.contains("线路")),
        "routing page must replace all 线路 copy with 路由, got {auto_labels:?}"
    );
    let direct_pos = auto_labels
        .iter()
        .position(|l| l == "直连模型")
        .expect("expected 直连模型 rail entry");
    let custom_heading_pos = auto_labels
        .iter()
        .position(|l| l == "自定义路由（2）")
        .expect("expected 自定义路由（2） rail heading");
    assert!(
        direct_pos < custom_heading_pos,
        "直连模型 rail entry (idx {direct_pos}) must appear above 自定义路由 heading (idx {custom_heading_pos})"
    );
    assert!(
        auto_labels.iter().any(|l| l == "顺序"),
        "expected concise strategy label 顺序, got {auto_labels:?}"
    );
    assert!(
        !auto_labels
            .iter()
            .any(|l| l == "故障转移" || l == "即时生效" || l == "快捷别名" || l == "分配策略"),
        "must not render removed labels 故障转移 / 即时生效 / 快捷别名 / 分配策略, got {auto_labels:?}"
    );
    let row_positions: Vec<usize> = ["显示名称", "别名", "推理范围", "上下文长度", "路由策略"]
        .iter()
        .map(|lbl| {
            auto_labels
                .iter()
                .position(|l| l == lbl)
                .unwrap_or_else(|| panic!("expected property row {lbl}, got {auto_labels:?}"))
        })
        .collect();
    assert!(
        row_positions.windows(2).all(|w| w[0] < w[1]),
        "property rows must appear in order 显示名称 -> 别名 -> 推理范围 -> 上下文长度 -> 路由策略, got positions {row_positions:?}"
    );
    assert!(
        auto_labels.iter().any(|l| l == "1M"),
        "expected local candidate 1M context window pill, got {auto_labels:?}"
    );
    assert!(
        auto_labels.iter().any(|l| l == "200K"),
        "expected peer candidate 200K context window pill, got {auto_labels:?}"
    );
    assert!(
        auto_labels.iter().any(|l| l == "low–high"),
        "expected compact local candidate reasoning pill, got {auto_labels:?}"
    );
    assert!(
        auto_labels.iter().any(|l| l == "high–xhigh"),
        "expected compact peer candidate reasoning pill, got {auto_labels:?}"
    );
    assert!(
        !auto_labels
            .iter()
            .any(|l| l.contains("OpenAI Responses") || l.contains("OpenAI Chat")),
        "candidate rows must not show protocol pills, got {auto_labels:?}"
    );

    // Switch to custom-effort route and verify interactive custom pills are rendered directly:
    shell.models_ui.route_editor.selected_item = Some("route::coding-custom".into());
    let custom_labels = collect_labels(&mut shell);
    assert!(
        custom_labels.iter().any(|l| l == "自定义"),
        "expected custom effort toggle in single-mode route detail, got {custom_labels:?}"
    );
    assert!(
        custom_labels.iter().any(|l| l == "xhigh"),
        "custom mode in single-mode detail must expose full selectable effort ladder, got {custom_labels:?}"
    );

    // New-route composer renders the exact same borderless property-row order and unified candidate
    // container as single-mode route detail, validates empty custom effort range, and preserves
    // display_name / aliases / max_context_tokens / reasoning_efforts on save:
    let tx = shell.live.as_ref().expect("live").tx.clone();
    shell.models_ui.route_editor.open_new_composer(&snap);
    let composer_labels = collect_labels(&mut shell);
    let composer_row_positions: Vec<usize> =
        ["显示名称", "别名", "推理范围", "上下文长度", "路由策略"]
            .iter()
            .map(|lbl| {
                composer_labels
                    .iter()
                    .position(|l| l == lbl)
                    .unwrap_or_else(|| {
                        panic!("expected composer property row {lbl}, got {composer_labels:?}")
                    })
            })
            .collect();
    assert!(
        composer_row_positions.windows(2).all(|w| w[0] < w[1]),
        "composer property rows must appear in order 显示名称 -> 别名 -> 推理范围 -> 上下文长度 -> 路由策略, got positions {composer_row_positions:?}"
    );
    assert!(
        composer_labels.iter().any(|l| l == "节点顺序"),
        "composer must use unified 节点顺序 candidate container, got {composer_labels:?}"
    );
    assert!(
        composer_labels.iter().any(|l| l == "+ 添加候选节点"),
        "composer must use unified + 添加候选节点 footer action, got {composer_labels:?}"
    );
    assert!(
        !composer_labels.iter().any(|l| l == "+ 添加供应商节点"),
        "legacy composer candidate button must be removed, got {composer_labels:?}"
    );

    shell.models_ui.route_editor.composer_name_input = "coding-new".into();
    shell.models_ui.route_editor.composer_display_name_input = "新建编程路线".into();
    shell.models_ui.route_editor.composer_aliases = vec!["new-code".into()];
    shell.models_ui.route_editor.composer_context_input = "512K".into();
    shell.models_ui.route_editor.composer_custom_efforts_enabled = true;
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

    // Saving non-empty custom range preserves display_name, aliases, max_context_tokens, and `reasoning_efforts`:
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
            assert_eq!(cfg.routes[0].name, "coding-new");
            assert!(cfg.routes[0].enabled);
            assert_eq!(cfg.routes[0].display_name.as_deref(), Some("新建编程路线"));
            assert_eq!(cfg.routes[0].max_context_tokens, Some(512_000));
            assert_eq!(cfg.routes[0].reasoning_efforts, vec!["low", "max"]);
            assert_eq!(
                cfg.aliases.get("new-code").map(String::as_str),
                Some("coding-new")
            );
        }
        other => panic!("unexpected command: {other:?}"),
    }

    // 1. Direct models page exposes all non-aggregated prefixed provider & remote-server models
    //    in a single unified list (no 本地实例 / 远程实例 tab split), with left search + right `勾选建组`.
    assert!(
        snap.direct_models.iter().any(|d| d.id == "openai/gpt-5"
            && d.source == super::route_catalog::DirectModelSource::Provider),
        "provider direct model must carry provider prefix, got {:?}",
        snap.direct_models
    );
    assert!(
        snap.direct_models.iter().any(|d| d.id == "openai-cn/gpt-5"
            && d.source == super::route_catalog::DirectModelSource::Provider),
        "same bare model across regions/providers must NOT aggregate, got {:?}",
        snap.direct_models
    );
    assert!(
        snap.direct_models
            .iter()
            .any(|d| d.id == "cloud-hk/o3-remote"
                && d.source == super::route_catalog::DirectModelSource::Server),
        "remote server direct model must carry server id prefix, got {:?}",
        snap.direct_models
    );

    shell.models_ui.route_editor.selected_item = Some("direct".into());
    shell.models_ui.route_editor.selected_direct_model = None;
    let direct_labels = collect_labels(&mut shell);
    assert!(
        direct_labels.iter().any(|l| l == "直连模型"),
        "expected 直连模型 rail & page title, got {direct_labels:?}"
    );
    assert!(
        !direct_labels.iter().any(|l| l.contains("自动同步模型")),
        "legacy 自动同步模型 label must be removed, got {direct_labels:?}"
    );
    assert!(
        !direct_labels
            .iter()
            .any(|l| l.contains("本地实例") || l.contains("远程实例")),
        "本地实例 / 远程实例 tabs must be removed, got {direct_labels:?}"
    );
    assert!(
        direct_labels.iter().any(|l| l == "openai/gpt-5"),
        "expected prefixed provider direct model in unified list, got {direct_labels:?}"
    );
    assert!(
        direct_labels.iter().any(|l| l == "openai-cn/gpt-5"),
        "expected second regional provider direct model in unified list, got {direct_labels:?}"
    );
    assert!(
        direct_labels.iter().any(|l| l == "cloud-hk/o3-remote"),
        "expected prefixed server direct model in unified list, got {direct_labels:?}"
    );
    assert!(
        direct_labels.iter().any(|l| l == "勾选建组"),
        "expected 勾选建组 button in direct models toolbar, got {direct_labels:?}"
    );
    assert!(
        !direct_labels.iter().any(|l| l == "复制为自定义线路"),
        "direct model list rows must not show 复制为自定义线路 button, got {direct_labels:?}"
    );
    assert!(
        !direct_labels.iter().any(|l| l.contains("不进行同名聚合")),
        "direct model subtitle must omit 不进行同名聚合, got {direct_labels:?}"
    );

    // 1b. Interactive `勾选建组` flow:
    //     - Toolbar search is on the left, `勾选建组` is on the right
    //     - Entering select mode hides switches, shows checkboxes, replaces `勾选建组` with `取消` and disabled `创建路线`
    //     - Checking multiple models enables `创建路线` and opens new-route composer prefilled from first model
    {
        let click_point =
            |ctx: &mut Context, off: &mut Offscreen, app: &mut ShellView, x: f32, y: f32| {
                ctx.input.pointer = Some((x, y));
                ctx.input.pressed = true;
                ctx.input.down = true;
                ctx.frame(off, app);
                ctx.input.pressed = false;
                ctx.input.released = true;
                ctx.input.down = false;
                ctx.frame(off, app);
                ctx.input.released = false;
                ctx.frame(off, app);
            };
        let find_node_bounds = |ctx: &Context, exact: &str| -> Option<(f32, f32, f32, f32)> {
            ctx.accessibility().nodes.iter().find_map(|(_, n)| {
                if n.label() == Some(exact) || n.value() == Some(exact) {
                    n.bounds()
                        .map(|b| (b.x0 as f32, b.y0 as f32, b.x1 as f32, b.y1 as f32))
                } else {
                    None
                }
            })
        };

        // Mark `cloud-hk/o3-remote` disabled in router_config to verify composer still enables every selected node.
        if let Some(live) = shell.live.as_mut() {
            live.router_config
                .disabled_direct_models
                .insert("cloud-hk/o3-remote".into());
        }

        let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("cpui offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut off, &mut shell);

        // Verify left-rail `直连模型` sits above `自定义路由（2）` visually and shows `2/3` after disabling 1 model.
        let direct_rail_bounds =
            find_node_bounds(&ctx, "直连模型").expect("expected 直连模型 rail entry");
        let custom_heading_bounds = find_node_bounds(&ctx, "自定义路由（2）")
            .expect("expected 自定义路由（2） rail heading");
        assert!(
            direct_rail_bounds.3 <= custom_heading_bounds.1,
            "直连模型 ({direct_rail_bounds:?}) must be rendered above 自定义路由（2） ({custom_heading_bounds:?})"
        );
        assert!(
            find_node_bounds(&ctx, "2/3").is_some(),
            "expected direct models rail badge to show 2/3 when 1 of 3 direct models is disabled"
        );

        // Search input is to the left of `勾选建组` button.
        let search_bounds = ctx
            .accessibility()
            .nodes
            .iter()
            .find_map(|(_, n)| {
                if n.role() == cpui::accesskit::Role::TextInput {
                    n.bounds().map(|b| (b.x0 as f32, b.x1 as f32))
                } else {
                    None
                }
            })
            .expect("expected direct search input");
        let group_btn_bounds =
            find_node_bounds(&ctx, "勾选建组").expect("expected 勾选建组 button");
        assert!(
            search_bounds.1 < group_btn_bounds.0,
            "search input ({search_bounds:?}) must sit to the left of 勾选建组 ({group_btn_bounds:?})"
        );
        let switch_count_before = ctx
            .accessibility()
            .nodes
            .iter()
            .filter(|(_, n)| n.role() == cpui::accesskit::Role::Switch)
            .count();
        let checkbox_count_before = ctx
            .accessibility()
            .nodes
            .iter()
            .filter(|(_, n)| n.role() == cpui::accesskit::Role::CheckBox)
            .count();
        assert_eq!(switch_count_before, 3, "expected 3 model switches");
        assert_eq!(
            checkbox_count_before, 0,
            "expected 0 checkboxes before select mode"
        );

        // Click `勾选建组`.
        click_point(
            &mut ctx,
            &mut off,
            &mut shell,
            (group_btn_bounds.0 + group_btn_bounds.2) * 0.5,
            (group_btn_bounds.1 + group_btn_bounds.3) * 0.5,
        );
        assert!(shell.models_ui.route_editor.direct_select_mode);

        let switch_count_select = ctx
            .accessibility()
            .nodes
            .iter()
            .filter(|(_, n)| n.role() == cpui::accesskit::Role::Switch)
            .count();
        let checkbox_count_select = ctx
            .accessibility()
            .nodes
            .iter()
            .filter(|(_, n)| n.role() == cpui::accesskit::Role::CheckBox)
            .count();
        assert_eq!(
            switch_count_select, 0,
            "all model switches must be hidden in select mode"
        );
        assert_eq!(
            checkbox_count_select, 3,
            "every model row must show a checkbox in select mode"
        );
        let create_btn_disabled = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("创建路线"))
            .map(|(_, n)| n.is_disabled())
            .expect("expected 创建路线 button");
        assert!(
            create_btn_disabled,
            "创建路线 must be disabled when 0 models are checked"
        );
        assert!(
            find_node_bounds(&ctx, "取消").is_some(),
            "expected 取消 button in select mode"
        );
        assert!(
            find_node_bounds(&ctx, "已停用").is_none(),
            "select mode must not show 已停用 tag on disabled direct models"
        );

        // Clicking `取消` exits select mode and restores switches.
        let cancel_bounds = find_node_bounds(&ctx, "取消").expect("取消 button");
        click_point(
            &mut ctx,
            &mut off,
            &mut shell,
            (cancel_bounds.0 + cancel_bounds.2) * 0.5,
            (cancel_bounds.1 + cancel_bounds.3) * 0.5,
        );
        assert!(!shell.models_ui.route_editor.direct_select_mode);
        assert!(find_node_bounds(&ctx, "勾选建组").is_some());

        // Re-enter select mode, check `openai/gpt-5` and `cloud-hk/o3-remote`, then click `创建路线`.
        let group_btn_bounds =
            find_node_bounds(&ctx, "勾选建组").expect("expected 勾选建组 button");
        click_point(
            &mut ctx,
            &mut off,
            &mut shell,
            (group_btn_bounds.0 + group_btn_bounds.2) * 0.5,
            (group_btn_bounds.1 + group_btn_bounds.3) * 0.5,
        );
        let first_row = find_node_bounds(&ctx, "openai/gpt-5").expect("openai/gpt-5 row");
        click_point(
            &mut ctx,
            &mut off,
            &mut shell,
            (first_row.0 + first_row.2) * 0.5,
            (first_row.1 + first_row.3) * 0.5,
        );
        let second_row =
            find_node_bounds(&ctx, "cloud-hk/o3-remote").expect("cloud-hk/o3-remote row");
        click_point(
            &mut ctx,
            &mut off,
            &mut shell,
            (second_row.0 + second_row.2) * 0.5,
            (second_row.1 + second_row.3) * 0.5,
        );
        assert_eq!(
            shell.models_ui.route_editor.direct_selected_ids,
            vec!["openai/gpt-5", "cloud-hk/o3-remote"]
        );
        let create_btn_disabled = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("创建路线"))
            .map(|(_, n)| n.is_disabled())
            .expect("expected 创建路线 button");
        assert!(
            !create_btn_disabled,
            "创建路线 must become enabled once >0 models are checked"
        );

        let create_bounds = find_node_bounds(&ctx, "创建路线").expect("创建路线 button");
        click_point(
            &mut ctx,
            &mut off,
            &mut shell,
            (create_bounds.0 + create_bounds.2) * 0.5,
            (create_bounds.1 + create_bounds.3) * 0.5,
        );

        // Verify composer opened with first model's ID & display name, auto reasoning & context,
        // `failover` (顺序) strategy, and both checked candidates enabled.
        let ed = &shell.models_ui.route_editor;
        assert!(
            ed.composer_open,
            "clicking 创建路线 must open new-route composer"
        );
        assert!(
            !ed.direct_select_mode,
            "select mode must reset after creating route"
        );
        assert!(ed.direct_selected_ids.is_empty());
        assert_eq!(ed.composer_name_input, "gpt-5");
        assert_eq!(ed.composer_display_name_input, "GPT-5");
        assert!(!ed.composer_custom_efforts_enabled);
        assert!(ed.composer_reasoning_efforts.is_empty());
        assert_eq!(ed.composer_max_context_tokens, None);
        assert!(ed.composer_context_input.is_empty());
        assert_eq!(ed.composer_strategy, "failover");
        assert_eq!(ed.composer_candidates.len(), 2);
        assert_eq!(
            ed.composer_candidates[0].provider.as_deref(),
            Some("openai")
        );
        assert_eq!(ed.composer_candidates[0].model, "gpt-5");
        assert!(ed.composer_candidates[0].enabled);
        assert_eq!(
            ed.composer_candidates[1].peer_id.as_deref(),
            Some("cloud-hk")
        );
        assert_eq!(ed.composer_candidates[1].model, "o3-remote");
        assert!(ed.composer_candidates[1].enabled);

        // Clean up composer & router_config state for subsequent detail-view assertions.
        shell.models_ui.route_editor.reset_composer_state();
        if let Some(live) = shell.live.as_mut() {
            live.router_config.disabled_direct_models.clear();
        }
    }

    // 2. Read-only direct model detail aligns with custom route detail (same 5 property rows + 节点顺序).
    shell.models_ui.route_editor.selected_direct_model = Some("openai/gpt-5".into());
    let direct_detail_labels = collect_labels(&mut shell);
    let direct_row_positions: Vec<usize> =
        ["显示名称", "别名", "推理范围", "上下文长度", "路由策略"]
            .iter()
            .map(|lbl| {
                direct_detail_labels
            .iter()
            .position(|l| l == lbl)
            .unwrap_or_else(|| {
                panic!("expected direct detail property row {lbl}, got {direct_detail_labels:?}")
            })
            })
            .collect();
    assert!(
        direct_row_positions.windows(2).all(|w| w[0] < w[1]),
        "direct model detail property rows must match custom route order, got {direct_row_positions:?}"
    );
    assert!(
        direct_detail_labels.iter().any(|l| l == "节点顺序"),
        "direct model detail must render unified read-only 节点顺序 container"
    );
    assert!(
        direct_detail_labels.iter().any(|l| l == "← 返回"),
        "direct model detail must render ← 返回 button, got {direct_detail_labels:?}"
    );
    assert!(
        direct_detail_labels.iter().any(|l| l == "复制路由"),
        "direct model detail must render 复制路由 button, got {direct_detail_labels:?}"
    );
    assert!(
        !direct_detail_labels.iter().any(|l| l.contains("线路")),
        "direct model detail must not contain 线路 copy, got {direct_detail_labels:?}"
    );
    assert!(
        !direct_detail_labels.iter().any(|l| l == "转为自定义线路"),
        "legacy 转为自定义线路 button must be removed"
    );
    assert!(
        !direct_detail_labels.iter().any(|l| l == "复制为自定义线路"),
        "direct model detail must use concise 复制路由 label"
    );
    assert_eq!(
        direct_detail_labels
            .iter()
            .filter(|l| l.as_str() == "直连模型")
            .count(),
        1,
        "direct model detail header must not render a duplicate 直连模型 tag, got {direct_detail_labels:?}"
    );

    // 3. Copying a direct model to a custom route pre-fills composer with bare model id & candidate,
    //    and respects the composer enable/disable switch on save.
    let direct_entry = snap
        .direct_models
        .iter()
        .find(|d| d.id == "openai/gpt-5")
        .expect("openai/gpt-5 direct entry")
        .clone();
    shell
        .models_ui
        .route_editor
        .open_composer_from_direct_model(&no_plugin_snap, &direct_entry);
    assert_eq!(shell.models_ui.route_editor.composer_name_input, "gpt-5");
    assert!(shell.models_ui.route_editor.composer_enabled);
    assert_eq!(shell.models_ui.route_editor.composer_candidates.len(), 1);
    assert_eq!(
        shell.models_ui.route_editor.composer_candidates[0].model,
        "gpt-5"
    );
    shell.models_ui.route_editor.composer_enabled = false;
    shell
        .models_ui
        .route_editor
        .save_composed_route(&tx, &no_plugin_snap);
    match rx.try_recv().expect("expected copied SaveRouterConfig") {
        Command::SaveRouterConfig(cfg) => {
            assert_eq!(cfg.routes[0].name, "gpt-5");
            assert!(!cfg.routes[0].enabled);
        }
        other => panic!("unexpected command: {other:?}"),
    }
}
