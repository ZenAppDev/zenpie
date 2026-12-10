//! GPUI `VisualTestContext` & source-redline tests for `模型供应商` (`PageId::Providers`),
//! `路由与转发` (`PageId::Routing`), tray close->reopen lifecycle (`#60`), and `#59` plain copy.

use std::path::{Path, PathBuf};

use gpui_kit::*;
use serde_json::json;
use zenpie_api::{
    PoolKeyStatus, PoolStatus, ProviderCapabilityInfo, ProviderModelFetchStatus, ProviderModelItem,
    ProviderModelsEntry, ProviderModelsResponse,
};

use super::catalog::ModelCapabilityFilter;
use super::{ProviderDetailTab, RoutingSection, select_provider_group, select_routing_section};
use crate::shell::PageId;
use crate::tokens::ThemeMode;
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
}

fn sample_key(id: u64, label: &str) -> PoolKeyStatus {
    PoolKeyStatus {
        id,
        label: label.into(),
        masked: format!("sk-***{id}"),
        weight: 1,
        priority: 0,
        health: "healthy".into(),
        cooldown_secs: None,
    }
}

fn populate_sample_providers(live: &mut LiveMatrix) {
    live.provider_capabilities = vec![
        ProviderCapabilityInfo {
            plugin_id: "provider-openai".into(),
            plugin_name: "OpenAI".into(),
            provider_id: "openai-main".into(),
            name: "OpenAI Official (Global)".into(),
            auth: vec!["api_key".into(), "oauth".into()],
            protocols: vec!["openai_chat".into(), "openai_responses".into()],
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-openai".into(),
            plugin_name: "OpenAI".into(),
            provider_id: "openai-eu".into(),
            name: "OpenAI Enterprise (EU)".into(),
            auth: vec!["api_key".into()],
            protocols: vec!["openai_chat".into()],
            ..ProviderCapabilityInfo::default()
        },
    ];
    live.keypools = vec![PoolStatus {
        plugin: "provider-openai".into(),
        pool: "openai-main".into(),
        strategy: "round_robin".into(),
        keys: vec![
            sample_key(1, "primary"),
            sample_key(2, "backup-a"),
            sample_key(3, "backup-b"),
        ],
    }];
    let models: Vec<ProviderModelItem> = (0..120)
        .map(|idx| ProviderModelItem {
            id: if idx % 10 == 0 {
                format!("o3-reasoner-{idx:03}")
            } else {
                format!("gpt-4.1-model-{idx:03}")
            },
            name: format!("Model {idx:03}"),
            protocols: vec!["openai_chat".into()],
            enabled: idx < 80,
            ..ProviderModelItem::default()
        })
        .collect();
    live.provider_models = ProviderModelsResponse {
        providers: vec![ProviderModelsEntry {
            plugin_id: "provider-openai".into(),
            provider_id: "openai-main".into(),
            label: "OpenAI Official".into(),
            pool: "openai-main".into(),
            status: ProviderModelFetchStatus::Ok,
            selection_mode: "all".into(),
            protocols: vec!["openai_chat".into()],
            models,
            error: None,
            fetched_at: 1_700_000_000_000,
            ..ProviderModelsEntry::default()
        }],
        ..ProviderModelsResponse::default()
    };
}

