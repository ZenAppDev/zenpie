use zenpie_api::{NetworkConfigDto, NetworkTestResultDto, NetworkZone, WebSearchMode};

use super::*;
use crate::session::Command;
use crate::ui::state::LiveMatrix;
use crate::ui::*;

#[core::prelude::v1::test]
fn network_mode_roundtrip_and_snippets() {
    assert_eq!(ZENPIE_HOMEPAGE_URL, "https://zenappdev.com/");
    assert_eq!(network_zone_text(NetworkZone::Local), "本机");
    assert_eq!(network_zone_text(NetworkZone::Intranet), "局域网");
    assert_eq!(network_zone_text(NetworkZone::External), "公网");

    assert_eq!(network_mode_to_index("system"), 0);
    assert_eq!(network_mode_to_index("custom"), 1);
    assert_eq!(network_mode_to_index("direct"), 2);
    assert_eq!(network_index_to_mode(0), "system");
    assert_eq!(network_index_to_mode(1), "custom");
    assert_eq!(network_index_to_mode(2), "direct");
    assert_eq!(friendly_proxy_source("windows-wininet"), "Windows 系统代理");
    assert_eq!(friendly_proxy_source("fallback"), "配置文件默认代理");
    assert_eq!(friendly_proxy_source("direct"), "直连网络");

    let url = normalize_http_url("127.0.0.1:3625");
    assert_eq!(url, "http://127.0.0.1:3625");
    assert!(gateway_snippet_code(0, &url).contains("http://127.0.0.1:3625/v1"));
    assert!(gateway_snippet_code(1, &url).contains("anthropic.Anthropic"));
    assert!(gateway_snippet_code(2, &url).contains("curl http://127.0.0.1:3625/v1"));
    assert!(gateway_snippet_code(3, &url).contains("client.responses.create"));
    assert!(
        gateway_snippet_code(4, &url)
            .contains("http://127.0.0.1:3625/v1beta/models/claude-sonnet-4-5:generateContent")
    );
}

#[core::prelude::v1::test]
fn web_search_mode_selector_roundtrip() {
    for (idx, mode) in [
        (0, WebSearchMode::Auto),
        (1, WebSearchMode::NativeOnly),
        (2, WebSearchMode::Emulate),
        (3, WebSearchMode::Off),
    ] {
        assert_eq!(web_search_mode_to_index(mode), idx);
        assert_eq!(web_search_index_to_mode(idx), mode);
        assert!(!web_search_mode_description(mode).is_empty());
    }
    assert_eq!(web_search_index_to_mode(99), WebSearchMode::Auto);
}

