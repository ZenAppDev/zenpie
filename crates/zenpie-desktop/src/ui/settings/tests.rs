use cpui::{App, Context, Offscreen, Rect, Theme};
use zenpie_api::{
    KeySummary, MiddlewareRuntimeStatus, NetworkConfigDto, NetworkScopeRoutesDto,
    NetworkTestResultDto, NetworkZone, ObserverRuntimeStatus, PeerHealth, PeerInfo, PipelineStatus,
    ProviderCapabilityInfo, ProviderDescriptorInfo, ProxyProfileDto, ProxyTargetDto,
    Status as GatewayStatus, StorageStats, SyncConfigDto, SyncConflictItem, SyncConflictPolicy,
    SyncStatus, WebSearchMode, ZoneProfile,
};
use zenpie_x::ota::{ReleaseOffer, UpdateState};

use super::network::{
    NetworkPageState, build_agent_route_rows, next_proxy_profile_id, prune_deleted_profile,
};
use super::network_routing::{
    NetworkRoutingTab, build_provider_route_rows, filter_provider_route_rows,
    render_proxy_target_pills, render_scope_and_entity_routing_card,
};
use super::*;
use crate::agent_sync::{AgentPrivateState, AgentRulesSupport, AgentSyncPolicy};
use crate::session::{
    Command, IssuedKeyBanner, LiveAgentRow, LiveOverview, OtaSnapshot, RemoteProbeReport,
    WorkspaceServerSummary, WorkspaceTarget,
};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::{LIGHT, ThemeMode};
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
    assert_eq!(next_proxy_profile_id("Corp", &proxies), "corp-2");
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
    prune_deleted_profile(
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
            version: "0.0.9".into(),
            tag: "v0.0.9".into(),
            asset_name: "zenpie.zip".into(),
            download_url: "https://zenappdev.com/releases/v0.0.9".into(),
            checksum_url: "https://zenappdev.com/releases/v0.0.9.sha256".into(),
            notes_url: Some("https://github.com/ZenAppDev/zenpie/releases/tag/v0.0.9".into()),
            release_notes: Some(
                "### Added\n\n- 设置页新增「关于」子页，展示版本号、更新说明、项目地址与贡献者。\n\n### Changed\n\n- 本地存储空间移入「日志与存储」页面，支持一键清理缓存。".into(),
            ),
            is_zip: true,
            is_prerelease: false,
        }),
        topbar_hint: Some("更新可用 v0.0.9".into()),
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
        PageId::Logs,
        PageId::Settings(SettingsSection::About),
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