#[core::prelude::v1::test]
fn providers_2pane_tabs_inline_keys_batch_and_120_models_render_cleanly() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let mut app = TestAppContext::build(dispatcher, None);
            let cx = &mut app;
            cx.update(gpui_kit::component::init);

            let (mut live, _rx) = LiveMatrix::new_for_test();
            populate_sample_providers(&mut live);

            let shell = cx.new(|_| {
                let mut s = ShellView::new(PageId::Providers, ThemeMode::Light, true);
                s.live = Some(live);
                s
            });
            cx.update(|cx| select_provider_group("provider-openai", cx));

            let shell_win = shell.clone();
            let (_root, vcx) = cx.add_window_view(move |window, cx| {
                gpui_kit::component::Root::new(shell_win, window, cx)
            });
            draw(vcx);

            // 1. Verify 2-pane layout (`260px` left rail + right workspace) & 0 idle shimmer
            let rail_b = vcx
                .debug_bounds("providers-left-rail")
                .expect("260px left rail bounds");
            assert!(
                (f32::from(rail_b.size.width) - 260.0).abs() <= 1.5,
                "left rail must be 260px wide, got {:?}",
                rail_b.size.width
            );
            assert!(vcx.debug_bounds("providers-2pane-workspace").is_some());
            assert!(vcx.debug_bounds("provider-search-bar").is_some());
            assert!(vcx.debug_bounds("provider-plan-pills").is_some());
            assert!(
                vcx.debug_bounds("provider-models-loading-shimmer")
                    .is_none(),
                "0% idle CPU/GPU: shimmer must never mount while not loading"
            );

            // 2. Expand inline `+ 添加密钥` row (`surface_container_low`) & `>= 3` keys batch toolbar
            let keys_view = shell.read_with(vcx, |s, _| {
                s.models_ui
                    .borrow()
                    .keys_tab_view
                    .clone()
                    .expect("keys_tab_view mounted")
            });
            vcx.update(|window, cx| {
                keys_view.update(cx, |v, cx| {
                    v.open_add_form("openai-main".into(), vec!["sk-".into()], window, cx);
                    v.batch_mode = true;
                    cx.notify();
                });
            });
            draw(vcx);
            assert!(
                vcx.debug_bounds("inline-key-editor-row").is_some(),
                "inline key editor row must expand in-page"
            );
            assert!(
                vcx.debug_bounds("keys-batch-toolbar").is_some(),
                ">= 3 keys must reveal inline batch toolbar"
            );

            // 3. Switch to `可用模型` tab and verify all 120 rows render inline (no modal nesting!)
            shell.update(vcx, |s, cx| {
                s.models_ui.borrow_mut().provider_tab = ProviderDetailTab::Models;
                cx.notify();
            });
            draw(vcx);
            assert!(vcx.debug_bounds("provider-models-search-bar").is_some());
            assert!(vcx.debug_bounds("provider-model-row-0").is_some());
            assert!(
                vcx.debug_bounds("provider-model-row-119").is_some(),
                "all 120 provider models must be reachable inline without truncation"
            );

            // 4. Switch to `连接设置与诊断` tab and verify 0 idle status shimmer
            shell.update(vcx, |s, cx| {
                s.models_ui.borrow_mut().provider_tab = ProviderDetailTab::PluginConfig;
                cx.notify();
            });
            draw(vcx);
            assert!(
                vcx.debug_bounds("plugin-tab-status-shimmer").is_none(),
                "status shimmer must not mount when ui_loading is false"
            );
        },
        None,
    );
}

#[core::prelude::v1::test]
fn routing_top_tabs_inline_composer_aliases_and_4x4_matrix_render_cleanly() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let mut app = TestAppContext::build(dispatcher, None);
            let cx = &mut app;
            cx.update(gpui_kit::component::init);

            let (mut live, _rx) = LiveMatrix::new_for_test();
            populate_sample_providers(&mut live);
            live.router_settings = json!({
                "default_route": "coding-main",
                "aliases": { "sonnet": "coding-main" },
                "routes": [{
                    "name": "coding-main",
                    "strategy": "failover",
                    "candidates": [{
                        "plugin": "provider-openai",
                        "provider": "openai-main",
                        "model": "gpt-4.1-model-001"
                    }]
                }]
            });

            let shell = cx.new(|_| {
                let mut s = ShellView::new(PageId::Routing, ThemeMode::Dark, true);
                s.live = Some(live);
                s
            });
            cx.update(|cx| select_routing_section(RoutingSection::Routes, cx));

            let shell_win = shell.clone();
            let (_root, vcx) = cx.add_window_view(move |window, cx| {
                gpui_kit::component::Root::new(shell_win, window, cx)
            });
            draw(vcx);

            // 1. `自动备用路线`: inline alias composer + expandable route composer card
            assert!(vcx.debug_bounds("routing-page-workspace").is_some());
            assert!(vcx.debug_bounds("route-editor-workspace").is_some());
            assert!(vcx.debug_bounds("inline-alias-composer-row").is_some());

            let route_view = shell.read_with(vcx, |s, _| {
                s.models_ui
                    .borrow()
                    .route_editor_view
                    .clone()
                    .expect("route_editor_view mounted")
            });
            vcx.update(|window, cx| {
                route_view.update(cx, |v, cx| v.open_new_composer(window, cx));
            });
            draw(vcx);
            assert!(
                vcx.debug_bounds("inline-route-composer-card").is_some(),
                "inline route composer card must expand in-page"
            );

            // 2. `上下文与思考深度`
            vcx.update(|_, cx| select_routing_section(RoutingSection::ModelPolicy, cx));
            shell.update(vcx, |_, cx| cx.notify());
            draw(vcx);
            assert!(vcx.debug_bounds("routing-policy-panel").is_some());

            // 3. `接口格式兼容 (4×4)`: inline 4×4 matrix & curl/SDK snippets without modal
            vcx.update(|_, cx| select_routing_section(RoutingSection::Protocol, cx));
            shell.update(vcx, |_, cx| cx.notify());
            draw(vcx);
            assert!(
                vcx.debug_bounds("protocol-4x4-matrix").is_some(),
                "4x4 format compatibility matrix must render inline"
            );
            assert!(
                vcx.debug_bounds("protocol-snippets-card").is_some(),
                "curl/SDK snippets card must render inline"
            );
        },
        None,
    );
}

