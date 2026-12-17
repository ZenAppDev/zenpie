//! Offscreen rendering and interaction tests for the left routing rail (`route_rail.rs`).

use std::collections::BTreeMap;

use cpui::{Context, Offscreen, Theme};
use zenpie_api::{RouterCandidateDto, RouterConfigDto, RouterRouteDto};

use super::route_tests::{active_router_status, sample_router_describe};
use crate::shell::PageId;
use crate::tokens::ThemeMode;
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

#[core::prelude::v1::test]
fn route_rail_copy_icons_copy_custom_and_auto_names_without_changing_selection() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.router_status = Some(active_router_status());
    live.plugin_ui_cache
        .insert("router-core".into(), sample_router_describe());
    live.router_config = RouterConfigDto {
        default_route: Some("coding-main".into()),
        aliases: BTreeMap::new(),
        routes: vec![
            RouterRouteDto {
                name: "coding-main".into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    model: "claude-sonnet-4".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "fast-backup".into(),
                strategy: "round_robin".into(),
                candidates: vec![RouterCandidateDto {
                    model: "gpt-4.1-mini".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
        ],
        disabled_direct_models: Default::default(),
    };

    let mut shell = ShellView::new(PageId::Routing, ThemeMode::Light, true);
    shell.live = Some(live);
    shell.models_ui.route_editor.selected_item = Some("route::coding-main".into());

    let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);

    let click_copy = |ctx: &mut Context, off: &mut Offscreen, shell: &mut ShellView, name: &str| {
        let buttons = super::route_rail::LAST_ROUTE_COPY_BUTTONS.with(|slot| slot.borrow().clone());
        let rect = buttons
            .iter()
            .find_map(|(n, r)| (n == name).then_some(*r))
            .unwrap_or_else(|| panic!("expected copy icon for {name:?} in {buttons:?}"));
        assert!(
            rect.w > 0.0 && rect.h > 0.0 && rect.x + rect.w <= 490.0,
            "copy icon must render inside left rail: {rect:?}"
        );
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        ctx.input.pointer = Some((cx, cy));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(off, shell);
        ctx.input.pressed = false;
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(off, shell);
        ctx.input.released = false;
        ctx.frame(off, shell);
    };

    // Clicking copy on an unselected custom route copies it without switching selection.
    click_copy(&mut ctx, &mut off, &mut shell, "fast-backup");
    assert_eq!(
        shell.models_ui.route_editor.selected_item.as_deref(),
        Some("route::coding-main")
    );
    assert_eq!(
        shell
            .models_ui
            .route_editor
            .copied_route
            .as_ref()
            .map(|(n, _)| n.as_str()),
        Some("fast-backup")
    );
    assert_eq!(
        shell.toast_last_text.as_deref(),
        Some("已复制「fast-backup」")
    );
}

#[core::prelude::v1::test]
fn custom_route_rail_items_render_visible_name_and_select_on_click() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.router_status = Some(active_router_status());
    live.plugin_ui_cache
        .insert("router-core".into(), sample_router_describe());
    let long_name = "deepseek-v4-1-flash-very-long-custom-route-name";
    let short_name = "deepseek-v4-1-flash";
    live.router_config = RouterConfigDto {
        default_route: Some(long_name.into()),
        aliases: BTreeMap::from([("ds".into(), short_name.into())]),
        routes: vec![
            RouterRouteDto {
                name: short_name.into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    model: "deepseek/deepseek-v4.1-flash".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: long_name.into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    model: "deepseek-flash".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
        ],
        disabled_direct_models: Default::default(),
    };

    let mut shell = ShellView::new(PageId::Routing, ThemeMode::Light, true);
    shell.live = Some(live);
    shell.models_ui.route_editor.selected_item = Some(format!("route::{short_name}"));

    let fonts = crate::ui::build_font_set(None, None);
    let mut off = Offscreen::with_fonts(1280.0, 820.0, 1.0, &fonts).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);

    let rows = super::route_rail::LAST_CUSTOM_ROUTE_ROWS.with(|slot| slot.borrow().clone());
    let copies = super::route_rail::LAST_ROUTE_COPY_BUTTONS.with(|slot| slot.borrow().clone());
    let snap = off.snapshot();

    for name in [short_name, long_name] {
        let row_rect = rows
            .iter()
            .find_map(|(n, r)| (n == name).then_some(*r))
            .unwrap_or_else(|| panic!("expected custom route row rect for {name:?}"));
        let copy_rect = copies
            .iter()
            .find_map(|(n, r)| (n == name).then_some(*r))
            .unwrap_or_else(|| panic!("expected copy button rect for {name:?}"));

        assert!(
            row_rect.w >= 160.0 && row_rect.h >= 44.0,
            "custom route {name:?} row must fit title + subtitle without collapsing: {row_rect:?}"
        );
        assert!(
            copy_rect.x > row_rect.x + 100.0 && copy_rect.x + copy_rect.w <= 490.0,
            "custom route {name:?} copy icon must stay aligned on right inside left rail: row={row_rect:?}, copy={copy_rect:?}"
        );

        let x0 = ((row_rect.x + 8.0).max(0.0) as usize).min(snap.width as usize);
        let x1 = ((copy_rect.x - 4.0).max(0.0) as usize).min(snap.width as usize);
        let y0 = ((row_rect.y + 4.0).max(0.0) as usize).min(snap.height as usize);
        let y1 = ((row_rect.y + row_rect.h - 4.0).max(0.0) as usize).min(snap.height as usize);
        let mut distinct = std::collections::HashSet::new();
        for y in y0..y1 {
            let row = y * snap.width as usize;
            for x in x0..x1 {
                distinct.insert(snap.pixels[row + x]);
            }
        }
        assert!(
            distinct.len() > 4,
            "custom route {name:?} text area left of copy icon must paint visible glyphs, got only {} colors in x={x0}..{x1}, y={y0}..{y1}",
            distinct.len()
        );
    }

    // Clicking the text area of the unselected custom route switches selection.
    let target = rows
        .iter()
        .find_map(|(n, r)| (n == long_name).then_some(*r))
        .expect("long_name row rect");
    ctx.input.pointer = Some((target.x + 24.0, target.y + target.h * 0.5));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut off, &mut shell);
    ctx.input.pressed = false;
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut off, &mut shell);
    ctx.input.released = false;
    ctx.frame(&mut off, &mut shell);

    assert_eq!(
        shell.models_ui.route_editor.selected_item.as_deref(),
        Some(format!("route::{long_name}").as_str())
    );
}