#[core::prelude::v1::test]
fn provider_and_agent_routing_rows_strip_internal_ids_sort_custom_first_and_filter() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.provider_capabilities = vec![
        ProviderCapabilityInfo {
            plugin_id: "provider-minimax".into(),
            plugin_name: "MiniMax".into(),
            provider_id: "minimax".into(),
            name: "MiniMax (Global)".into(),
            region: Some("global".into()),
            ..Default::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-minimax".into(),
            plugin_name: "MiniMax".into(),
            provider_id: "minimax-cn".into(),
            name: "MiniMax (China)".into(),
            region: Some("cn".into()),
            ..Default::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-baidu".into(),
            plugin_name: "百度千帆".into(),
            provider_id: "qianfan-personal".into(),
            name: "百度千帆".into(),
            brand_label: Some("百度千帆".into()),
            region: Some("cn".into()),
            plan: Some("token_plan".into()),
            plan_label: Some("Token Plan 个人版".into()),
            ..Default::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-baidu".into(),
            plugin_name: "百度千帆".into(),
            provider_id: "qianfan-payg".into(),
            name: "百度千帆".into(),
            brand_label: Some("百度千帆".into()),
            region: Some("cn".into()),
            plan: Some("payg".into()),
            plan_label: Some("按量付费".into()),
            ..Default::default()
        },
    ];
    // Raw-slug providers from `live.providers` (e.g. `provider-opendesign/opendesign`, `provider-mimo/mimo`).
    live.providers = vec![
        ProviderDescriptorInfo {
            plugin_id: "provider-opendesign".into(),
            plugin_name: String::new(),
            provider_id: "opendesign".into(),
            name: "opendesign".into(),
            ..Default::default()
        },
        ProviderDescriptorInfo {
            plugin_id: "provider-mimo".into(),
            plugin_name: "小米 MiMo 供应商".into(),
            provider_id: "mimo".into(),
            name: "mimo".into(),
            ..Default::default()
        },
    ];

    let provider_routes = std::collections::BTreeMap::from([
        ("provider-mimo/mimo".to_string(), ProxyTargetDto::Direct),
        (
            "provider-302ai/302ai".to_string(),
            ProxyTargetDto::Profile("hk".into()),
        ),
    ]);

    let rows = build_provider_route_rows(&live, &provider_routes);
    assert_eq!(rows.len(), 7);

    // Every single row must be free of ugly `provider-xxx/xxx` internal IDs in both title and badge.
    for row in &rows {
        assert!(
            !row.title.contains("provider-") && !row.title.contains('/'),
            "provider title leaked internal ID: {:?}",
            row.title
        );
        if let Some(badge) = &row.variant_badge {
            assert!(
                !badge.contains("provider-") && !badge.contains('/'),
                "provider badge leaked internal ID: {:?}",
                badge
            );
        }
    }

    // Customized (non-Inherit) rows must sort to the top (`302.AI` and `小米 MiMo`).
    assert!(!rows[0].target.is_inherit());
    assert!(!rows[1].target.is_inherit());
    assert!(rows[2..].iter().all(|r| r.target.is_inherit()));
    assert_eq!(rows[0].title, "302.AI");
    assert_eq!(rows[1].title, "小米 MiMo");

    // Multi-region and multi-plan badges are human-friendly Chinese.
    let minimax_cn = rows
        .iter()
        .find(|r| r.route_key == "provider-minimax/minimax-cn")
        .expect("minimax-cn row");
    assert_eq!(minimax_cn.title, "MiniMax");
    assert_eq!(minimax_cn.variant_badge.as_deref(), Some("国内站"));

    let minimax_global = rows
        .iter()
        .find(|r| r.route_key == "provider-minimax/minimax")
        .expect("minimax global row");
    assert_eq!(minimax_global.title, "MiniMax");
    assert_eq!(minimax_global.variant_badge.as_deref(), Some("国际站"));

    let opendesign = rows
        .iter()
        .find(|r| r.route_key == "provider-opendesign/opendesign")
        .expect("opendesign row");
    assert_eq!(opendesign.title, "OpenDesign");
    assert_eq!(opendesign.variant_badge, None);

    // Search + `仅看已自定义` filtering.
    let only_custom = filter_provider_route_rows(&rows, "", true);
    assert_eq!(only_custom.len(), 2);
    let cn_hits = filter_provider_route_rows(&rows, "国内站", false);
    assert_eq!(cn_hits.len(), 1);
    assert_eq!(cn_hits[0].route_key, "provider-minimax/minimax-cn");
    let qianfan_hits = filter_provider_route_rows(&rows, "千帆", false);
    assert_eq!(qianfan_hits.len(), 2);

    // AI tool rows resolve friendly labels (never `agent-xxx`) and pin overrides to top.
    live.agent_rows = vec![
        LiveAgentRow {
            plugin_id: "agent-claude".into(),
            name: "Claude Code Adapter".into(),
            version: "0.1.0".into(),
            active: true,
            detected: true,
            binary_path: None,
            last_snapshot: None,
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy::default(),
        },
        LiveAgentRow {
            plugin_id: "agent-opencode".into(),
            name: String::new(),
            version: "0.1.0".into(),
            active: true,
            detected: false,
            binary_path: None,
            last_snapshot: None,
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy::default(),
        },
    ];
    live.agents = vec!["pi".into()];
    let agent_routes = std::collections::BTreeMap::from([
        ("pi".to_string(), ProxyTargetDto::Direct),
        (
            "agent-cursor".to_string(),
            ProxyTargetDto::Profile("hk".into()),
        ),
    ]);

    let agent_rows = build_agent_route_rows(&live, &agent_routes);
    assert_eq!(agent_rows.len(), 4);
    for row in &agent_rows {
        assert!(
            !row.title.starts_with("agent-") && !row.title.contains('/'),
            "agent title leaked raw plugin ID: {:?}",
            row.title
        );
    }
    assert_eq!(agent_rows[0].title, "Cursor");
    assert_eq!(agent_rows[1].title, "Pi");
    assert!(!agent_rows[0].target.is_inherit());
    assert!(!agent_rows[1].target.is_inherit());
    assert!(agent_rows[2..].iter().all(|r| r.target.is_inherit()));
}