#[core::prelude::v1::test]
fn tray_close_reopen_recreates_fresh_window_scoped_search_inputs() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let mut app = TestAppContext::build(dispatcher, None);
            let cx = &mut app;
            cx.update(gpui_kit::component::init);

            let (mut live, _rx) = LiveMatrix::new_for_test();
            populate_sample_providers(&mut live);

            let shell = cx.new(|_| {
                let mut s = ShellView::new(PageId::Providers, ThemeMode::Light, true);
                s.live = Some(live);
                s
            });

            // Open Window 1
            let s1 = shell.clone();
            let (win1_view, vcx1) = cx
                .add_window_view(move |window, cx| gpui_kit::component::Root::new(s1, window, cx));
            draw(vcx1);

            let old_search_id = shell.read_with(vcx1, |s, _| {
                s.models_ui
                    .borrow()
                    .provider_search_view
                    .as_ref()
                    .expect("window 1 search view")
                    .entity_id()
            });

            // Simulate hide-to-tray (`drop_window_subviews` clears all window-bound entities)
            shell.update(vcx1, |s, _| s.drop_window_subviews());
            vcx1.update(|window, _| window.remove_window());
            drop(win1_view);

            // Reopen in Window 2 with the same `ShellView`
            let s2 = shell.clone();
            let (_win2_view, vcx2) = cx
                .add_window_view(move |window, cx| gpui_kit::component::Root::new(s2, window, cx));
            draw(vcx2);

            let new_search_id = shell.read_with(vcx2, |s, _| {
                s.models_ui
                    .borrow()
                    .provider_search_view
                    .as_ref()
                    .expect("window 2 search view recreated")
                    .entity_id()
            });
            assert_ne!(
                old_search_id, new_search_id,
                "tray reopen must allocate a fresh window-scoped ProviderSearchBarView"
            );
            assert!(vcx2.debug_bounds("provider-search-bar").is_some());

            // Type a live filter query in Window 2 and verify left rail updates cleanly
            shell.update(vcx2, |s, cx| {
                s.models_ui.borrow_mut().provider_search_query = "o3-reasoner".into();
                cx.notify();
            });
            draw(vcx2);
            assert!(vcx2.debug_bounds("provider-rail-item-0").is_some());
            assert_eq!(ModelCapabilityFilter::Reasoning.label(), "深度思考");
        },
        None,
    );
}

fn collect_owned_rs_files(ui_dir: &Path, out: &mut Vec<PathBuf>) {
    for stem in ["models", "protocol", "key_sheet"] {
        let root_file = ui_dir.join(format!("{stem}.rs"));
        if root_file.is_file() {
            out.push(root_file);
        }
        let sub_dir = ui_dir.join(stem);
        if sub_dir.is_dir()
            && let Ok(entries) = std::fs::read_dir(&sub_dir)
        {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("rs") {
                    out.push(p);
                }
            }
        }
    }
}

#[core::prelude::v1::test]
fn slice2_owned_files_enforce_line_caps_zero_allow_and_plain_chinese_copy() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ui_dir = manifest_dir.join("src").join("ui");
    let mut files = Vec::new();
    collect_owned_rs_files(&ui_dir, &mut files);
    assert!(
        files.len() >= 14,
        "expected modularized Slice 2 files, found {}",
        files.len()
    );

    let allow_attr = concat!("#", "[allow(");
    let inner_allow_attr = concat!("#!", "[allow(");
    let banned_jargon: [&str; 12] = [
        concat!("Key", "Pool"),
        concat!("凭据", "池"),
        concat!("密钥", "池"),
        concat!("熔", "断"),
        concat!("亲", "和"),
        concat!("回退", "链"),
        concat!("M×", "N"),
        concat!("零拷贝", "直通"),
        concat!("远端", "节点"),
        concat!("共享", "节点"),
        concat!("联", "邦"),
        concat!("信任", "账本"),
    ];

    for path in &files {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        assert_ne!(name, "mod.rs", "0 mod.rs redline violated by {path:?}");

        let content = std::fs::read_to_string(path).expect("read owned source file");
        let line_count = content.lines().count();
        if name == "key_sheet.rs" {
            assert!(
                line_count <= 750,
                "key_sheet.rs must be <= 750 lines, got {line_count}"
            );
        }
        assert!(
            line_count <= 900,
            "{path:?} exceeds 900-line modular target: {line_count} lines"
        );
        assert!(
            !content.contains(allow_attr) && !content.contains(inner_allow_attr),
            "0 allow attribute redline violated in {path:?}"
        );

        // Scan user-facing strings (quoted literals) for banned `#59` jargon
        if name != "visual_tests.rs" {
            for line in content.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") {
                    continue;
                }
                if trimmed.contains('"') {
                    for term in banned_jargon {
                        for seg in trimmed.split('"').skip(1).step_by(2) {
                            assert!(
                                !seg.contains(term),
                                "banned jargon {term:?} in string literal of {path:?}: {trimmed}"
                            );
                        }
                    }
                }
            }
        }
    }
}
