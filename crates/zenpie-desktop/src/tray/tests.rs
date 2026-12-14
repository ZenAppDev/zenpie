use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use zenpie_agent::LocalHost;
use zenpie_api::RequestTrace;
use zenpie_x::dirs::Dirs;

use crate::plugins::BatchUpdateOutcome;

use super::snapshot::build_agent_items;
use super::worker::{SyncCommand, SyncWorker};
use super::*;

#[test]
fn clamps_popover_above_windows_bottom_taskbar_with_6px_gap() {
    let work = RectF::new(0.0, 0.0, 1920.0, 1032.0);
    // Tray icon sits on bottom taskbar at y=1032..1080 near right edge x=1820..1852
    let anchor = TrayAnchor {
        anchor_rect: RectF::new(1820.0, 1032.0, 32.0, 48.0),
        work_area: work,
        edge: infer_anchor_edge(RectF::new(1820.0, 1032.0, 32.0, 48.0), work, false),
        scale_factor: 1.0,
        display_id_raw: None,
    };
    assert_eq!(anchor.edge, PopoverAnchorEdge::Bottom);
    assert_eq!(
        open_button_placement(anchor.edge),
        OpenButtonPlacement::Footer
    );

    let placed = compute_popover_placement(&anchor, 420.0);
    assert_eq!(placed.bounds.width, POPOVER_WIDTH);
    assert_eq!(placed.bounds.height, 420.0);
    // Clamped away from right edge with POPOVER_SCREEN_MARGIN when icon is near screen edge
    assert_eq!(placed.bounds.right(), work.right() - POPOVER_SCREEN_MARGIN);
    // Sits exactly 6px above bottom work area
    assert_eq!(placed.bounds.bottom(), work.bottom() - POPOVER_EDGE_GAP);
    assert!(placed.bounds.x >= work.x);
    assert!(placed.bounds.y >= work.y);
}

#[test]
fn left_aligns_popover_and_quick_menu_directly_above_tray_icon() {
    let work = RectF::new(0.0, 0.0, 1920.0, 1032.0);
    // Tray icon has enough horizontal room to its right for left-alignment without clipping.
    let icon = RectF::new(1280.0, 1036.0, 32.0, 40.0);
    let anchor = TrayAnchor {
        anchor_rect: icon,
        work_area: work,
        edge: infer_anchor_edge(icon, work, false),
        scale_factor: 1.0,
        display_id_raw: None,
    };
    assert_eq!(anchor.edge, PopoverAnchorEdge::Bottom);

    let popover = compute_popover_placement(&anchor, 320.0);
    assert_eq!(popover.bounds.x, icon.x);
    assert_eq!(popover.bounds.width, POPOVER_WIDTH);
    assert_eq!(popover.bounds.height, 320.0);
    assert_eq!(popover.bounds.bottom(), work.bottom() - POPOVER_EDGE_GAP);

    let qmenu = compute_quick_menu_placement(&anchor, 252.0);
    assert_eq!(qmenu.bounds.x, icon.x);
    assert_eq!(qmenu.bounds.width, QUICK_MENU_WIDTH);
    assert_eq!(qmenu.bounds.height, 252.0);
    assert_eq!(qmenu.bounds.bottom(), work.bottom() - POPOVER_EDGE_GAP);

    // Icon inside Windows 11 overflow flyout above the taskbar: docks stably 6px above the
    // taskbar work-area bottom so the popup never floats mid-screen after the flyout closes.
    let overflow_icon = RectF::new(1360.0, 940.0, 32.0, 32.0);
    let overflow_anchor = TrayAnchor {
        anchor_rect: overflow_icon,
        work_area: work,
        edge: infer_anchor_edge(overflow_icon, work, false),
        scale_factor: 1.0,
        display_id_raw: None,
    };
    let overflow_placed = compute_popover_placement(&overflow_anchor, 300.0);
    assert_eq!(overflow_placed.bounds.x, overflow_icon.x);
    assert_eq!(
        overflow_placed.bounds.bottom(),
        work.bottom() - POPOVER_EDGE_GAP
    );
}

#[test]
fn hidpi_physical_logical_roundtrip_and_clamping() {
    for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
        let phys_work = (0.0, 0.0, 2560.0, 1368.0);
        let phys_icon = (1500.0, 1374.0, 48.0, 48.0);
        let work = physical_rect_to_logical(phys_work, scale);
        let icon = physical_rect_to_logical(phys_icon, scale);
        let anchor = TrayAnchor {
            anchor_rect: icon,
            work_area: work,
            edge: infer_anchor_edge(icon, work, false),
            scale_factor: scale,
            display_id_raw: None,
        };
        let placed = compute_popover_placement(&anchor, 300.0);
        let (px_x, px_y, px_w, px_h) = logical_rect_to_physical(placed.bounds, scale);
        assert!(px_x >= 0);
        assert!(px_y >= 0);
        assert!(px_x + px_w <= 2560, "scale {scale} overflowed right edge");
        assert!(px_y + px_h <= 1368, "scale {scale} overlapped taskbar");
        if icon.x + POPOVER_WIDTH <= work.right() - POPOVER_SCREEN_MARGIN {
            assert!(
                (px_x - 1500).abs() <= 1,
                "scale {scale}: expected left edge near 1500, got {px_x}"
            );
        }
    }

    // Invalid scales safely fall back to 1.0.
    assert_eq!(normalize_scale_factor(0.0), 1.0);
    assert_eq!(normalize_scale_factor(-2.0), 1.0);
    assert_eq!(normalize_scale_factor(f32::NAN), 1.0);
    assert_eq!(normalize_scale_factor(1.5), 1.5);
}

