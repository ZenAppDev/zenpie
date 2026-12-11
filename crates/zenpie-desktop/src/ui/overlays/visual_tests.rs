//! GPUI `VisualTestContext` 几何、浮层滚动、托盘生命周期、工作区切换器与一键粘贴配对弹窗测试。

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::*;
use zenpie_api::NetworkZone;
use zenpie_decl::LoadMode;

use crate::pages::Status;
use crate::session::{Command, WorkspaceServerSummary, WorkspaceTarget};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::{AccentPreset, ThemeMode, ThemePreset, size};
use crate::ui::state::{self, LiveMatrix};
use crate::ui::{APPLIED_NOTICE_AUTO_DISMISS, ShellView, TOAST_AUTO_DISMISS};

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
}

fn scroll(cx: &mut VisualTestContext, pos: Point<Pixels>, dy: f32) {
    cx.simulate_event(ScrollEvent {
        position: pos,
        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
        ..Default::default()
    });
    draw(cx);
}

#[core::prelude::v1::test]
fn visual_appearance_popover_fits_min_window_and_overlays_scroll() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let exec = Arc::new(dispatcher.clone());
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut cx;
            cx.update(gpui_kit::component::init);

            let (view, cx) = cx.add_window_view(|_, _| {
                let mut shell = ShellView::new(PageId::Overview, ThemeMode::Light, false);
                assert_eq!(shell.theme_preset, ThemePreset::GraphiteLight);
                assert_eq!(shell.accent, AccentPreset::Graphite);
                shell.reduce_motion = true;
                shell.appearance_menu_open = true;
                shell
            });
            let cx: &mut VisualTestContext = cx;
            let handle = cx.update(|window, _| window.window_handle());
            cx.simulate_window_resize(
                handle,
                gpui_kit::size(px(size::MIN_WINDOW.0), px(size::MIN_WINDOW.1)),
            );
            draw(cx);

            let card_bounds = cx
                .debug_bounds("appearance-popover-card")
                .expect("appearance popover card bounds");
            assert!(
                card_bounds.bottom() <= px(size::MIN_WINDOW.1),
                "appearance popover bottom ({:?}) must fit inside {}px minimum window height",
                card_bounds.bottom(),
                size::MIN_WINDOW.1
            );

            let first_theme = cx
                .debug_bounds("quick-theme-graphite_light")
                .expect("first graphite_light theme tile bounds");
            let google_theme = cx
                .debug_bounds("quick-theme-google_light")
                .expect("google_light theme tile bounds");
            let last_theme = cx
                .debug_bounds("quick-theme-sakura_glass")
                .expect("last theme tile bounds");
            assert!(
                first_theme.origin.y >= card_bounds.origin.y
                    && google_theme.origin.y >= card_bounds.origin.y
                    && last_theme.bottom() <= card_bounds.bottom(),
                "all 14 themes must be visible simultaneously inside quick appearance card without scrolling \
                 (first={first_theme:?}, last={last_theme:?}, card={card_bounds:?})"
            );

            view.update(cx, |this, cx| {
                this.appearance_menu_open = false;
                this.goto(PageId::Settings(SettingsSection::Appearance));
                cx.notify();
            });
            draw(cx);
            let appearance_content = cx
                .debug_bounds("appearance-page-content")
                .expect("appearance page content bounds");
            assert!(
                appearance_content.bottom() <= px(size::MIN_WINDOW.1),
                "compact appearance settings page ({:?}) must fit completely inside {}px minimum window height without scrolling",
                appearance_content.bottom(),
                size::MIN_WINDOW.1
            );

            view.update(cx, |this, cx| {
                this.palette_open = true;
                cx.notify();
            });
            draw(cx);
            let first_cmd = cx
                .debug_bounds("palette-item-0")
                .expect("first command palette item bounds");
            let cmd_y0 = first_cmd.origin.y;
            scroll(cx, first_cmd.center(), -160.);
            let cmd_y_after = cx
                .debug_bounds("palette-item-0")
                .expect("first command palette item bounds after scroll")
                .origin
                .y;
            assert!(
                cmd_y_after < cmd_y0,
                "command palette list must scroll vertically (before={cmd_y0:?}, after={cmd_y_after:?})"
            );

            drop(exec);
        },
        None,
    );
}

