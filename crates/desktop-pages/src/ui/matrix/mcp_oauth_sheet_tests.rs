use zenpie_api::{McpOAuthAuthorizeRequest, McpOAuthFinishRequest, McpServerInfo, McpServerOAuthInfo};
use crate::hub::{Request, Response};
use crate::pages::Status;
use crate::session::Command;
use crate::ui::key_sheet::PendingHubCall;
use cpui::{Bitmap, ClipboardImage, Context, Offscreen, Theme};
use zenpie_api::{McpOAuthFinishResponse, PoolKeyStatus};
use zenpie_decl::{Assignment, LoadMode, PageLayout, Targets};

use super::*;
use crate::matrix::{Capability, MatrixRow};
use crate::shell::{CapabilityPlugin, PageId};
use crate::tokens::{ThemeMode, size};
use crate::ui::ShellView;
use crate::ui::matrix::app_grid::mcp_oauth_row_status;
use crate::ui::state::LiveMatrix;

#[test]
fn oauth_status_badges_and_401_detection_classify_all_states() {
    assert!(looks_like_oauth_401(Some("srv1 initialize 返回 401")));
    assert!(looks_like_oauth_401(Some(
        "[auth-expired] mcp_oauth_401:notion:abcd"
    )));
    assert!(!looks_like_oauth_401(Some("connection timed out")));
    assert!(!looks_like_oauth_401(None));

    let pending = McpServerOAuthInfo {
        enabled: true,
        signed_in: false,
        ..Default::default()
    };
    assert_eq!(
        oauth_status_badge(&pending, 1_000),
        (Status::Warn, "OAuth 待登录")
    );
    assert_eq!(
        mcp_oauth_row_status(&pending, 1_000),
        Some((Status::Warn, "OAuth 待登录".into(), true))
    );

    let cooling = McpServerOAuthInfo {
        enabled: true,
        signed_in: true,
        retry_at: Some(1_120),
        ..Default::default()
    };
    assert_eq!(
        oauth_status_badge(&cooling, 1_000),
        (Status::Warn, "续期冷却中")
    );
    assert_eq!(
        mcp_oauth_row_status(&cooling, 1_000),
        Some((Status::Warn, "OAuth 续期冷却".into(), true))
    );

    let dead = McpServerOAuthInfo {
        enabled: true,
        signed_in: true,
        dead: true,
        ..Default::default()
    };
    assert_eq!(
        oauth_status_badge(&dead, 1_000),
        (Status::Error, "OAuth 已过期")
    );
    assert_eq!(
        mcp_oauth_row_status(&dead, 1_000),
        Some((Status::Error, "OAuth 已过期".into(), true))
    );

    let healthy = McpServerOAuthInfo {
        enabled: true,
        signed_in: true,
        has_refresh_token: true,
        expires_at: Some(4_600),
        ..Default::default()
    };
    assert_eq!(
        oauth_status_badge(&healthy, 1_000),
        (Status::Ok, "OAuth 已授权")
    );
    assert_eq!(mcp_oauth_row_status(&healthy, 1_000), None);
}

fn dump_shot_if_requested(name: &str, snap: &cpui::Snapshot) {
    let Ok(dir) = std::env::var("ZENPIE_MCP_OAUTH_SHOT_DIR") else {
        return;
    };
    let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
    for &px in &snap.pixels {
        let (r, g, b) = ((px >> 16) as u8, (px >> 8) as u8, px as u8);
        rgba.extend_from_slice(&[r, g, b, 0xFF]);
    }
    let bmp = Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
    let png = ClipboardImage::from_bitmap(&bmp)
        .expect("clipboard img")
        .into_png();
    std::fs::write(std::path::PathBuf::from(dir).join(name), png).expect("write png");
}