#[test]
fn reconciles_valid_and_stale_tray_icon_rects_with_cursor() {
    // Authentic tray icon rect near click cursor is preserved verbatim.
    let valid = reconcile_tray_icon_rect(
        Some((1800.0, 1040.0, 36.0, 36.0)),
        Some((1818.0, 1058.0)),
        1.5,
    );
    assert_eq!(valid, Some((1800.0, 1040.0, 36.0, 36.0)));

    // Corrupt/stale (0, 0) rect far from cursor falls back to cursor-centered logical 24x24.
    let stale = reconcile_tray_icon_rect(Some((0.0, 0.0, 32.0, 32.0)), Some((1800.0, 1050.0)), 1.5);
    assert_eq!(stale, Some((1782.0, 1032.0, 36.0, 36.0)));

    // Missing icon rect falls back to cursor.
    let cursor_only = reconcile_tray_icon_rect(None, Some((1000.0, 900.0)), 1.0);
    assert_eq!(cursor_only, Some((988.0, 888.0, 24.0, 24.0)));
}

#[test]
fn clamps_popover_below_macos_top_menubar_with_6px_gap() {
    let work = RectF::new(0.0, 25.0, 1512.0, 957.0);
    // Tray icon sits inside top menubar at y=0..25 near right edge x=1320..1348
    let anchor_rect = RectF::new(1320.0, 0.0, 28.0, 25.0);
    let edge = infer_anchor_edge(anchor_rect, work, true);
    assert_eq!(edge, PopoverAnchorEdge::Top);
    assert_eq!(open_button_placement(edge), OpenButtonPlacement::Header);

    let anchor = TrayAnchor {
        anchor_rect,
        work_area: work,
        edge,
        scale_factor: 2.0,
        display_id_raw: None,
    };
    let placed = compute_popover_placement(&anchor, 440.0);
    assert_eq!(placed.bounds.width, POPOVER_WIDTH);
    assert_eq!(placed.bounds.height, 440.0);
    assert_eq!(placed.bounds.y, work.y + POPOVER_EDGE_GAP);
    assert!(placed.bounds.right() <= work.right() - POPOVER_SCREEN_MARGIN + 0.01);
    assert!(placed.bounds.x >= work.x + POPOVER_SCREEN_MARGIN - 0.01);
}

#[test]
fn clamps_popover_safely_on_narrow_and_negative_multi_monitor_edges() {
    // Left secondary monitor at negative x coordinates with narrow width & short height
    let work = RectF::new(-400.0, 0.0, 380.0, 360.0);
    let anchor = TrayAnchor {
        anchor_rect: RectF::new(-395.0, 360.0, 24.0, 40.0),
        work_area: work,
        edge: PopoverAnchorEdge::Bottom,
        scale_factor: 1.5,
        display_id_raw: Some(42),
    };
    let placed = compute_popover_placement(&anchor, 520.0);
    assert!(placed.bounds.width <= work.width);
    assert!(placed.bounds.height <= work.height);
    assert!(placed.bounds.x >= work.x);
    assert!(placed.bounds.right() <= work.right() + 0.01);
    assert!(placed.bounds.y >= work.y);
    assert!(placed.bounds.bottom() <= work.bottom() + 0.01);
}

#[test]
fn reopen_restores_main_for_dock_but_not_adjacent_tray_click() {
    assert!(should_show_main_on_reopen(None));
    assert!(!should_show_main_on_reopen(Some(Duration::ZERO)));
    assert!(!should_show_main_on_reopen(Some(
        TRAY_CLICK_REOPEN_SUPPRESSION - Duration::from_millis(1)
    )));
    assert!(should_show_main_on_reopen(Some(
        TRAY_CLICK_REOPEN_SUPPRESSION
    )));
}