struct RoutingGeometryHarness {
    live: LiveMatrix,
    proxies: Vec<ProxyProfileDto>,
    tab: NetworkRoutingTab,
    provider_search: String,
    provider_only_custom: bool,
    scopes: NetworkScopeRoutesDto,
    provider_routes: std::collections::BTreeMap<String, ProxyTargetDto>,
    agent_routes: std::collections::BTreeMap<String, ProxyTargetDto>,
    dirty: bool,
    save_seq: Option<u64>,
    probe_target: ProxyTargetDto,
    row_rect: Option<Rect>,
    left_rect: Option<Rect>,
    pills_rect: Option<Rect>,
}

impl App for RoutingGeometryHarness {
    fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
        let p = LIGHT;
        ui.column().w(920.0).p(24.0).gap(16.0).children(|ui| {
            let (_, row_resp) = ui
                .row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children_with_response(|ui| {
                    let (_, l_resp) = ui
                        .column()
                        .w_fill()
                        .min_w(0.0)
                        .gap(2.0)
                        .children_with_response(|ui| {
                            crate::ui::components::label(
                                ui,
                                crate::tokens::type_scale::BODY,
                                p.text_primary,
                                "应用更新（OTA）",
                            );
                        });
                    self.left_rect = Some(l_resp.rect());

                    let (_, p_resp) = ui.row().children_with_response(|ui| {
                        if let Some(next) = render_proxy_target_pills(
                            ui,
                            &p,
                            &self.probe_target,
                            &self.proxies,
                            true,
                        ) {
                            self.probe_target = next;
                            self.dirty = true;
                        }
                    });
                    self.pills_rect = Some(p_resp.rect());
                });
            self.row_rect = Some(row_resp.rect());

            render_scope_and_entity_routing_card(
                ui,
                &p,
                &self.live,
                &self.proxies,
                &mut self.tab,
                &mut self.provider_search,
                &mut self.provider_only_custom,
                &mut self.scopes,
                &mut self.provider_routes,
                &mut self.agent_routes,
                &mut self.dirty,
                &mut self.save_seq,
            );
        });
    }
}