#[core::prelude::v1::test]
fn visual_ota_applied_notice_auto_dismisses_and_protects_actionable_hints() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let exec = Arc::new(dispatcher.clone());
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut cx;
            cx.update(gpui_kit::component::init);

            let (view, cx) = cx.add_window_view(|_, _| {
                let mut shell = ShellView::new(PageId::Overview, ThemeMode::Light, false);
                shell.reduce_motion = true;
                shell.set_ota_hint(Some("已更新到 v0.4.5".into()));
                shell
            });
            let cx: &mut VisualTestContext = cx;
            draw(cx);

            cx.background_executor
                .advance_clock(APPLIED_NOTICE_AUTO_DISMISS - Duration::from_secs(1));
            draw(cx);
            assert_eq!(
                view.update(cx, |s, _| s.ota_hint.clone()).as_deref(),
                Some("已更新到 v0.4.5")
            );

            cx.background_executor.advance_clock(Duration::from_secs(2));
            draw(cx);
            assert_eq!(view.update(cx, |s, _| s.ota_hint.clone()), None);

            view.update(cx, |s, cx| {
                s.set_ota_hint(Some("已更新到 v0.4.5".into()));
                cx.notify();
            });
            draw(cx);
            view.update(cx, |s, cx| {
                s.set_ota_hint(Some("更新可用 v0.4.6".into()));
                cx.notify();
            });
            draw(cx);
            cx.background_executor
                .advance_clock(APPLIED_NOTICE_AUTO_DISMISS + Duration::from_secs(5));
            draw(cx);
            assert_eq!(
                view.update(cx, |s, _| s.ota_hint.clone()).as_deref(),
                Some("更新可用 v0.4.6")
            );

            drop(exec);
        },
        None,
    );
}