#[test]
fn close_to_tray_vs_explicit_quit_decision_matrix() {
    // Windows/macOS normal close with close_to_tray=true -> hide to tray
    assert_eq!(
        decide_window_close(CloseDecisionInput {
            supports_tray: true,
            close_to_tray_pref: true,
            explicit_quit: false,
            demo_mode: false,
            has_exit_after: false,
        }),
        CloseAction::HideToTray
    );
    // Explicit Quit -> always allow close
    assert_eq!(
        decide_window_close(CloseDecisionInput {
            supports_tray: true,
            close_to_tray_pref: true,
            explicit_quit: true,
            demo_mode: false,
            has_exit_after: false,
        }),
        CloseAction::AllowClose
    );
    // User disabled close_to_tray in Settings -> allow close
    assert_eq!(
        decide_window_close(CloseDecisionInput {
            supports_tray: true,
            close_to_tray_pref: false,
            explicit_quit: false,
            demo_mode: false,
            has_exit_after: false,
        }),
        CloseAction::AllowClose
    );
    // Linux (no tray) -> PRODUCT.md mandates direct close-to-exit
    assert_eq!(
        decide_window_close(CloseDecisionInput {
            supports_tray: false,
            close_to_tray_pref: true,
            explicit_quit: false,
            demo_mode: false,
            has_exit_after: false,
        }),
        CloseAction::AllowClose
    );
    // --demo or --exit-after-ms smoke tests -> always allow close
    assert_eq!(
        decide_window_close(CloseDecisionInput {
            supports_tray: true,
            close_to_tray_pref: true,
            explicit_quit: false,
            demo_mode: true,
            has_exit_after: false,
        }),
        CloseAction::AllowClose
    );
    assert_eq!(
        decide_window_close(CloseDecisionInput {
            supports_tray: true,
            close_to_tray_pref: true,
            explicit_quit: false,
            demo_mode: false,
            has_exit_after: true,
        }),
        CloseAction::AllowClose
    );
}

#[test]
fn quick_menu_uses_everyday_chinese_and_separator_above_dual_quit() {
    let mut summary = TrayStatusSummary {
        gateway_running: true,
        gateway_addr: "127.0.0.1:3625".into(),
        update_version: Some("0.5.0".into()),
        ..TrayStatusSummary::default()
    };
    let menu = TrayMenuModel::from_summary(&summary, false, false);
    assert_eq!(menu.items.len(), 7);
    assert_eq!(
        menu.items[0],
        TrayMenuItem::Action {
            id: MENU_ID_OPEN,
            label: "打开 ZenPie 主窗口".into(),
            enabled: true,
        }
    );
    assert_eq!(
        menu.items[1],
        TrayMenuItem::Action {
            id: MENU_ID_GATEWAY,
            label: "服务运行中".into(),
            enabled: true,
        }
    );
    assert_eq!(
        menu.items[2],
        TrayMenuItem::Action {
            id: MENU_ID_COPY_ADDR,
            label: "复制服务地址".into(),
            enabled: true,
        }
    );
    assert_eq!(
        menu.items[3],
        TrayMenuItem::Action {
            id: MENU_ID_UPDATE,
            label: "有新版本 v0.5.0".into(),
            enabled: true,
        }
    );
    assert_eq!(menu.items[4], TrayMenuItem::Separator);
    assert_eq!(
        menu.items[5],
        TrayMenuItem::Action {
            id: MENU_ID_QUIT_UI,
            label: "仅退出界面（保持本地服务运行）".into(),
            enabled: true,
        }
    );
    assert_eq!(
        menu.items[6],
        TrayMenuItem::Action {
            id: MENU_ID_QUIT_ALL,
            label: "全部退出（含本地服务）".into(),
            enabled: true,
        }
    );

    // Quick menu placement clamps cleanly to 248px width 6px from bottom taskbar
    let work = RectF::new(0.0, 0.0, 1920.0, 1032.0);
    let anchor = TrayAnchor {
        anchor_rect: RectF::new(1820.0, 1032.0, 32.0, 48.0),
        work_area: work,
        edge: PopoverAnchorEdge::Bottom,
        scale_factor: 1.0,
        display_id_raw: None,
    };
    let placed = compute_quick_menu_placement(&anchor, 286.0);
    assert_eq!(placed.bounds.width, QUICK_MENU_WIDTH);
    assert_eq!(placed.bounds.bottom(), work.bottom() - POPOVER_EDGE_GAP);
    assert!(placed.bounds.right() <= work.right() - POPOVER_SCREEN_MARGIN + 0.01);

    // Stopped gateway + no update available
    summary.gateway_running = false;
    summary.update_version = None;
    let stopped_menu = TrayMenuModel::from_summary(&summary, false, false);
    assert_eq!(
        stopped_menu.items[1],
        TrayMenuItem::Action {
            id: MENU_ID_GATEWAY,
            label: "服务已暂停（点击启动）".into(),
            enabled: true,
        }
    );
    // Hover tooltip & menu labels never display raw `:3625` port clutter.
    let running_tip = tray_tooltip(&TrayStatusSummary {
        gateway_running: true,
        gateway_addr: "127.0.0.1:3625".into(),
        ..TrayStatusSummary::default()
    });
    assert_eq!(running_tip, "ZenPie · 运行中");
    assert!(!running_tip.contains("3625"));
    let stopped_tip = tray_tooltip(&summary);
    assert_eq!(stopped_tip, "ZenPie · 已暂停");
    assert_eq!(
        stopped_menu.items[3],
        TrayMenuItem::Action {
            id: MENU_ID_UPDATE,
            label: "检查更新".into(),
            enabled: true,
        }
    );
}

