use cpui::{Context, Offscreen, Theme};
use zenpie_api::{
    KeySummary, MiddlewareRuntimeStatus, NetworkConfigDto, NetworkTestResultDto, NetworkZone,
    ObserverRuntimeStatus, PeerHealth, PeerInfo, PipelineStatus, Status as GatewayStatus,
    StorageStats, SyncConfigDto, SyncConflictItem, SyncConflictPolicy, SyncStatus, WebSearchMode,
    ZoneProfile,
};
use zenpie_x::ota::{ReleaseOffer, UpdateState};

use super::network::NetworkPageState;
use super::*;
use crate::session::{
    Command, IssuedKeyBanner, LiveOverview, OtaSnapshot, RemoteProbeReport, WorkspaceServerSummary,
    WorkspaceTarget,
};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::ThemeMode;
use crate::ui::ShellView;
use crate::ui::remote_sheet::RemotePairingSheetState;
use crate::ui::state::LiveMatrix;

#[core::prelude::v1::test]
fn network_mode_roundtrip_and_snippets() {
    assert_eq!(ZENPIE_HOMEPAGE_URL, "https://zenappdev.com/");
    assert_eq!(network_zone_text(NetworkZone::Local), "本机");
    assert_eq!(network_zone_text(NetworkZone::Intranet), "局域网");
    assert_eq!(network_zone_text(NetworkZone::External), "公网");

    assert_eq!(friendly_proxy_source("windows-wininet"), "Windows 系统代理");
    assert_eq!(friendly_proxy_source("fallback"), "配置文件默认代理");
    assert_eq!(friendly_proxy_source("direct"), "直连网络");

    let url = normalize_http_url("127.0.0.1:3625");
    assert_eq!(url, "http://127.0.0.1:3625");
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
fn network_page_state_confirmed_save_and_reset_seq_tracking() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    let mut state = NetworkPageState::default();
    state.sync_from_live(&live);

    assert!(state.initialized);
    assert_eq!(state.default_target, zenpie_api::ProxyTargetDto::System);
    assert!(!state.dirty);
    assert_eq!(
        state.current_test_url().as_deref(),
        Some(DEFAULT_PROXY_TEST_URL)
    );

    // Switch to named proxy profile and edit no_proxy + test URL.
    state.proxies.push(zenpie_api::ProxyProfileDto {
        id: "local".into(),
        name: "Local Proxy".into(),
        url: "http://127.0.0.1:7897".into(),
        no_proxy: None,
    });
    state.default_target = zenpie_api::ProxyTargetDto::Profile("local".into());
    state.no_proxy = "localhost,127.0.0.1".into();
    state.test_url = "https://example.com/healthz".into();
    state.dirty = true;

    let draft = state.build_draft_config();
    assert_eq!(
        draft.default_target,
        zenpie_api::ProxyTargetDto::Profile("local".into())
    );
    assert_eq!(draft.proxies.len(), 1);
    assert_eq!(draft.proxies[0].url, "http://127.0.0.1:7897");
    assert_eq!(draft.no_proxy, "localhost,127.0.0.1");

    // Request save at current seq: dirty must NOT clear optimistically before seq advances.
    state.save_requested_at_seq = Some(state.seen_config_seq);
    live.network_test_result = Some(Ok(NetworkTestResultDto {
        test_url: "https://example.com/healthz".into(),
        status: 200,
        latency_ms: 42,
        mode: "custom".into(),
        source: "profile:local".into(),
        effective_proxy: Some("http://127.0.0.1:7897".into()),
    }));
    state.sync_from_live(&live);
    assert!(
        state.dirty,
        "dirty must remain true until Update::NetworkConfig increments network_config_seq"
    );
    assert!(matches!(state.test_result, Some(Ok(_))));

    // Simulate Update::NetworkConfig confirming save.
    live.network_config = NetworkConfigDto {
        default_target: zenpie_api::ProxyTargetDto::Profile("local".into()),
        proxies: vec![zenpie_api::ProxyProfileDto {
            id: "local".into(),
            name: "Local Proxy".into(),
            url: "http://127.0.0.1:7897".into(),
            no_proxy: None,
        }],
        no_proxy: "localhost,127.0.0.1".into(),
        effective_source: Some("profile:local".into()),
        effective_proxy: Some("http://127.0.0.1:7897".into()),
        ..NetworkConfigDto::default()
    };
    live.network_config_seq = live.network_config_seq.wrapping_add(1);
    state.sync_from_live(&live);

    assert!(!state.dirty);
    assert!(state.save_requested_at_seq.is_none());
    assert_eq!(state.test_url, "https://example.com/healthz");

    // Dirty edits can be cleanly discarded via reset_to_saved.
    state.default_target = zenpie_api::ProxyTargetDto::Direct;
    state.dirty = true;
    state.reset_to_saved();
    assert!(!state.dirty);
    assert_eq!(
        state.default_target,
        zenpie_api::ProxyTargetDto::Profile("local".into())
    );
    assert_eq!(state.proxies[0].url, "http://127.0.0.1:7897");

    // Multi-proxy profile ID slugging and dangling-reference pruning.
    let mut proxies = vec![zenpie_api::ProxyProfileDto {
        id: "corp".into(),
        name: "Corp".into(),
        url: "http://10.0.0.1:8080".into(),
        no_proxy: None,
    }];
    assert_eq!(
        super::network_routing::next_proxy_profile_id("Corp", &proxies),
        "corp-2"
    );
    let mut def = zenpie_api::ProxyTargetDto::Profile("corp".into());
    let mut scopes = zenpie_api::NetworkScopeRoutesDto {
        ota_update: zenpie_api::ProxyTargetDto::Profile("corp".into()),
        git_sync: zenpie_api::ProxyTargetDto::Direct,
        ..Default::default()
    };
    let mut prov_routes = std::collections::BTreeMap::from([(
        "provider-std/openai".into(),
        zenpie_api::ProxyTargetDto::Profile("corp".into()),
    )]);
    let mut agent_routes = std::collections::BTreeMap::from([(
        "demo-cli".into(),
        zenpie_api::ProxyTargetDto::Profile("corp".into()),
    )]);
    proxies.clear();
    super::network_routing::prune_deleted_profile(
        "corp",
        &mut def,
        &mut scopes,
        &mut prov_routes,
        &mut agent_routes,
    );
    assert_eq!(def, zenpie_api::ProxyTargetDto::System);
    assert_eq!(scopes.ota_update, zenpie_api::ProxyTargetDto::Inherit);
    assert_eq!(scopes.git_sync, zenpie_api::ProxyTargetDto::Direct);
    assert!(prov_routes.is_empty());
    assert!(agent_routes.is_empty());
}