#[core::prelude::v1::test]
fn proxy_target_pills_align_flush_right_and_three_routing_tabs_render_cleanly() {
    let mut live = populated_live_matrix();
    // Simulate 40 installed provider variants to verify scalable rendering in Tab 2.
    live.providers = (0..40)
        .map(|i| ProviderDescriptorInfo {
            plugin_id: format!("provider-vendor-{i}"),
            plugin_name: format!("Vendor {i}"),
            provider_id: format!("vendor-{i}"),
            name: format!("Vendor {i}"),
            ..Default::default()
        })
        .collect();

    let mut harness = RoutingGeometryHarness {
        live,
        proxies: vec![ProxyProfileDto {
            id: "hk".into(),
            name: "海外节点".into(),
            url: "http://127.0.0.1:7897".into(),
            no_proxy: None,
        }],
        tab: NetworkRoutingTab::Scopes,
        provider_search: String::new(),
        provider_only_custom: false,
        scopes: NetworkScopeRoutesDto::default(),
        provider_routes: std::collections::BTreeMap::from([(
            "provider-vendor-3/vendor-3".into(),
            ProxyTargetDto::Direct,
        )]),
        agent_routes: std::collections::BTreeMap::from([(
            "claude".into(),
            ProxyTargetDto::Profile("hk".into()),
        )]),
        dirty: false,
        save_seq: None,
        probe_target: ProxyTargetDto::Inherit,
        row_rect: None,
        left_rect: None,
        pills_rect: None,
    };

    let mut off = Offscreen::new(1000.0, 900.0, 1.0).expect("offscreen surface");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut harness);
    ctx.frame(&mut off, &mut harness);

    let row_rect = harness.row_rect.expect("row rect");
    let left_rect = harness.left_rect.expect("left column rect");
    let pills_rect = harness.pills_rect.expect("pills rect");

    // 1. Pills must anchor flush right (never floating left-aligned in the middle of the wide row).
    let row_right = row_rect.x + row_rect.w;
    let pills_right = pills_rect.x + pills_rect.w;
    assert!(
        (row_right - pills_right).abs() <= 2.0,
        "target pills must align flush with row right edge (row_right={row_right}, pills_right={pills_right})"
    );
    assert!(
        pills_rect.x > row_rect.x + row_rect.w * 0.45,
        "compact target pills must not stretch across the row (row_rect={row_rect:?}, pills_rect={pills_rect:?})"
    );
    assert!(
        left_rect.x + left_rect.w <= pills_rect.x + 0.5,
        "left title column must not overlap right-aligned pills"
    );

    // 2. Clicking the rightmost pill selects it and sets dirty = true.
    let click_x = pills_right - 20.0;
    let click_y = pills_rect.y + pills_rect.h * 0.5;
    ctx.input.pointer = Some((click_x, click_y));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut off, &mut harness);
    ctx.input.pressed = false;
    ctx.input.released = true;
    ctx.input.down = false;
    ctx.frame(&mut off, &mut harness);
    ctx.input.released = false;
    ctx.frame(&mut off, &mut harness);
    assert_eq!(harness.probe_target, ProxyTargetDto::Profile("hk".into()));
    assert!(harness.dirty);

    // 3. Even with 6 named gateways (9 pills total), wrapping stays anchored on the right without overlapping left column.
    for n in 2..=6 {
        harness.proxies.push(ProxyProfileDto {
            id: format!("gw-{n}"),
            name: format!("代理网关 {n}"),
            url: format!("http://127.0.0.1:789{n}"),
            no_proxy: None,
        });
    }
    for tab in [
        NetworkRoutingTab::Scopes,
        NetworkRoutingTab::Providers,
        NetworkRoutingTab::Agents,
    ] {
        harness.tab = tab;
        ctx.frame(&mut off, &mut harness);
        ctx.frame(&mut off, &mut harness);
        assert!(!off.snapshot().pixels.is_empty());
    }
    let row_rect_many = harness.row_rect.expect("row rect with many gateways");
    let left_rect_many = harness.left_rect.expect("left rect with many gateways");
    let pills_rect_many = harness.pills_rect.expect("pills rect with many gateways");
    assert!(
        ((row_rect_many.x + row_rect_many.w) - (pills_rect_many.x + pills_rect_many.w)).abs()
            <= 2.0,
        "wrapped target pills must still align flush right"
    );
    assert!(
        left_rect_many.x + left_rect_many.w <= pills_rect_many.x + 0.5,
        "wrapped target pills must never collide with left title column"
    );
}