#[test]
fn quit_scope_decides_whether_local_daemon_stops() {
    assert!(!QuitScope::UiOnly.should_stop_daemon(true));
    assert!(!QuitScope::UiOnly.should_stop_daemon(false));
    assert!(QuitScope::All.should_stop_daemon(true));
    assert!(QuitScope::All.should_stop_daemon(false));
    assert!(QuitScope::OwnedOnly.should_stop_daemon(true));
    assert!(!QuitScope::OwnedOnly.should_stop_daemon(false));
}

#[test]
fn aggregates_today_usage_excluding_yesterday_and_forwarded_hops() {
    let now_ms = 1_750_000_000_000u64;
    let day_start =
        zenpie_x::local_time::local_day_start_unix_secs(now_ms / 1_000).saturating_mul(1_000);
    let traces = vec![
        RequestTrace {
            request_id: "r1".into(),
            instance_id: "local".into(),
            started_at_ms: day_start + 1_000,
            kind: "inference".into(),
            status: 200,
            total_ms: 400,
            input_tokens: Some(1000),
            output_tokens: Some(250),
            ..RequestTrace::default()
        },
        RequestTrace {
            request_id: "r2".into(),
            instance_id: "local".into(),
            started_at_ms: day_start + 2_000,
            kind: "inference".into(),
            status: 200,
            total_ms: 600,
            input_tokens: Some(500),
            output_tokens: Some(250),
            ..RequestTrace::default()
        },
        // Yesterday trace -> excluded
        RequestTrace {
            request_id: "old".into(),
            instance_id: "local".into(),
            started_at_ms: day_start.saturating_sub(5_000),
            kind: "inference".into(),
            status: 200,
            total_ms: 999,
            input_tokens: Some(9999),
            output_tokens: Some(9999),
            ..RequestTrace::default()
        },
        // Forwarded hop -> excluded to avoid double counting
        RequestTrace {
            request_id: "via".into(),
            instance_id: "remote".into(),
            started_at_ms: day_start + 3_000,
            kind: "inference".into(),
            via: vec!["local".into()],
            status: 200,
            total_ms: 200,
            input_tokens: Some(500),
            output_tokens: Some(100),
            ..RequestTrace::default()
        },
    ];

    let (reqs, tokens, avg_ms) = aggregate_today_usage(&traces, now_ms);
    assert_eq!(reqs, 2);
    assert_eq!(tokens, 2000);
    assert_eq!(avg_ms, Some(500));
}

#[test]
fn strips_win32_caption_frame_bits_and_enables_ws_popup() {
    // Observed Win32 GWL_STYLE for tray popup (`WS_VISIBLE | WS_CLIPSIBLINGS | WS_CAPTION`).
    const WS_VISIBLE: u32 = 0x1000_0000;
    const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
    let initial = WS_VISIBLE | WS_CLIPSIBLINGS | WIN32_WS_CAPTION | WIN32_WS_THICKFRAME;
    let stripped = strip_popup_frame_style(initial);
    assert_ne!(stripped & WIN32_WS_POPUP, 0);
    assert_ne!(stripped & WS_VISIBLE, 0);
    assert_ne!(stripped & WS_CLIPSIBLINGS, 0);
    assert_eq!(stripped & WIN32_WS_CAPTION, 0);
    assert_eq!(stripped & WIN32_WS_BORDER, 0);
    assert_eq!(stripped & WIN32_WS_DLGFRAME, 0);
    assert_eq!(stripped & WIN32_WS_THICKFRAME, 0);
    // Idempotent on second application.
    assert_eq!(strip_popup_frame_style(stripped), stripped);
}