#[core::prelude::v1::test]
fn remote_pairing_sheet_ingests_uri_scrubs_secret_and_derives_bare_ip() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut sheet = RemotePairingSheetState::default();

    // 1. Pasting a zenpie://connect pairing URI must extract & scrub secret from hero_input and trigger probe.
    let uri = "zenpie://connect?url=http%3A%2F%2F192.168.1.50%3A3626&key=zp_adm_secret12345678&name=HomeNAS";
    sheet.apply_prefill(uri, Some(&tx));

    assert_eq!(sheet.hero_input, "http://192.168.1.50:3626");
    assert!(
        !sheet.hero_input.contains("zp_adm_"),
        "admin key must be scrubbed from plaintext hero input immediately"
    );
    assert_eq!(sheet.admin_key_input, "zp_adm_secret12345678");
    assert_eq!(sheet.name_input, "HomeNAS");
    assert!(sheet.extracted_admin_mask.is_some());
    assert!(sheet.parse_error.is_none());

    let probed = rx.try_recv().expect("auto probe command on pairing URI");
    assert!(matches!(
        probed,
        Command::ProbeRemoteServer { admin_url, admin_key }
            if admin_url == "http://192.168.1.50:3626" && admin_key == "zp_adm_secret12345678"
    ));

    // 2. Bare IP auto-derivation (`10.0.0.88` -> `http://10.0.0.88:3626` + `:3625`).
    let mut bare = RemotePairingSheetState::default();
    bare.apply_prefill("10.0.0.88", Some(&tx));
    assert_eq!(bare.hero_input, "http://10.0.0.88:3626");
    assert_eq!(bare.inference_url_input, "http://10.0.0.88:3625");
    assert!(bare.allow_insecure_http);

    // Missing admin key should produce a clear validation error.
    assert!(bare.build_connect_command().is_none());
    assert!(bare.parse_error.is_some());

    // Filling admin key yields a complete ConnectRemoteServer request.
    bare.admin_key_input = "zp_adm_lan999".into();
    bare.name_input = "LAN Docker".into();
    let connect_cmd = bare
        .build_connect_command()
        .expect("connect command after filling admin key");
    assert!(matches!(
        connect_cmd,
        Command::ConnectRemoteServer(req)
            if req.admin_url == "http://10.0.0.88:3626"
                && req.admin_key == "zp_adm_lan999"
                && req.name == "LAN Docker"
                && req.allow_insecure_http
                && req.switch_immediately
    ));
}