#[core::prelude::v1::test]
fn route_composer_offers_remote_peer_model_picker_and_hides_protocol_pills() {
    use serde_json::Value;
    use zenpie_api::{
        FederationModel, InferenceModelItem, NetworkZone, PeerHealth, PeerInfo, RouterStatus,
    };

    use super::catalog::effective_provider_capabilities;
    use super::route_catalog::build_route_catalog;
    use super::route_editor::RouteEditorState;
    use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
    use crate::session::Command;

    let peer_direct = PeerInfo {
        id: "cloud-hk".into(),
        name: "香港服务器".into(),
        zone: NetworkZone::External,
        inference_url: "https://hk.example.com".into(),
        enabled: true,
        health: PeerHealth::Online,
        model_count: 2,
        models: vec![
            FederationModel {
                id: "gpt-5".into(),
                protocols: vec!["openai_chat".into()],
                health: "healthy".into(),
                upstream_summary: None,
                limit: Some(zenpie_api::ProviderModelLimit {
                    context: Some(1_000_000),
                    output: None,
                }),
                ..FederationModel::default()
            },
            FederationModel {
                id: "claude-sonnet-4".into(),
                protocols: vec!["anthropic".into()],
                health: "healthy".into(),
                upstream_summary: None,
                limit: Some(zenpie_api::ProviderModelLimit {
                    context: Some(200_000),
                    output: None,
                }),
                ..FederationModel::default()
            },
        ],
        ..PeerInfo::default()
    };
    let peer_legacy = PeerInfo {
        id: "home-nas".into(),
        name: "家里 NAS".into(),
        zone: NetworkZone::Intranet,
        inference_url: "http://192.168.1.50:3625".into(),
        enabled: true,
        health: PeerHealth::Online,
        model_count: 1,
        models: Vec::new(),
        ..PeerInfo::default()
    };
    let detailed = vec![InferenceModelItem {
        id: "home-nas/qwen3-coder".into(),
        owned_by: "peer:home-nas".into(),
        protocols: vec!["openai_chat".into()],
        limit: Some(zenpie_api::ProviderModelLimit {
            context: Some(128_000),
            output: None,
        }),
        ..InferenceModelItem::default()
    }];

    let catalog = build_route_catalog(
        &[],
        &[],
        &[],
        &[peer_direct.clone(), peer_legacy],
        &detailed,
    );
    assert_eq!(catalog.peers.len(), 2);
    assert_eq!(
        catalog.peers[0]
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["gpt-5", "claude-sonnet-4"]
    );
    assert_eq!(catalog.peers[0].models[0].context_window, Some(1_000_000));
    assert_eq!(
        catalog.peers[1]
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["qwen3-coder"]
    );
    assert_eq!(catalog.peers[1].models[0].context_window, Some(128_000));

    // Render single-mode route detail with a remote peer candidate and open inline model picker
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.local_plugins = Some(LocalPluginsSnapshot {
        installed: vec![InstalledPluginRow {
            id: "router-core".into(),
            name: "路由核心".into(),
            version: "1.0.0".into(),
            kind: "wasm".into(),
            host: PluginHost::Gateway,
            slots: vec!["router".into()],
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "运行中".into(),
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: Vec::new(),
            capabilities: Value::Null,
        }],
        ..LocalPluginsSnapshot::default()
    });
    live.router_status = Some(RouterStatus {
        plugin_id: Some("router-core".into()),
        ..RouterStatus::default()
    });
    live.plugin_ui_cache
        .insert("router-core".into(), sample_router_describe());
    live.peers = vec![peer_direct];
    live.router_config = RouterConfigDto {
        default_route: Some("coding".into()),
        routes: vec![RouterRouteDto {
            name: "coding".into(),
            strategy: "failover".into(),
            allow_protocol_translation: true,
            auto_discovered: false,
            decision: None,
            candidates: vec![RouterCandidateDto {
                target: Some("peer".into()),
                peer_id: Some("cloud-hk".into()),
                model: "gpt-5".into(),
                protocol: Some("openai_chat".into()),
                protocols: vec!["openai_chat".into(), "anthropic".into()],
                ..RouterCandidateDto::default()
            }],
            ..RouterRouteDto::default()
        }],
        aliases: BTreeMap::new(),
        disabled_direct_models: Default::default(),
    };

    let mut shell = ShellView::new(PageId::Routing, ThemeMode::Light, false);
    shell.live = Some(live);

    let snap = {
        let live_ref = shell.live.as_ref().expect("live");
        let caps = effective_provider_capabilities(live_ref);
        RouteEditorState::build_snapshot(live_ref, &caps, &live_ref.router_config)
    };
    let route_for_sync = snap.router_cfg.routes[0].clone();
    shell.models_ui.route_editor.selected_item = Some("route::coding".into());
    shell
        .models_ui
        .route_editor
        .sync_detail_state_for_route(&route_for_sync);
    shell.models_ui.route_editor.detail_open_model_picker = Some(0);

    let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);

    let texts: Vec<String> = ctx
        .accessibility()
        .nodes
        .iter()
        .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
        .collect();
    assert!(
        texts.iter().any(|t| t == "gpt-5"),
        "remote peer candidate in single-mode detail must expose selectable model button, got {texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|t| t == "远程服务器：香港服务器 ▾" || t == "远程服务器：香港服务器"),
        "collapsed candidate origin trigger must use icon instead of verbose text, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "1M"),
        "candidate row must display context window capacity (e.g. 1M), got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "claude-sonnet-4"),
        "opening remote peer model picker must list remote peer models, got {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t == "编辑配置"),
        "single-mode detail must not render legacy edit mode button, got {texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("OpenAI Chat") || t.contains("Anthropic Messages")),
        "candidate list must not display model protocol pills, got {texts:?}"
    );

    // Opening provider/server picker lists and matches the active remote server; long model ID
    // trigger stays capped within `CANDIDATE_MODEL_TRIGGER_MAX_W`.
    assert!(super::route_candidates::candidate_matches_peer(
        &snap.router_cfg.routes[0].candidates[0],
        "cloud-hk"
    ));
    assert!(!super::route_candidates::candidate_matches_peer(
        &snap.router_cfg.routes[0].candidates[0],
        "home-nas"
    ));
    assert!(!super::route_candidates::candidate_matches_provider(
        &snap.router_cfg.routes[0].candidates[0],
        "provider-std",
        "openai"
    ));

    let long_model = "accounts/fireworks/models/deepseek-r1-0528-distill-qwen-32b-very-long-name";
    if let Some(live) = shell.live.as_mut() {
        live.router_config.routes[0].candidates[0].model = long_model.into();
    }
    shell.models_ui.route_editor.detail_open_model_picker = None;
    shell.models_ui.route_editor.detail_open_provider_picker = Some(0);
    ctx.frame(&mut off, &mut shell);
    let picker_texts: Vec<String> = ctx
        .accessibility()
        .nodes
        .iter()
        .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
        .collect();
    assert!(
        picker_texts.iter().any(|t| t == "远程服务器：香港服务器"),
        "expanded provider/server picker must render the active peer option, got {picker_texts:?}"
    );
    let model_text_w = ctx
        .accessibility()
        .nodes
        .iter()
        .find_map(|(_, n)| {
            if n.label().or_else(|| n.value()) == Some(long_model) {
                n.bounds().map(|b| (b.x1 - b.x0) as f32)
            } else {
                None
            }
        })
        .expect("expected long model dropdown trigger text bounds");
    assert!(
        model_text_w <= super::route_candidates::CANDIDATE_MODEL_TRIGGER_MAX_W,
        "model dropdown trigger text width ({model_text_w}) must be capped within {}px",
        super::route_candidates::CANDIDATE_MODEL_TRIGGER_MAX_W
    );
    if let Some(live) = shell.live.as_mut() {
        live.router_config.routes[0].candidates[0].model = "gpt-5".into();
    }

    // Committing an instant update strips pinned static protocols from peer candidates so
    // router-core keeps them in primary order and gateway resolves protocols dynamically.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let route = snap.router_cfg.routes[0].clone();
    shell
        .models_ui
        .route_editor
        .commit_instant_route_update(&tx, &snap, "coding", route);
    let saved_cfg = std::iter::from_fn(|| rx.try_recv().ok())
        .find_map(|cmd| match cmd {
            Command::SaveRouterConfig(cfg) => Some(cfg),
            _ => None,
        })
        .expect("committing instant route update must emit SaveRouterConfig");
    let peer_cand = &saved_cfg.routes[0].candidates[0];
    assert_eq!(peer_cand.target.as_deref(), Some("peer"));
    assert_eq!(peer_cand.peer_id.as_deref(), Some("cloud-hk"));
    assert_eq!(peer_cand.protocol, None);
    assert!(peer_cand.protocols.is_empty());
}