#[test]
fn identifies_popup_ex_style_and_validates_client_screen_rect() {
    const WS_EX_APPWINDOW: u32 = 0x0004_0000;
    const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
    assert!(is_popup_ex_style(
        WIN32_WS_EX_TOOLWINDOW | WIN32_WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP
    ));
    assert!(!is_popup_ex_style(
        WS_EX_APPWINDOW | WS_EX_NOREDIRECTIONBITMAP
    ));
    assert!(!is_popup_ex_style(WIN32_WS_EX_TOOLWINDOW));
    assert!(!is_popup_ex_style(WIN32_WS_EX_TOPMOST));

    assert_eq!(
        popup_client_screen_rect((-320, 480), (660, 636)),
        Some((-320, 480, 660, 636))
    );
    assert_eq!(popup_client_screen_rect((100, 100), (0, 400)), None);
    assert_eq!(popup_client_screen_rect((100, 100), (400, -1)), None);

    let ex_with_noact = WIN32_WS_EX_TOOLWINDOW | WIN32_WS_EX_TOPMOST | WIN32_WS_EX_NOACTIVATE;
    let ex_clean = strip_popup_noactivate_ex_style(ex_with_noact);
    assert_eq!(ex_clean & WIN32_WS_EX_NOACTIVATE, 0);
    assert!(is_popup_ex_style(ex_clean));

    assert!(is_popup_window_class("Window Class"));
    assert!(is_popup_window_class("winit_window"));
    assert!(!is_popup_window_class("Shell_TrayWnd"));

    assert!(point_in_physical_rect((100, 200), (100, 200, 440, 320)));
    assert!(point_in_physical_rect((539, 519), (100, 200, 440, 320)));
    assert!(!point_in_physical_rect((540, 200), (100, 200, 440, 320)));
    assert!(!point_in_physical_rect((99, 200), (100, 200, 440, 320)));
}

#[test]
fn dismiss_tracker_handles_foreground_loss_and_outside_click_transitions() {
    let popup_rect = Some((1000, 600, 440, 340));
    let popup_hwnd = 0x1111;
    let other_hwnd = 0x2222;
    let third_hwnd = 0x3333;

    // Case 1: Popup cleanly takes foreground; inside clicks stay open, losing focus dismisses.
    let mut t1 = PopupDismissTracker::new();
    assert_eq!(
        t1.evaluate(
            Duration::ZERO,
            PopupFocusSample {
                foreground_hwnd: popup_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((1100, 960)),
                any_mouse_down: false,
            }
        ),
        PopupDismissDecision::KeepOpen
    );
    assert!(t1.ever_foreground());
    // Click INSIDE the popup keeps it open.
    assert_eq!(
        t1.evaluate(
            POPUP_OUTSIDE_CLICK_GRACE + Duration::from_millis(20),
            PopupFocusSample {
                foreground_hwnd: popup_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((1200, 750)),
                any_mouse_down: true,
            }
        ),
        PopupDismissDecision::KeepOpen
    );
    // Another window takes foreground -> immediate dismissal.
    assert_eq!(
        t1.evaluate(
            POPUP_OUTSIDE_CLICK_GRACE + Duration::from_millis(60),
            PopupFocusSample {
                foreground_hwnd: other_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((200, 200)),
                any_mouse_down: false,
            }
        ),
        PopupDismissDecision::DismissForegroundLost
    );

    // Case 2: Windows foreground lock prevented initial activation (`ever_foreground == false`).
    // During grace, transient focus mismatch is ignored; once grace elapses, ANY time the popup
    // is not the foreground window (even if foreground stayed on `other_hwnd`), it MUST dismiss!
    let mut t2 = PopupDismissTracker::new();
    assert_eq!(
        t2.evaluate(
            Duration::ZERO,
            PopupFocusSample {
                foreground_hwnd: other_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((1100, 960)),
                any_mouse_down: true,
            }
        ),
        PopupDismissDecision::KeepOpen
    );
    assert!(!t2.ever_foreground());
    // Still inside grace window -> KeepOpen.
    assert_eq!(
        t2.evaluate(
            Duration::from_millis(50),
            PopupFocusSample {
                foreground_hwnd: other_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((1100, 960)),
                any_mouse_down: false,
            }
        ),
        PopupDismissDecision::KeepOpen
    );
    // Once grace elapses and popup still is not foreground -> unconditional DismissForegroundLost!
    assert_eq!(
        t2.evaluate(
            POPUP_OUTSIDE_CLICK_GRACE + Duration::from_millis(10),
            PopupFocusSample {
                foreground_hwnd: other_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((1100, 960)),
                any_mouse_down: false,
            }
        ),
        PopupDismissDecision::DismissForegroundLost
    );

    // Case 3: Popup is still foreground (e.g., non-activating click on desktop margin or popup_hwnd==0):
    // held button at open is ignored until released, then a fresh click outside dismisses!
    let mut t3 = PopupDismissTracker::new();
    assert_eq!(
        t3.evaluate(
            Duration::ZERO,
            PopupFocusSample {
                foreground_hwnd: popup_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((1100, 960)),
                any_mouse_down: true,
            }
        ),
        PopupDismissDecision::KeepOpen
    );
    // Still holding initial mouse button -> KeepOpen.
    assert_eq!(
        t3.evaluate(
            POPUP_OUTSIDE_CLICK_GRACE + Duration::from_millis(10),
            PopupFocusSample {
                foreground_hwnd: popup_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((500, 500)),
                any_mouse_down: true,
            }
        ),
        PopupDismissDecision::KeepOpen
    );
    // Button released -> armed for fresh outside click.
    assert_eq!(
        t3.evaluate(
            POPUP_OUTSIDE_CLICK_GRACE + Duration::from_millis(40),
            PopupFocusSample {
                foreground_hwnd: popup_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((500, 500)),
                any_mouse_down: false,
            }
        ),
        PopupDismissDecision::KeepOpen
    );
    // Fresh click outside popup rect while still foreground -> DismissOutsideClick!
    assert_eq!(
        t3.evaluate(
            POPUP_OUTSIDE_CLICK_GRACE + Duration::from_millis(80),
            PopupFocusSample {
                foreground_hwnd: popup_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((500, 500)),
                any_mouse_down: true,
            }
        ),
        PopupDismissDecision::DismissOutsideClick
    );

    // Case 4: Switching to a third window via Alt+Tab during grace is ignored, then dismisses after grace.
    let mut t4 = PopupDismissTracker::new();
    assert_eq!(
        t4.evaluate(
            Duration::ZERO,
            PopupFocusSample {
                foreground_hwnd: other_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((1100, 960)),
                any_mouse_down: false,
            }
        ),
        PopupDismissDecision::KeepOpen
    );
    assert_eq!(
        t4.evaluate(
            Duration::from_millis(50),
            PopupFocusSample {
                foreground_hwnd: third_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((1100, 960)),
                any_mouse_down: false,
            }
        ),
        PopupDismissDecision::KeepOpen
    );
    assert_eq!(
        t4.evaluate(
            POPUP_OUTSIDE_CLICK_GRACE + Duration::from_millis(10),
            PopupFocusSample {
                foreground_hwnd: third_hwnd,
                popup_hwnd,
                popup_rect,
                cursor_pos: Some((1100, 960)),
                any_mouse_down: false,
            }
        ),
        PopupDismissDecision::DismissForegroundLost
    );
}