#[core::prelude::v1::test]
fn visual_tray_close_and_reopen_keeps_search_inputs_and_retained_subviews_responsive() {
    use crate::matrix::{Capability, MatrixRow};
    use zenpie_api::ProviderCapabilityInfo;
    use zenpie_decl::Assignment;

    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut cx;
            cx.update(gpui_kit::component::init);

            let make_live = || {
                let (mut live, rx) = LiveMatrix::new_for_test();
                live.mcp_enabled = true;
                live.skills_enabled = true;
                live.provider_capabilities = vec![ProviderCapabilityInfo {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux".into(),
                    name: "ZenMux".into(),
                    auth: vec!["api_key".into()],
                    protocols: vec!["openai".into()],
                    ..ProviderCapabilityInfo::default()
                }];
                live.rows = vec![MatrixRow {
                    plugin_id: "mcp-hub".into(),
                    capability: Capability::Mcp,
                    assignment: Assignment {
                        id: "context7".into(),
                        label: "Context7".into(),
                        enabled: true,
                        targets: zenpie_decl::Targets::Global,
                        load_mode: LoadMode::Static,
                    },
                }];
                (live, rx)
            };

            let (live1, _rx1) = make_live();
            let win1 = cx.open_window(
                gpui_kit::size(px(size::DEFAULT_WINDOW.0), px(size::DEFAULT_WINDOW.1)),
                move |_, _| {
                    let mut s = ShellView::new(PageId::Providers, ThemeMode::Light, false);
                    s.reduce_motion = true;
                    s.live = Some(live1);
                    s
                },
            );
            {
                let mut vcx1 = VisualTestContext::from_window(win1.into(), cx);
                draw(&mut vcx1);

                win1.update(&mut vcx1, |shell, window, cx| {
                    let items = shell.command_palette_items();
                    let net_item = items
                        .iter()
                        .find(|i| {
                            i.action
                                == state::PaletteAction::Goto(PageId::Settings(
                                    SettingsSection::Network,
                                ))
                        })
                        .expect("network palette item");
                    assert_eq!(net_item.subtitle, "配置系统、自定义或直连代理并测试连通性");

                    shell.execute_palette_action(state::PaletteAction::CheckUpdates, window, cx);
                    assert_eq!(
                        shell.live.as_ref().and_then(|l| l.message.as_deref()),
                        Some(state::OTA_CHECKING_MESSAGE)
                    );
                })
                .expect("win1 palette check");

                let psearch1 = vcx1
                    .debug_bounds("provider-search-bar")
                    .expect("win1 provider search bar");
                vcx1.simulate_click(psearch1.center(), gpui_kit::Modifiers::none());
                draw(&mut vcx1);
                vcx1.simulate_keystrokes("oldwin");
                draw(&mut vcx1);

                let _ = win1.update(&mut vcx1, |shell, _, cx| {
                    shell.navigate_to(PageId::Mcp, cx);
                });
                draw(&mut vcx1);
                let mtrig1 = vcx1
                    .debug_bounds("matrix-search-trigger")
                    .expect("win1 mcp search trigger");
                vcx1.simulate_click(mtrig1.center(), gpui_kit::Modifiers::none());
                draw(&mut vcx1);
                vcx1.simulate_keystrokes("oldmcp");
                draw(&mut vcx1);

                let _ = win1.update(&mut vcx1, |shell, window, _| {
                    let _ = shell.prepare_hide_to_tray(window);
                    window.remove_window();
                });
                vcx1.run_until_parked();
            }

            let (live2, _rx2) = make_live();
            let win2 = cx.open_window(
                gpui_kit::size(px(size::DEFAULT_WINDOW.0), px(size::DEFAULT_WINDOW.1)),
                move |_, _| {
                    let mut s = ShellView::new(PageId::Providers, ThemeMode::Light, false);
                    s.reduce_motion = true;
                    s.live = Some(live2);
                    s
                },
            );
            let mut vcx2 = VisualTestContext::from_window(win2.into(), cx);
            draw(&mut vcx2);

            let initial_q = win2
                .read_with(&vcx2, |s, _| {
                    s.models_ui.borrow().provider_search_query.clone()
                })
                .expect("read win2 initial query");
            assert_eq!(initial_q, "");
            let psearch2 = vcx2
                .debug_bounds("provider-search-bar")
                .expect("win2 provider search bar");
            vcx2.simulate_click(psearch2.center(), gpui_kit::Modifiers::none());
            draw(&mut vcx2);
            vcx2.simulate_keystrokes("zenmux");
            draw(&mut vcx2);
            let updated_q = win2
                .read_with(&vcx2, |s, _| {
                    s.models_ui.borrow().provider_search_query.clone()
                })
                .expect("read win2 updated query");
            assert_eq!(updated_q, "zenmux");

            let _ = win2.update(&mut vcx2, |shell, _, cx| {
                shell.navigate_to(PageId::Mcp, cx);
            });
            draw(&mut vcx2);
            let mtrig2 = vcx2
                .debug_bounds("matrix-search-trigger")
                .expect("win2 mcp search trigger");
            vcx2.simulate_click(mtrig2.center(), gpui_kit::Modifiers::none());
            draw(&mut vcx2);
            assert!(vcx2.debug_bounds("matrix-search-active").is_some());
            vcx2.simulate_keystrokes("context7");
            draw(&mut vcx2);
            let mcp_q = win2
                .read_with(&vcx2, |s, _| s.matrix_search_query(Capability::Mcp))
                .expect("read win2 mcp query");
            assert_eq!(mcp_q, "context7");

            let _ = win2.update(&mut vcx2, |shell, _, cx| {
                shell.navigate_to(PageId::Requests, cx);
            });
            draw(&mut vcx2);
            assert!(
                win2.read_with(&vcx2, |s, _| s.flow_canvas_view.borrow().is_some())
                    .expect("read flow_canvas_view on Requests")
            );
            let _ = win2.update(&mut vcx2, |shell, _, cx| {
                shell.navigate_to(PageId::Overview, cx);
            });
            draw(&mut vcx2);
            assert!(
                win2.read_with(&vcx2, |s, _| s.flow_canvas_view.borrow().is_none())
                    .expect("read flow_canvas_view after leaving Requests")
            );
        },
        None,
    );
}