#[core::prelude::v1::test]
fn owned_pages_render_cleanly_at_max_text_scale_across_compact_and_wide_viewports() {
    use crate::shell::{PluginCategory, PluginSection};
    use crate::tokens::MAX_TEXT_SCALE;

    let pages = [
        PageId::Routing,
        PageId::Plugins,
        PageId::Agents,
        PageId::Mcp,
        PageId::Skills,
        PageId::GlobalRules,
        PageId::Logs,
        PageId::Gateway,
        PageId::Settings(SettingsSection::Appearance),
        PageId::Settings(SettingsSection::Network),
        PageId::Settings(SettingsSection::General),
        PageId::Settings(SettingsSection::Sync),
        PageId::Settings(SettingsSection::About),
    ];

    for (w, h) in [(960.0_f32, 680.0_f32), (1440.0_f32, 900.0_f32)] {
        let mut off = Offscreen::new(w, h, 1.0).expect("offscreen surface");
        for (idx, page) in pages.iter().enumerate() {
            let mode = if idx % 2 == 0 {
                ThemeMode::Light
            } else {
                ThemeMode::Dark
            };
            let mut app = ShellView::new(page.clone(), mode, false).with_preview_live();
            app.text_scale = MAX_TEXT_SCALE;
            app.reduce_motion = true;
            app.theme_sync_needed = true;

            let theme = if mode == ThemeMode::Dark {
                Theme::dark()
            } else {
                Theme::light()
            };
            let mut ctx = Context::new(theme);
            ctx.frame(&mut off, &mut app);
            ctx.frame(&mut off, &mut app);
            assert!(
                !off.snapshot().pixels.is_empty(),
                "page {page:?} at {w}x{h} and MAX_TEXT_SCALE={MAX_TEXT_SCALE} must render pixels"
            );

            if *page == PageId::Plugins {
                app.open_plugins(PluginSection::Marketplace, PluginCategory::All);
                ctx.frame(&mut off, &mut app);
                ctx.frame(&mut off, &mut app);
                assert!(!off.snapshot().pixels.is_empty());
            }
        }
    }
}

fn dump_about_shot_if_requested(name: &str, snap: &cpui::Snapshot) {
    let Ok(dir) = std::env::var("ZENPIE_ABOUT_VISUAL_DUMP_DIR") else {
        return;
    };
    if dir.trim().is_empty() {
        return;
    }
    let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
    for &px in &snap.pixels {
        rgba.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8, 0xFF]);
    }
    let bmp = cpui::Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
    let png = cpui::ClipboardImage::from_bitmap(&bmp)
        .expect("png encode")
        .into_png();
    let path = std::path::PathBuf::from(dir).join(name);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&path, png).expect("write visual screenshot");
}