#[test]
fn tray_update_phase_labels_busy_guard_and_plugin_notices() {
    let mut summary = TrayStatusSummary::default();
    assert!(!TrayUpdatePhase::Idle.is_busy());
    assert!(TrayUpdatePhase::Checking.is_busy());
    assert!(
        TrayUpdatePhase::Downloading {
            version: "0.5.0".into()
        }
        .is_busy()
    );
    assert!(
        TrayUpdatePhase::Applying {
            version: "0.5.0".into()
        }
        .is_busy()
    );
    assert!(
        !TrayUpdatePhase::Ready {
            version: "0.5.0".into()
        }
        .is_busy()
    );
    assert!(!TrayUpdatePhase::Failed("timeout".into()).is_busy());

    assert_eq!(
        tray_update_phase_label(&summary, &TrayUpdatePhase::Idle),
        "检查并更新"
    );
    assert_eq!(
        tray_update_action_hint(&summary, &TrayUpdatePhase::Idle),
        "立即更新"
    );

    summary.update_version = Some("v0.5.0".into());
    assert_eq!(
        tray_update_phase_label(&summary, &TrayUpdatePhase::Idle),
        "立即更新 v0.5.0"
    );
    assert_eq!(
        tray_update_action_hint(&summary, &TrayUpdatePhase::Idle),
        "直接更新"
    );
    assert_eq!(
        tray_update_phase_label(
            &summary,
            &TrayUpdatePhase::Downloading {
                version: "0.5.0".into()
            }
        ),
        "正在下载 v0.5.0…"
    );
    assert_eq!(
        tray_update_phase_label(
            &summary,
            &TrayUpdatePhase::Applying {
                version: "0.5.0".into()
            }
        ),
        "正在重启更新 v0.5.0…"
    );
    assert_eq!(
        tray_update_phase_label(
            &summary,
            &TrayUpdatePhase::Ready {
                version: "0.5.0".into()
            }
        ),
        "立即重启更新 v0.5.0"
    );
    assert_eq!(
        tray_update_phase_label(&summary, &TrayUpdatePhase::Failed("net".into())),
        "重试更新 v0.5.0"
    );

    let all_fresh = BatchUpdateOutcome {
        applied: Vec::new(),
        needs_individual_review: Vec::new(),
        failed: Vec::new(),
    };
    assert_eq!(
        format_tray_plugin_update_notice(&all_fresh),
        "应用与插件均已是最新版本"
    );
    let one_applied = BatchUpdateOutcome {
        applied: vec![zenpie_api::ApplyUpdateResult {
            applied: true,
            id: Some("provider-zenmux".into()),
            version: Some("1.0.3".into()),
            rolled_back: None,
            reason: None,
        }],
        needs_individual_review: Vec::new(),
        failed: Vec::new(),
    };
    assert_eq!(
        format_tray_plugin_update_notice(&one_applied),
        "应用已是最新；已自动更新 1 个常规插件"
    );
}