#[test]
fn mcp_oauth_ui_renders_offscreen_clears_state_on_error_and_auto_tests_on_success() {
    let (mut live, mut rx) = LiveMatrix::new_for_test();
    live.mcp_enabled = true;
    live.agents = vec!["agent-alpha".into()];
    let now = zenpie_x::now_unix_secs();
    let notion = McpServerInfo {
        plugin_id: "sample-mcp".into(),
        id: "notion".into(),
        label: "Notion MCP".into(),
        url: "https://mcp.notion.com/mcp".into(),
        oauth: Some(McpServerOAuthInfo {
            enabled: true,
            signed_in: true,
            pool: Some("mcp-notion-oauth".into()),
            issuer: Some("https://auth.notion.so".into()),
            scope: Some("mcp:read offline_access".into()),
            signed_in_at: Some(now.saturating_sub(300)),
            expires_at: Some(now + 2400),
            has_refresh_token: true,
            keys: vec![PoolKeyStatus {
                id: 1,
                label: "oauth".into(),
                masked: "{\"au••••\"}".into(),
                health: "healthy".into(),
                cooldown_secs: None,
                weight: 1,
                priority: 0,
            }],
            ..Default::default()
        }),
        ..Default::default()
    };
    let linear = McpServerInfo {
        plugin_id: "sample-mcp".into(),
        id: "linear".into(),
        label: "Linear MCP".into(),
        url: "https://mcp.linear.app/mcp".into(),
        oauth: Some(McpServerOAuthInfo {
            enabled: true,
            signed_in: false,
            ..Default::default()
        }),
        ..Default::default()
    };
    live.mcp_servers = vec![notion.clone(), linear.clone()];
    live.rows = vec![
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "sample-mcp".into(),
            assignment: Assignment {
                id: "notion".into(),
                label: "Notion MCP".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Dynamic,
            },
        },
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "sample-mcp".into(),
            assignment: Assignment {
                id: "linear".into(),
                label: "Linear MCP".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Dynamic,
            },
        },
    ];

    let mut shell = ShellView::new(PageId::Mcp, ThemeMode::Light, true);
    shell.capabilities.push(CapabilityPlugin {
        plugin_id: "sample-mcp".into(),
        slot: "mcp".into(),
        label: "MCPs".into(),
        layout: PageLayout::default(),
    });
    shell.live = Some(live);
    shell.matrix_search.workbench.inspected_entry_id = Some("notion".into());

    let fonts = crate::ui::build_font_set(None, None);
    let mut off =
        Offscreen::with_fonts(size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, 1.0, &fonts)
            .expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);
    dump_shot_if_requested("mcp_oauth_inspector.png", off.snapshot());

    
    let mut sheet = McpOAuthSheetState::open(linear.clone());
    sheet.pending_start = false;
    sheet.pending_host_grant = Some(PendingHostGrant::Authorize {
        plugin_id: "sample-mcp".into(),
        hosts: vec!["auth.linear.app".into()],
        stage: Some("authorization_server_metadata".into()),
        message: Some("Linear MCP 使用独立 OAuth 域名 auth.linear.app 完成授权登录。".into()),
        req: McpOAuthAuthorizeRequest {
            redirect_uri: "http://127.0.0.1:54321/callback".into(),
            ..Default::default()
        },
    });
    shell.matrix_search.workbench.oauth_sheet = Some(sheet);
    for _ in 0..4 {
        ctx.frame(&mut off, &mut shell);
    }
    dump_shot_if_requested("mcp_oauth_modal.png", off.snapshot());

    
    while rx.try_recv().is_ok() {}
    let finish_tx = shell.live.as_ref().expect("live matrix").tx.clone();
    let mut err_sheet = McpOAuthSheetState::open(linear.clone());
    err_sheet.pending_start = false;
    err_sheet.auth_id = Some("st_burned".into());
    err_sheet.verification_uri = Some("https://auth.linear.app/authorize?state=st_burned".into());
    err_sheet.pending_call = Some((
        PendingCallKind::Finish,
        PendingHubCall::start(
            &finish_tx,
            Request::McpOAuthFinish {
                server_id: "linear".into(),
                req: McpOAuthFinishRequest {
                    auth_id: "st_burned".into(),
                    callback_url: "http://127.0.0.1:54321/callback?code=bad".into(),
                },
            },
        ),
    ));
    if let Ok(Command::Hub { reply, .. }) = rx.try_recv() {
        let _ = reply.send((true, Err("state mismatch".into())));
    }
    shell.matrix_search.workbench.oauth_sheet = Some(err_sheet);
    ctx.frame(&mut off, &mut shell);
    let after_err = shell
        .matrix_search
        .workbench
        .oauth_sheet
        .as_ref()
        .expect("sheet remains open with error");
    assert!(after_err.auth_id.is_none());
    assert!(after_err.verification_uri.is_none());
    assert!(after_err.callback_listener.is_none());
    assert_eq!(after_err.error_msg.as_deref(), Some("state mismatch"));

    
    while rx.try_recv().is_ok() {}
    let mut finish_sheet = McpOAuthSheetState::open(linear);
    finish_sheet.pending_start = false;
    finish_sheet.pending_call = Some((
        PendingCallKind::Finish,
        PendingHubCall::start(
            &finish_tx,
            Request::McpOAuthFinish {
                server_id: "linear".into(),
                req: McpOAuthFinishRequest {
                    auth_id: "st_demo".into(),
                    callback_url: "http://127.0.0.1:54321/callback?code=c&state=st_demo".into(),
                },
            },
        ),
    ));
    if let Ok(Command::Hub { reply, .. }) = rx.try_recv() {
        let _ = reply.send((
            true,
            Ok(Response::McpOAuthFinished(McpOAuthFinishResponse {
                status: "ok".into(),
                plugin_id: "sample-mcp".into(),
                server: None,
                ..Default::default()
            })),
        ));
    }
    shell.matrix_search.workbench.oauth_sheet = Some(finish_sheet);
    ctx.frame(&mut off, &mut shell);

    let mut saw_auto_test = false;
    while let Ok(cmd) = rx.try_recv() {
        if matches!(cmd, Command::TestMcpServer { ref id } if id == "linear") {
            saw_auto_test = true;
        }
    }
    assert!(
        saw_auto_test,
        "OAuth finish success must automatically dispatch Command::TestMcpServer"
    );
}