#[core::prelude::v1::test]
fn visual_workspace_switcher_remote_banner_and_pairing_sheet_mask_secrets() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut cx;
            cx.update(gpui_kit::component::init);

            let (mut live, mut rx) = LiveMatrix::new_for_test();
            live.workspace_servers = vec![WorkspaceServerSummary {
                id: "home-nas".into(),
                name: "家里 NAS".into(),
                zone: NetworkZone::Intranet,
                inference_url: "http://192.168.1.50:3625".into(),
                admin_url: Some("http://192.168.1.50:3626".into()),
                manageable: true,
                online: Some(true),
                latency_ms: Some(11),
                version: Some("0.0.1".into()),
                last_error: None,
            }];

            let (view, cx) = cx.add_window_view(move |_, _| {
                let mut s = ShellView::new(PageId::Overview, ThemeMode::Light, false);
                s.reduce_motion = true;
                s.live = Some(live);
                s
            });
            let cx: &mut VisualTestContext = cx;
            cx.update(|_, cx| crate::ui::motion::sync_reduce_motion(true, cx));
            draw(cx);

            // 1. TopBar workspace pill is always visible; clicking opens the 280px Workspace Popover.
            let pill_bounds = cx
                .debug_bounds("topbar-workspace-pill")
                .expect("always-visible topbar workspace pill");
            assert!(cx.debug_bounds("remote-workspace-banner").is_none());
            cx.simulate_click(pill_bounds.center(), gpui_kit::Modifiers::none());
            draw(cx);
            assert!(
                cx.debug_bounds("workspace-popover-card").is_some(),
                "clicking topbar workspace pill must mount workspace popover"
            );
            assert!(cx.debug_bounds("workspace-item-local").is_some());
            assert!(cx.debug_bounds("workspace-item-home-nas").is_some());

            // 2. Clicking `+ 连接远程服务器…` opens the 480px Remote Pairing Sheet.
            let open_btn = cx
                .debug_bounds("workspace-open-remote-sheet")
                .expect("open remote sheet row");
            cx.simulate_click(open_btn.center(), gpui_kit::Modifiers::none());
            draw(cx);
            assert!(
                cx.debug_bounds("remote-pairing-sheet-card").is_some(),
                "RemotePairingSheetView must mount when opened"
            );

            // Drain any RefreshWorkspaceServers command before testing pairing URI ingestion.
            while rx.try_recv().is_ok() {}

            // 3. Pasting a `zenpie://connect?...` URI scrubs raw secrets out of hero plaintext,
            //    populates the masked admin_key input, and dispatches ProbeRemoteServer!
            let sample_uri = "zenpie://connect?url=http%3A%2F%2F192.168.1.88%3A3626&key=zp_adm_Secret9876&api_key=zp_sk_Call5432&name=StudioBox";
            view.update(cx, |this, cx| {
                this.open_remote_pairing_sheet(Some(sample_uri.to_string()), cx);
            });
            draw(cx);

            view.read_with(cx, |this, cx| {
                let sheet = this
                    .remote_sheet
                    .borrow()
                    .clone()
                    .expect("retained remote_sheet entity");
                let sheet_ref = sheet.read(cx);
                assert_eq!(sheet_ref.hero_value(cx), "http://192.168.1.88:3626");
                assert!(!sheet_ref.hero_value(cx).contains("zp_adm_Secret9876"));
                assert!(!sheet_ref.hero_value(cx).contains("zp_sk_Call5432"));
                assert_eq!(sheet_ref.admin_key_value(cx), "zp_adm_Secret9876");
                assert!(sheet_ref.extracted_mask().is_some());
            });

            let probed = rx.try_recv().expect("expected ProbeRemoteServer command");
            assert!(
                matches!(
                    probed,
                    Command::ProbeRemoteServer {
                        ref admin_url,
                        ref admin_key
                    } if admin_url == "http://192.168.1.88:3626" && admin_key == "zp_adm_Secret9876"
                ),
                "unexpected command after URI paste: {probed:?}"
            );

            // Clicking `保存并连接` dispatches `Command::ConnectRemoteServer`.
            let submit_bounds = cx
                .debug_bounds("remote-sheet-submit-btn")
                .expect("submit button bounds");
            cx.simulate_click(submit_bounds.center(), gpui_kit::Modifiers::none());
            draw(cx);
            let connected_cmd = rx.try_recv().expect("expected ConnectRemoteServer command");
            assert!(
                matches!(
                    connected_cmd,
                    Command::ConnectRemoteServer(ref req)
                        if req.admin_url == "http://192.168.1.88:3626" && req.name == "StudioBox"
                ),
                "unexpected connect command: {connected_cmd:?}"
            );

            // Close sheet -> verify entity unmounts completely (`0%` idle memory/GPU).
            view.update(cx, |this, cx| {
                this.close_remote_pairing_sheet(cx);
            });
            draw(cx);
            assert!(
                view.read_with(cx, |s, _| s.remote_sheet.borrow().is_none()),
                "RemotePairingSheetView must unmount completely when closed"
            );

            // 4. Switching workspace to Remote renders the 28px remote sub-banner + `切回本机`.
            view.update(cx, |this, cx| {
                if let Some(live) = &mut this.live {
                    live.active_workspace = WorkspaceTarget::Remote("home-nas".into());
                }
                cx.notify();
            });
            draw(cx);
            let banner = cx
                .debug_bounds("remote-workspace-banner")
                .expect("28px remote workspace banner");
            assert_eq!(banner.size.height, px(size::REMOTE_BANNER_H));
            let back_btn = cx
                .debug_bounds("remote-banner-back-local")
                .expect("back to local button");
            while rx.try_recv().is_ok() {}
            cx.simulate_click(back_btn.center(), gpui_kit::Modifiers::none());
            draw(cx);
            assert!(matches!(
                rx.try_recv(),
                Ok(Command::SelectWorkspaceScope(WorkspaceTarget::Local))
            ));

            // 5. `Ctrl+K` Command Palette auto-recognizes pasted `zenpie://connect` URI!
            view.update(cx, |this, cx| {
                this.palette_open = true;
                this.palette_query = sample_uri.to_string();
                let items = this.effective_palette_items();
                assert_eq!(items.len(), 1);
                assert!(items[0].title.contains("StudioBox"));
                assert!(!items[0].subtitle.contains("zp_adm_Secret9876"));
                cx.notify();
            });
            draw(cx);
        },
        None,
    );
}