fn populated_live_matrix() -> LiveMatrix {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.overview = Some(LiveOverview {
        status: GatewayStatus {
            inference_addr: "127.0.0.1:3625".into(),
            admin_addr: "127.0.0.1:3626".into(),
            safe_mode: true,
            instance_id: "local-dev-01".into(),
            zone: NetworkZone::Local,
            mcp_enabled: false,
            skills_enabled: true,
            web_search_mode: WebSearchMode::Auto,
            ..Default::default()
        },
        agent_count: 2,
        pool_count: 1,
        key_count: 2,
        healthy_keys: 2,
    });
    live.api_keys = vec![KeySummary {
        id: "key_api_01".into(),
        label: "cursor-work".into(),
        agent: Some("claude".into()),
        profile: Some("corp-lan".into()),
        allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
        allowed_envs: vec!["公司".into()],
        ..Default::default()
    }];
    live.admin_keys = vec![KeySummary {
        id: "key_adm_01".into(),
        label: "desktop".into(),
        ..Default::default()
    }];
    live.issued_key = Some(IssuedKeyBanner {
        kind: "AI 调用密钥".into(),
        id: "key_api_new".into(),
        label: "demo".into(),
        secret: "zp_live_demo_secret_token".into(),
    });
    live.zone_profiles = vec![ZoneProfile {
        id: "corp-lan".into(),
        label: "公司项目 · 仅局域网".into(),
        allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
        allowed_envs: vec!["公司".into()],
    }];
    live.pipeline = PipelineStatus {
        middlewares: vec![MiddlewareRuntimeStatus {
            plugin_id: "middleware-redact".into(),
            active: true,
            enabled: true,
            requests_processed: 12,
            short_circuited: 1,
            error_count: 0,
            timeout_ms: 2000,
            ..Default::default()
        }],
        observers: vec![ObserverRuntimeStatus {
            plugin_id: "observer-audit".into(),
            active: true,
            enabled: true,
            queue_capacity: 1024,
            queued: 3,
            delivered_events: 99,
            ..Default::default()
        }],
        live_body_handles: 0,
    };
    live.network_config = NetworkConfigDto {
        default_target: zenpie_api::ProxyTargetDto::Profile("local".into()),
        proxies: vec![zenpie_api::ProxyProfileDto {
            id: "local".into(),
            name: "Local Proxy".into(),
            url: "http://127.0.0.1:7897".into(),
            no_proxy: None,
        }],
        no_proxy: "localhost,127.0.0.1".into(),
        effective_source: Some("profile:local".into()),
        effective_proxy: Some("http://127.0.0.1:7897".into()),
        ..NetworkConfigDto::default()
    };
    live.network_test_result = Some(Ok(NetworkTestResultDto {
        test_url: DEFAULT_PROXY_TEST_URL.into(),
        status: 200,
        latency_ms: 38,
        mode: "custom".into(),
        source: "custom".into(),
        effective_proxy: Some("http://127.0.0.1:7897".into()),
    }));
    live.storage = Some(StorageStats {
        home_dir: "C:\\Users\\demo\\.zenpie".into(),
        source_bytes: 1_500_000,
        cache_bytes: 24_000_000,
        logs_bytes: 4_200_000,
        state_bytes: 128_000,
    });
    live.ota = Some(OtaSnapshot {
        prefs: Default::default(),
        state: UpdateState::Available(ReleaseOffer {
            version: "0.0.3".into(),
            tag: "v0.0.3".into(),
            asset_name: "zenpie.zip".into(),
            download_url: "https://zenappdev.com/releases/v0.0.3".into(),
            checksum_url: "https://zenappdev.com/releases/v0.0.3.sha256".into(),
            notes_url: None,
            is_zip: true,
            is_prerelease: false,
        }),
        topbar_hint: None,
        auto_disabled: false,
    });
    live.sync = Some(SyncStatus {
        enabled: true,
        git_available: true,
        git_version: Some("GitHub 私有仓库同步".into()),
        sync_plugin_id: Some("tools-git-sync".into()),
        sync_plugin_name: Some("GitHub 私有仓库同步".into()),
        config: SyncConfigDto {
            enabled: true,
            remote_url: "demo/zenpie-sync".into(),
            github_owner: "demo".into(),
            github_repo: "zenpie-sync".into(),
            branch: "main".into(),
            device_name: "work-laptop".into(),
            sync_secrets: true,
            sync_peers_template: true,
            sync_desktop_prefs: true,
            sync_agents_md: true,
            auto_fetch_interval_mins: 15,
            auto_sync: true,
            conflict_policy: SyncConflictPolicy::Manual,
            sync_key_fingerprint: Some("fp_9f8e7d6c".into()),
            has_git_token: true,
            ..Default::default()
        },
        remote_ahead: vec!["config/router.toml".into()],
        local_ahead: vec!["config/models.toml".into()],
        pending_install_plugins: vec!["middleware-redact".into()],
        pending_sync_agents: vec!["claude".into()],
        conflicts: vec![SyncConflictItem {
            path: "config/router.toml".into(),
            base_hash: Some("11112222".into()),
            local_hash: Some("aaaa1111".into()),
            remote_hash: Some("bbbb2222".into()),
            local_preview: "default_model = \"claude-sonnet-4\"".into(),
            remote_preview: "default_model = \"gpt-5\"".into(),
        }],
        ..Default::default()
    });
    live.generated_sync_key = Some("alpha-bravo-charlie-delta".into());
    live.workspace_servers = vec![WorkspaceServerSummary {
        id: "nas-01".into(),
        name: "家里 NAS".into(),
        zone: NetworkZone::Intranet,
        inference_url: "http://192.168.1.50:3625".into(),
        admin_url: Some("http://192.168.1.50:3626".into()),
        manageable: true,
        online: Some(true),
        latency_ms: Some(12),
        version: Some("0.0.2".into()),
        last_error: None,
    }];
    live.peers = vec![PeerInfo {
        id: "cloud-hk".into(),
        name: "香港云服务器".into(),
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
    live.active_workspace = WorkspaceTarget::Local;
    live.remote_probe_result = Some(Ok(RemoteProbeReport {
        admin_url: "http://192.168.1.50:3626".into(),
        inference_url: "http://192.168.1.50:3625".into(),
        version: "0.0.2".into(),
        instance_id: "nas-01".into(),
        zone: NetworkZone::Intranet,
        model_count: 8,
        latency_ms: 9,
    }));
    live
}

#[core::prelude::v1::test]
fn offscreen_renders_all_settings_sections_gateway_and_remote_sheet() {
    let pages = [
        PageId::Gateway,
        PageId::Settings(SettingsSection::Appearance),
        PageId::Settings(SettingsSection::Network),
        PageId::Settings(SettingsSection::General),
        PageId::Settings(SettingsSection::Sync),
        PageId::Settings(SettingsSection::Storage),
    ];

    for (page, mode) in pages
        .into_iter()
        .zip([ThemeMode::Light, ThemeMode::Dark].into_iter().cycle())
    {
        let mut app = ShellView::new(page.clone(), mode, false);
        app.reduce_motion = true;
        app.live = Some(populated_live_matrix());

        let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen surface");
        let theme = if mode == ThemeMode::Dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        let mut ctx = Context::new(theme);
        ctx.frame(&mut off, &mut app);
        ctx.frame(&mut off, &mut app);
        let snap = off.snapshot();
        assert!(
            !snap.pixels.is_empty(),
            "rendered frame for {page:?} must produce pixels"
        );
    }

    // Also render with RemotePairingSheet overlay open.
    let mut app = ShellView::new(
        PageId::Settings(SettingsSection::Sync),
        ThemeMode::Light,
        false,
    );
    app.reduce_motion = true;
    app.live = Some(populated_live_matrix());
    app.open_remote_pairing_sheet(Some("192.168.1.50".into()));

    let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen surface");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut app);
    ctx.frame(&mut off, &mut app);
    assert!(
        !off.snapshot().pixels.is_empty(),
        "remote pairing sheet overlay must render cleanly"
    );
}