#[core::prelude::v1::test]
fn about_page_renders_disconnected_available_and_ready_update_notes() {
    use zenpie_x::ota::{AssetFamily, PendingManifest, PreparedUpdate};

    let fonts = crate::ui::build_font_set(None, None);
    let mut off = Offscreen::with_fonts(1440.0, 960.0, 1.0, &fonts).expect("offscreen surface");
    let mut ctx = Context::new(crate::ui::palette_to_cpui_theme(&LIGHT, true));
    ctx.set_locale(cpui::Locale::zh_cn());

    // 1. Disconnected (before local daemon finishes booting): About still renders identity, changelog, links & contributors.
    let mut disconnected = ShellView::new(
        PageId::Settings(SettingsSection::About),
        ThemeMode::Light,
        false,
    );
    disconnected.reduce_motion = true;
    ctx.frame(&mut off, &mut disconnected);
    ctx.frame(&mut off, &mut disconnected);
    assert!(!off.snapshot().pixels.is_empty());

    // 2. Available update with real GitHub Release notes (light): verify visual diff vs UpToDate.
    let mut up_to_date_app = ShellView::new(
        PageId::Settings(SettingsSection::About),
        ThemeMode::Light,
        false,
    )
    .with_preview_live();
    up_to_date_app.reduce_motion = true;
    ctx.frame(&mut off, &mut up_to_date_app);
    ctx.frame(&mut off, &mut up_to_date_app);
    let up_to_date_pixels = off.snapshot().pixels.clone();

    let mut available_app = ShellView::new(
        PageId::Settings(SettingsSection::About),
        ThemeMode::Light,
        false,
    )
    .with_preview_live();
    available_app.reduce_motion = true;
    available_app.ota_hint = Some("更新可用 v0.0.9".into());
    if let Some(live) = &mut available_app.live {
        live.ota = Some(OtaSnapshot {
            prefs: Default::default(),
            state: UpdateState::Available(ReleaseOffer {
                version: "0.0.9".into(),
                tag: "v0.0.9".into(),
                asset_name: "zenpie-v0.0.9-x86_64-pc-windows-msvc.zip".into(),
                download_url: "https://github.com/ZenAppDev/zenpie/releases/download/v0.0.9/zenpie-v0.0.9-x86_64-pc-windows-msvc.zip".into(),
                checksum_url: "https://github.com/ZenAppDev/zenpie/releases/download/v0.0.9/zenpie-v0.0.9-x86_64-pc-windows-msvc.zip.sha256".into(),
                notes_url: Some("https://github.com/ZenAppDev/zenpie/releases/tag/v0.0.9".into()),
                release_notes: Some(
                    "### Added\n\n- 设置页重构并新增「关于」子页：展示版本号、当前版本更新内容、新版本更新说明、项目地址与贡献者。\n- 软件更新支持直接展示 GitHub Release 更新正文，升级前一眼看清改了什么。\n\n### Changed\n\n- 本地存储空间与缓存清理迁移至「设置 → 日志与存储」页面。\n\n### Fixed\n\n- 修复客户端手动取消请求时流转图长时间滞留「连接中」的问题。\n\n**Full Changelog**: https://github.com/ZenAppDev/zenpie/compare/v0.0.8...v0.0.9".into(),
                ),
                is_zip: true,
                is_prerelease: false,
            }),
            topbar_hint: Some("更新可用 v0.0.9".into()),
            auto_disabled: false,
        });
    }
    ctx.frame(&mut off, &mut available_app);
    ctx.frame(&mut off, &mut available_app);
    assert_ne!(
        up_to_date_pixels,
        off.snapshot().pixels,
        "About page with available update & release notes must visually differ from UpToDate"
    );
    dump_about_shot_if_requested("after-settings-about-update-available.png", off.snapshot());

    // 3. Tall full-page render (1440x1480) to inspect all 4 cards including Project Links & Contributors.
    let mut tall_off = Offscreen::with_fonts(1440.0, 1480.0, 1.0, &fonts).expect("tall offscreen");
    ctx.frame(&mut tall_off, &mut up_to_date_app);
    ctx.frame(&mut tall_off, &mut up_to_date_app);
    assert!(!tall_off.snapshot().pixels.is_empty());
    dump_about_shot_if_requested("after-settings-about-full-light.png", tall_off.snapshot());

    // 4. Ready (staged update with persisted release_notes, dark): About renders staged notes & restart action cleanly.
    let mut ready_app = ShellView::new(
        PageId::Settings(SettingsSection::About),
        ThemeMode::Dark,
        false,
    )
    .with_preview_live();
    ready_app.reduce_motion = true;
    ready_app.ota_hint = Some("重启以更新".into());
    if let Some(live) = &mut ready_app.live {
        live.ota = Some(OtaSnapshot {
            prefs: Default::default(),
            state: UpdateState::Ready(PreparedUpdate {
                version: "0.0.9-rc.4".into(),
                manifest_path: std::path::PathBuf::from("manifest.json"),
                manifest: PendingManifest {
                    version: "0.0.9-rc.4".into(),
                    family: AssetFamily::Zenpie,
                    entries: Vec::new(),
                    relaunch_target: None,
                    relaunch_args: vec!["--gui".into()],
                    release_notes: Some(
                        "## What's Changed\n* feat(desktop): 新增关于页与更新说明展示 by @Jorben in https://github.com/ZenAppDev/zenpie/pull/150\n* feat(desktop): 将存储空间移入日志与存储页 by @MCapricorns in https://github.com/ZenAppDev/zenpie/pull/151\n\n**Full Changelog**: https://github.com/ZenAppDev/zenpie/compare/v0.0.9-rc.3...v0.0.9-rc.4".into(),
                    ),
                    notes_url: Some(
                        "https://github.com/ZenAppDev/zenpie/releases/tag/v0.0.9-rc.4".into(),
                    ),
                },
            }),
            topbar_hint: Some("重启以更新".into()),
            auto_disabled: false,
        });
    }
    let dark_palette = crate::tokens::DARK;
    let mut dark_ctx = Context::new(crate::ui::palette_to_cpui_theme(&dark_palette, true));
    dark_ctx.set_locale(cpui::Locale::zh_cn());
    dark_ctx.frame(&mut off, &mut ready_app);
    dark_ctx.frame(&mut off, &mut ready_app);
    assert!(!off.snapshot().pixels.is_empty());
    dump_about_shot_if_requested("after-settings-about-ready-dark.png", off.snapshot());
}
