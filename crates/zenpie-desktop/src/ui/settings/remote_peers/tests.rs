use cpui::{Context, Offscreen, Rect, Theme};
use zenpie_api::{NetworkZone, PeerHealth, PeerInfo};

use super::*;
use crate::shell::{PageId, SettingsSection};
use crate::tokens::ThemeMode;
use crate::ui::state::LiveMatrix;

#[test]
fn peer_form_pairing_uri_populates_fields_scrubs_secret_and_builds_connect_command() {
    let mut form = PeerFormState {
        open: true,
        pairing_input: "│ 配对串: `zenpie://connect?url=http%3A%2F%2F192.168.1.50%3A3626&key=zpa_admin1234&api_key=zpk_call5678&name=HomeNAS` │"
            .into(),
        ..PeerFormState::default()
    };
    form.apply_pairing_input();

    assert!(
        form.pairing_input.is_empty(),
        "plaintext secret must be scrubbed from pairing textarea"
    );
    assert!(form.pairing_hint.is_some());
    assert!(form.error.is_none());
    assert_eq!(form.id, "homenas");
    assert_eq!(form.name, "HomeNAS");
    assert_eq!(form.admin_url, "http://192.168.1.50:3626");
    assert_eq!(form.inference_url, "http://192.168.1.50:3625");
    assert_eq!(form.admin_key, "zpa_admin1234");
    assert_eq!(form.api_key, "zpk_call5678");
    assert_eq!(form.zone_idx, 2); // Intranet
    assert!(form.allow_insecure_http);

    let cmd = form.build_command().expect("valid connect command");
    assert!(matches!(
        cmd,
        Command::ConnectRemoteServer(req)
            if req.id.as_deref() == Some("homenas")
                && req.name == "HomeNAS"
                && req.admin_key == "zpa_admin1234"
                && req.api_key.as_deref() == Some("zpk_call5678")
                && req.zone == NetworkZone::Intranet
    ));
}

#[test]
fn peer_form_pairing_uri_with_only_api_key_builds_add_peer_command() {
    let mut form = PeerFormState {
        open: true,
        pairing_input: "zenpie://connect?url=https://ai.example.com&key=zpk_only9999&id=cloud-hk"
            .into(),
        ..PeerFormState::default()
    };
    form.apply_pairing_input();

    assert!(form.pairing_input.is_empty());
    assert_eq!(form.id, "cloud-hk");
    assert_eq!(form.inference_url, "https://ai.example.com");
    assert_eq!(form.admin_url, "https://ai.example.com");
    assert_eq!(form.api_key, "zpk_only9999");
    assert!(form.admin_key.is_empty());
    assert_eq!(form.zone_idx, 3); // External
    assert!(!form.allow_insecure_http);

    let cmd = form.build_command().expect("valid add peer command");
    assert!(matches!(
        cmd,
        Command::AddPeer(req)
            if req.id == "cloud-hk"
                && req.api_key == "zpk_only9999"
                && req.zone == Some(NetworkZone::External)
    ));
}

#[test]
fn peer_form_pairing_uri_with_admin_key_only_does_not_require_manual_api_key() {
    let mut form = PeerFormState {
        open: true,
        pairing_input: "zenpie://connect?url=http://10.0.0.88:3626&key=zpa_bootonly".into(),
        ..PeerFormState::default()
    };
    form.apply_pairing_input();

    assert_eq!(form.admin_key, "zpa_bootonly");
    assert!(form.api_key.is_empty());
    let cmd = form
        .build_command()
        .expect("admin key suffices for connect");
    assert!(matches!(
        cmd,
        Command::ConnectRemoteServer(req)
            if req.admin_key == "zpa_bootonly" && req.api_key.is_none()
    ));
}