#[tokio::test]
async fn tray_update_now_ignores_reentrant_clicks_while_busy() {
    let tmp = tempfile::tempdir().expect("tmp");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("dirs");
    let store = TrayStore::new(TraySnapshot {
        checking_updates: true,
        update_phase: TrayUpdatePhase::Downloading {
            version: "0.5.0".into(),
        },
        ..TraySnapshot::default()
    });
    let changed = Arc::new(AtomicU64::new(0));
    let changed_c = Arc::clone(&changed);
    let mut worker = SyncWorker::new(
        store.clone(),
        dirs,
        true,
        false,
        Arc::new(move || {
            changed_c.fetch_add(1, Ordering::SeqCst);
        }),
        None,
    );
    let should_exit = worker.handle_command(SyncCommand::UpdateNow).await;
    assert!(!should_exit);
    assert_eq!(
        changed.load(Ordering::SeqCst),
        0,
        "re-entrant UpdateNow while Downloading must be a strict no-op"
    );
    assert_eq!(
        store.snapshot().update_phase,
        TrayUpdatePhase::Downloading {
            version: "0.5.0".into()
        }
    );
}

#[test]
fn tray_context_cap_formatting_and_presets_match_desktop_ui() {
    assert_eq!(format_tray_context_cap(131_072), "128K");
    assert_eq!(format_tray_context_cap(200_000), "200K");
    assert_eq!(format_tray_context_cap(262_144), "256K");
    assert_eq!(format_tray_context_cap(524_288), "512K");
    assert_eq!(format_tray_context_cap(1_048_576), "1M");
    let labels: Vec<&str> = TRAY_CONTEXT_PRESETS.iter().map(|(l, _)| *l).collect();
    assert_eq!(labels, vec!["128K", "200K", "256K", "512K", "1M"]);
}

#[tokio::test]
async fn build_agent_items_filters_to_active_detected_tools_and_real_sync_state() {
    let tmp = tempfile::tempdir().expect("tmp");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("dirs");

    let present_bin = if cfg!(windows) { "cmd" } else { "sh" };
    let manifest = |id: &str, name: &str, module: &str, binary: &str| {
        format!(
            r#"
schema_version = 1
id = "{id}"
name = "{name}"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "test agent"

[[modules]]
slot = "agent"
name = "{module}"
cardinality = "multi"

[capabilities]
probe_binaries = ["{binary}"]
"#
        )
    };

    for (id, name, module, binary) in [
        ("agent-present", "Present Tool", "present", present_bin),
        (
            "agent-missing",
            "Missing Tool",
            "missing",
            "zenpie-definitely-missing-cli-9999",
        ),
        ("agent-disabled", "Disabled Tool", "disabled", present_bin),
    ] {
        let pdir = dirs.plugins().join(id);
        std::fs::create_dir_all(&pdir).expect("mkdir plugin");
        std::fs::write(pdir.join("plugin.toml"), manifest(id, name, module, binary))
            .expect("write manifest");
    }

    let host = LocalHost::open_for_current_user_dirs(dirs.clone()).expect("open host");
    host.refresh().await.expect("refresh");
    for id in ["agent-present", "agent-missing", "agent-disabled"] {
        let sha = host
            .plugins()
            .into_iter()
            .find(|p| p.id == id)
            .and_then(|p| p.sha256)
            .expect("sha");
        host.confirm(id, &sha).await.expect("confirm");
    }
    host.set_enabled("agent-present", true)
        .await
        .expect("enable present");
    host.set_enabled("agent-missing", true)
        .await
        .expect("enable missing");
    // Keep `agent-disabled` inactive on purpose.

    // Only `agent-present` (Active && detected) appears, and `synced` is false before any sync.
    let items = build_agent_items(Some(&host), &dirs.config, None, None);
    assert_eq!(items.len(), 1, "items = {items:?}");
    assert_eq!(items[0].id, "agent-present");
    assert!(
        !items[0].synced,
        "active plugin without sync state must not report synced=true"
    );

    // Persist a real sync record and re-open LocalHost to verify `synced` becomes true.
    std::fs::write(
        dirs.agent_sync_state_path(),
        serde_json::json!({
            "schema_version": 1,
            "agents": {
                "agent-present": {
                    "last_snapshot_id": "snap-001",
                    "last_synced_at": 1700000000u64,
                    "managed_files_sha256": {},
                    "drift_detected": false
                }
            }
        })
        .to_string(),
    )
    .expect("write sync state");
    let host_synced = LocalHost::open_for_current_user_dirs(dirs.clone()).expect("reopen");
    host_synced.refresh().await.expect("refresh synced");
    let synced_items = build_agent_items(Some(&host_synced), &dirs.config, None, None);
    assert_eq!(synced_items.len(), 1);
    assert_eq!(synced_items[0].id, "agent-present");
    assert!(synced_items[0].synced);
}