#[core::prelude::v1::test]
fn visual_network_settings_clicks_probe_url_and_confirmed_save_inside_scroll_column() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let mut emitted = Vec::<Command>::new();
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut cx;
            cx.update(gpui_kit::component::init);

            let (live, mut cmd_rx) = LiveMatrix::new_for_test();
            let (shell, cx) = cx.add_window_view(|_, _| {
                let mut s = ShellView::new(
                    PageId::Settings(SettingsSection::Network),
                    ThemeMode::Light,
                    false,
                );
                s.reduce_motion = true;
                s.live = Some(live);
                s
            });
            let cx: &mut VisualTestContext = cx;
            let draw = |cx: &mut VisualTestContext| {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    _ = window.draw(cx);
                });
            };
            draw(cx);
            draw(cx);

            let custom_btn = cx
                .debug_bounds("net-mode-1")
                .expect("custom proxy mode pill");
            cx.simulate_click(custom_btn.center(), gpui_kit::Modifiers::none());
            draw(cx);
            assert!(
                cx.debug_bounds("net-dirty-hint").is_some()
                    && cx.debug_bounds("net-http-proxy-input").is_some(),
                "switching to custom mode inside scroll_column must mark dirty & reveal proxy inputs"
            );

            let net_view = shell.read_with(cx, |s, _| {
                s.network_view
                    .borrow()
                    .clone()
                    .expect("strong network_view")
            });
            cx.update(|window, cx| {
                net_view.update(cx, |v, cx| {
                    let inp = v.inputs.as_ref().expect("network inputs initialized");
                    inp.http_proxy.update(cx, |s, cx| {
                        s.set_value("http://127.0.0.1:7897".to_string(), window, cx);
                    });
                    inp.https_proxy.update(cx, |s, cx| {
                        s.set_value("http://127.0.0.1:7897".to_string(), window, cx);
                    });
                    inp.test_url.update(cx, |s, cx| {
                        s.set_value("https://example.com/healthz".to_string(), window, cx);
                    });
                });
            });
            draw(cx);

            let test_btn = cx
                .debug_bounds("net-test-proxy")
                .expect("test proxy button");
            cx.simulate_click(test_btn.center(), gpui_kit::Modifiers::none());
            draw(cx);

            let save_btn = cx
                .debug_bounds("net-save-apply")
                .expect("save network button");
            cx.simulate_click(save_btn.center(), gpui_kit::Modifiers::none());
            draw(cx);

            let dirty_before_confirm = net_view.read_with(cx, |v, _| v.dirty);
            assert!(
                dirty_before_confirm && cx.debug_bounds("net-dirty-hint").is_some(),
                "dirty must not clear optimistically before Update::NetworkConfig arrives"
            );

            shell.update(cx, |s, cx| {
                let live = s.live.as_mut().expect("live");
                live.network_testing = false;
                live.network_test_result = Some(Ok(NetworkTestResultDto {
                    test_url: "https://example.com/healthz".into(),
                    status: 200,
                    latency_ms: 42,
                    mode: "custom".into(),
                    source: "custom".into(),
                    effective_proxy: Some("http://127.0.0.1:7897".into()),
                }));
                cx.notify();
            });
            draw(cx);
            assert!(
                cx.debug_bounds("net-test-result-ok").is_some(),
                "Update::NetworkTestResult must invalidate retained NetworkSettingsView"
            );

            shell.update(cx, |s, cx| {
                let live = s.live.as_mut().expect("live");
                live.network_config = NetworkConfigDto {
                    mode: "custom".into(),
                    http_proxy: Some("http://127.0.0.1:7897".into()),
                    https_proxy: Some("http://127.0.0.1:7897".into()),
                    all_proxy: None,
                    no_proxy: String::new(),
                    effective_source: Some("custom".into()),
                    effective_proxy: Some("http://127.0.0.1:7897".into()),
                };
                live.network_config_seq = live.network_config_seq.wrapping_add(1);
                cx.notify();
            });
            draw(cx);
            assert!(
                !net_view.read_with(cx, |v, _| v.dirty)
                    && cx.debug_bounds("net-dirty-hint").is_none(),
                "dirty must clear once Update::NetworkConfig confirms save"
            );

            while let Ok(cmd) = cmd_rx.try_recv() {
                emitted.push(cmd);
            }

            assert!(
                emitted.iter().any(|c| matches!(
                    c,
                    Command::TestNetworkProxy {
                        config: Some(cfg),
                        test_url: Some(url),
                    } if cfg.mode == "custom"
                        && cfg.http_proxy.as_deref() == Some("http://127.0.0.1:7897")
                        && url == "https://example.com/healthz"
                )),
                "expected Command::TestNetworkProxy with custom config & test_url, got: {emitted:?}"
            );
            assert!(
                emitted.iter().any(|c| matches!(
                    c,
                    Command::SaveNetworkConfig(cfg)
                        if cfg.mode == "custom"
                            && cfg.http_proxy.as_deref() == Some("http://127.0.0.1:7897")
                            && cfg.https_proxy.as_deref() == Some("http://127.0.0.1:7897")
                )),
                "expected Command::SaveNetworkConfig with custom config, got: {emitted:?}"
            );
        },
        None,
    );
}