#[test]
fn remote_servers_row_shows_edit_without_remove_and_drawer_expands_info_with_remove() {
    fn collect_texts(ctx: &Context) -> Vec<String> {
        ctx.accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
            .collect()
    }

    fn find_all_bounds(ctx: &Context, needle: &str) -> Vec<Rect> {
        let mut out: Vec<Rect> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| {
                let text = n.label().or_else(|| n.value())?;
                if text == needle {
                    let b = n.bounds()?;
                    Some(Rect::new(
                        b.x0 as f32,
                        b.y0 as f32,
                        (b.x1 - b.x0) as f32,
                        (b.y1 - b.y0) as f32,
                    ))
                } else {
                    None
                }
            })
            .collect();
        out.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));
        out
    }

    fn click_rect(ctx: &mut Context, off: &mut Offscreen, app: &mut ShellView, rect: Rect) {
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        ctx.input.pointer = Some((cx, cy));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(off, app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(off, app);
        ctx.input.released = false;
        ctx.frame(off, app);
    }

    let (mut live, mut rx) = LiveMatrix::new_for_test();
    live.workspace_servers = vec![WorkspaceServerSummary {
        id: "nas-01".into(),
        name: "家里 NAS".into(),
        zone: NetworkZone::Intranet,
        env: Some("家庭".into()),
        inference_url: "http://192.168.1.50:3625".into(),
        admin_url: Some("http://192.168.1.50:3626".into()),
        manageable: true,
        online: Some(true),
        latency_ms: Some(12),
        version: Some("0.0.2".into()),
        last_error: Some("测试告警信息".into()),
    }];
    live.peers = vec![PeerInfo {
        id: "cloud-hk".into(),
        name: "香港云服务器".into(),
        instance_id: Some("inst_hk_01".into()),
        zone: NetworkZone::External,
        env: Some("云端".into()),
        inference_url: "https://zp.example.com".into(),
        admin_url: None,
        proxy: None,
        enabled: true,
        allow_insecure_http: false,
        health: PeerHealth::Online,
        latency_ms: Some(45),
        model_count: 14,
        mcp_tool_count: 6,
        ..Default::default()
    }];

    let mut app = ShellView::new(
        PageId::Settings(SettingsSection::RemoteServers),
        ThemeMode::Light,
        false,
    );
    app.reduce_motion = true;
    app.live = Some(live);

    let mut off = Offscreen::new(1280.0, 960.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut app);
    ctx.frame(&mut off, &mut app);

    let initial_texts = collect_texts(&ctx);
    assert!(
        !initial_texts.iter().any(|t| t == "移除"),
        "Remove button must NOT appear directly on remote server rows: {initial_texts:?}"
    );
    let edit_buttons = find_all_bounds(&ctx, "编辑");
    assert_eq!(
        edit_buttons.len(),
        2,
        "Both workspace server (without peer) and peer-only row must have an Edit button"
    );

    // Click "测试" on `nas-01` row -> immediately shows "测试中…" loading state and sends ProbeManagedServer.
    let row_test_rect = *find_all_bounds(&ctx, "测试")
        .first()
        .expect("测试 button on workspace server row");
    click_rect(&mut ctx, &mut off, &mut app, row_test_rect);
    let row_probe_cmd = rx.try_recv().expect("row ProbeManagedServer command");
    assert!(matches!(
        row_probe_cmd,
        Command::ProbeManagedServer { id } if id == "nas-01"
    ));
    assert!(
        collect_texts(&ctx).iter().any(|t| t == "测试中…"),
        "row test button must show loading state immediately after click"
    );
    app.apply_session_update(crate::session::Update::RemoteServerProbing {
        id: "nas-01".into(),
        testing: false,
    });
    ctx.frame(&mut off, &mut app);
    assert!(
        !collect_texts(&ctx).iter().any(|t| t == "测试中…"),
        "row loading state must clear once RemoteServerProbing(false) arrives"
    );

    // 1. Open drawer for workspace server `nas-01` (which has no matching PeerInfo).
    let edit_buttons = find_all_bounds(&ctx, "编辑");
    click_rect(&mut ctx, &mut off, &mut app, edit_buttons[0]);
    let drawer_texts = collect_texts(&ctx);
    assert!(drawer_texts.iter().any(|t| t == "编辑远程服务器"));
    assert!(
        drawer_texts
            .iter()
            .any(|t| t.contains("工作区管理（未开启本机调用模型）"))
    );
    assert!(drawer_texts.iter().any(|t| t == "v0.0.2"));
    assert!(drawer_texts.iter().any(|t| t == "12 ms"));
    assert!(drawer_texts.iter().any(|t| t == "测试告警信息"));
    assert!(drawer_texts.iter().any(|t| t == "管理密钥（选填）"));
    assert!(
        drawer_texts
            .iter()
            .any(|t| t == "允许本机直接调用这台服务器的 AI 模型")
    );
    assert!(drawer_texts.iter().any(|t| t == "移除"));
    assert!(drawer_texts.iter().any(|t| t == "保存修改"));

    // Click "测试连接" in drawer (topmost inside right-hand drawer) -> immediately switches to "测试中…".
    let test_rect = *find_all_bounds(&ctx, "测试连接")
        .first()
        .expect("测试连接 button in drawer");
    click_rect(&mut ctx, &mut off, &mut app, test_rect);
    let probe_cmd = rx.try_recv().expect("drawer ProbeManagedServer command");
    assert!(matches!(
        probe_cmd,
        Command::ProbeManagedServer { id } if id == "nas-01"
    ));
    assert!(
        collect_texts(&ctx).iter().any(|t| t == "测试中…"),
        "drawer test connection button must show loading state immediately after click"
    );
    app.apply_session_update(crate::session::Update::RemoteServerProbing {
        id: "nas-01".into(),
        testing: false,
    });
    ctx.frame(&mut off, &mut app);
    assert!(
        !collect_texts(&ctx).iter().any(|t| t == "测试中…"),
        "drawer loading state must clear once RemoteServerProbing(false) arrives"
    );

    // Toggle ON "允许本机直接调用这台服务器的 AI 模型" and save -> UpdateRemoteServer with enabled = true.
    let allow_rect = *find_all_bounds(&ctx, "允许本机直接调用这台服务器的 AI 模型")
        .last()
        .expect("允许本机直接调用这台服务器的 AI 模型 checkbox");
    click_rect(&mut ctx, &mut off, &mut app, allow_rect);

    // Save sends Command::UpdateRemoteServer and closes drawer.
    let save_rect = *find_all_bounds(&ctx, "保存修改")
        .last()
        .expect("保存修改 button");
    click_rect(&mut ctx, &mut off, &mut app, save_rect);
    let saved_cmd = rx.try_recv().expect("UpdateRemoteServer command");
    assert!(matches!(
        saved_cmd,
        Command::UpdateRemoteServer(req)
            if req.id == "nas-01"
                && req.name == "家里 NAS"
                && req.env.as_deref() == Some("家庭")
                && req.admin_url.as_deref() == Some("http://192.168.1.50:3626")
                && req.admin_key.is_none()
                && req.enabled
    ));
    assert!(
        !collect_texts(&ctx).iter().any(|t| t == "编辑远程服务器"),
        "drawer should close after saving"
    );

    // 2. Re-open `nas-01` drawer (still no peer in test fixture), click 移除 -> 确认移除 to send RemoveRemoteServer.
    let edit_buttons = find_all_bounds(&ctx, "编辑");
    click_rect(&mut ctx, &mut off, &mut app, edit_buttons[0]);
    let remove_rect = *find_all_bounds(&ctx, "移除")
        .last()
        .expect("移除 button in drawer");
    click_rect(&mut ctx, &mut off, &mut app, remove_rect);
    let confirm_rect = *find_all_bounds(&ctx, "确认移除")
        .last()
        .expect("确认移除 button in drawer");
    click_rect(&mut ctx, &mut off, &mut app, confirm_rect);
    let remove_cmd = rx.try_recv().expect("RemoveRemoteServer command");
    assert!(matches!(
        remove_cmd,
        Command::RemoveRemoteServer { id } if id == "nas-01"
    ));
    assert!(!collect_texts(&ctx).iter().any(|t| t == "编辑远程服务器"));

    // 3. Open peer-only server `cloud-hk` drawer, check expanded peer details, and remove.
    let edit_buttons = find_all_bounds(&ctx, "编辑");
    click_rect(&mut ctx, &mut off, &mut app, edit_buttons[1]);
    let peer_drawer_texts = collect_texts(&ctx);
    assert!(peer_drawer_texts.iter().any(|t| t == "编辑远程服务器"));
    assert!(peer_drawer_texts.iter().any(|t| t == "仅本机调用模型"));
    assert!(peer_drawer_texts.iter().any(|t| t == "14 模型 · 6 工具"));
    assert!(peer_drawer_texts.iter().any(|t| t == "inst_hk_01"));
    assert!(
        peer_drawer_texts
            .iter()
            .any(|t| t == "允许本机直接调用这台服务器的 AI 模型")
    );
    assert!(peer_drawer_texts.iter().any(|t| t == "移除"));

    let remove_rect = *find_all_bounds(&ctx, "移除")
        .last()
        .expect("移除 button in peer drawer");
    click_rect(&mut ctx, &mut off, &mut app, remove_rect);
    let confirm_rect = *find_all_bounds(&ctx, "确认移除")
        .last()
        .expect("确认移除 button in peer drawer");
    click_rect(&mut ctx, &mut off, &mut app, confirm_rect);
    let remove_peer_cmd = rx.try_recv().expect("RemovePeer command");
    assert!(matches!(
        remove_peer_cmd,
        Command::RemovePeer { id } if id == "cloud-hk"
    ));
}