#[test]
fn count_local_skills_ignores_empty_local_container_and_counts_registered_skills() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = zenpie_x::dirs::Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");

    // Empty `data/skills/local/` container must NOT be counted as 1 skill.
    let local_container = dirs.data.join("skills").join("local");
    std::fs::create_dir_all(&local_container).expect("mkdir local container");
    assert_eq!(super::snapshot::count_local_skills(&dirs, None), 0);

    // Real skill subdirectories with `SKILL.md` are counted accurately when no settings exist.
    for id in ["alpha-skill", "beta-skill"] {
        let dir = local_container.join(id);
        std::fs::create_dir_all(&dir).expect("mkdir skill");
        std::fs::write(dir.join("SKILL.md"), "# Skill").expect("write SKILL.md");
    }
    assert_eq!(super::snapshot::count_local_skills(&dirs, None), 2);

    // Authoritative `agent-settings.json` takes precedence when present (even when 0 or 2).
    std::fs::write(
        dirs.data.join("agent-settings.json"),
        serde_json::json!({
            "skills-hub": {
                "default": {
                    "skills": []
                }
            }
        })
        .to_string(),
    )
    .expect("write empty settings");
    assert_eq!(super::snapshot::count_local_skills(&dirs, None), 0);

    std::fs::write(
        dirs.data.join("agent-settings.json"),
        serde_json::json!({
            "skills-hub": {
                "default": {
                    "skills": [
                        { "id": "alpha-skill", "name": "Alpha" },
                        { "id": "beta-skill", "name": "Beta" }
                    ]
                }
            }
        })
        .to_string(),
    )
    .expect("write 2-skill settings");
    assert_eq!(super::snapshot::count_local_skills(&dirs, None), 2);
}

#[test]
fn build_recent_requests_filters_forwarded_hops_and_maps_tool_calls() {
    let traces = vec![
        RequestTrace {
            request_id: "r1".into(),
            started_at_ms: 1_700_000_000_000,
            kind: "inference".into(),
            agent: Some("agent-pi".into()),
            model: Some("claude-sonnet-4".into()),
            status: 200,
            total_ms: 1_450,
            input_tokens: Some(1_000),
            output_tokens: Some(500),
            tool_calls: vec![
                zenpie_api::TraceToolCall {
                    name: "read".into(),
                    kind: "function".into(),
                    count: 2,
                },
                zenpie_api::TraceToolCall {
                    name: "grep".into(),
                    kind: "function".into(),
                    count: 1,
                },
            ],
            ..RequestTrace::default()
        },
        RequestTrace {
            request_id: "r-hop".into(),
            via: vec!["node-a".into()],
            model: Some("ignored-hop".into()),
            status: 200,
            ..RequestTrace::default()
        },
        RequestTrace {
            request_id: "r2".into(),
            started_at_ms: 1_700_000_060_000,
            kind: "inference".into(),
            agent: Some("claude".into()),
            model: Some("gpt-5.2".into()),
            status: 502,
            total_ms: 320,
            error_summary: Some("upstream timeout".into()),
            ..RequestTrace::default()
        },
    ];

    let items = super::snapshot::build_recent_requests(&traces, 20);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].request_id, "r1");
    assert_eq!(items[0].agent_label, "Pi");
    assert_eq!(items[0].latency_label, "1.4 s");
    assert_eq!(items[0].tool_call_count, 3);
    assert!(!items[0].is_error);
    assert_eq!(items[0].tokens_label.as_deref(), Some("1.50K Token"));

    assert_eq!(items[1].request_id, "r2");
    assert_eq!(items[1].agent_label, "Claude");
    assert_eq!(items[1].latency_label, "320 ms");
    assert!(items[1].is_error);
    assert_eq!(items[1].tool_call_count, 0);

    // Dynamic registration via list-agents JSON overrides generic fallback and resolves aliases.
    crate::agent_labels::register_list_agents_json(
        &serde_json::json!([{
            "id": "tray-dyn-bot",
            "label": "Tray Dynamic Bot",
            "short_label": "TDB",
            "aliases": ["tray_dynamic_bot"]
        }]),
        Some("agent-tray-dyn-bot"),
    );
    let dyn_trace = vec![RequestTrace {
        request_id: "r3".into(),
        started_at_ms: 1_700_000_120_000,
        kind: "inference".into(),
        agent: Some("tray_dynamic_bot".into()),
        model: Some("gpt-5.2".into()),
        status: 200,
        total_ms: 95,
        ..RequestTrace::default()
    }];
    let dyn_items = super::snapshot::build_recent_requests(&dyn_trace, 10);
    assert_eq!(dyn_items.len(), 1);
    assert_eq!(dyn_items[0].agent_label, "Tray Dynamic Bot");
}

#[test]
fn quit_scope_all_and_owned_stop_daemon_without_matching_ui_only() {
    assert!(!QuitScope::UiOnly.should_stop_daemon(true));
    assert!(!QuitScope::UiOnly.should_stop_daemon(false));
    assert!(QuitScope::All.should_stop_daemon(true));
    assert!(QuitScope::All.should_stop_daemon(false));
    assert!(QuitScope::OwnedOnly.should_stop_daemon(true));
    assert!(!QuitScope::OwnedOnly.should_stop_daemon(false));
}