#[core::prelude::v1::test]
fn visual_floating_toast_bubble_renders_and_auto_dismisses_after_3s() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let exec = Arc::new(dispatcher.clone());
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut cx;
            cx.update(gpui_kit::component::init);

            let (mut live, _rx) = LiveMatrix::new_for_test();
            live.status = Status::Ok;
            live.message = Some("分配已保存".into());

            let (view, cx) = cx.add_window_view(|_, _| {
                let mut shell = ShellView::new(PageId::Overview, ThemeMode::Light, false);
                shell.reduce_motion = true;
                shell.live = Some(live);
                shell
            });
            let cx: &mut VisualTestContext = cx;
            draw(cx);

            let bubble = cx
                .debug_bounds("shell-toast-bubble")
                .expect("floating toast bubble must render when live.message is Some");
            assert!(
                bubble.origin.y >= px(size::TOPBAR_H),
                "toast bubble ({bubble:?}) must sit below the {}px top bar",
                size::TOPBAR_H
            );

            // Still visible before 3s elapses
            cx.background_executor
                .advance_clock(TOAST_AUTO_DISMISS - Duration::from_secs(1));
            draw(cx);
            assert!(cx.debug_bounds("shell-toast-bubble").is_some());

            // Auto-dismisses after 3s
            cx.background_executor.advance_clock(Duration::from_secs(2));
            draw(cx);
            assert!(cx.debug_bounds("shell-toast-bubble").is_none());
            assert_eq!(
                view.read_with(cx, |s, _| s.live.as_ref().and_then(|l| l.message.clone())),
                None
            );

            // Re-trigger and dismiss manually via close button
            view.update(cx, |s, cx| {
                if let Some(live) = &mut s.live {
                    live.status = Status::Error;
                    live.message = Some("发生测试错误".into());
                }
                cx.notify();
            });
            draw(cx);
            let close_btn = cx
                .debug_bounds("shell-toast-close")
                .expect("toast close button bounds");
            cx.simulate_click(close_btn.center(), gpui_kit::Modifiers::none());
            draw(cx);
            assert!(cx.debug_bounds("shell-toast-bubble").is_none());
            assert_eq!(
                view.read_with(cx, |s, _| s.live.as_ref().and_then(|l| l.message.clone())),
                None
            );

            drop(exec);
        },
        None,
    );
}
