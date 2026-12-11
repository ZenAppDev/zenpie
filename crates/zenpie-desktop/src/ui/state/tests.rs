use super::*;
use crate::shell::PageId;

impl LiveMatrix {
    pub(in crate::ui) fn new_for_test() -> (Self, tokio::sync::mpsc::UnboundedReceiver<Command>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let live = Self {
            tx,
            active_workspace: WorkspaceTarget::Local,
            local_inference_url: "http://127.0.0.1:3625".into(),
            workspace_servers: vec![],
            remote_probe_testing: false,
            remote_probe_result: None,
            remote_connect_busy: false,
            remote_connect_result: None,
            rows: vec![],
            agents: vec![],
            selected: BTreeMap::new(),
            drafts: BTreeMap::new(),
            skills_checked: BTreeSet::new(),
            overview: None,
            keypools: vec![],
            providers: vec![],
            provider_capabilities: vec![],
            provider_models: Default::default(),
            model_policy: Default::default(),
            web_search_policy: Default::default(),
            detailed_models: vec![],
            provider_models_refreshing: false,
            models_tab: 0,
            mcp_servers: vec![],
            reflected_tools: vec![],
            mcp_settings: serde_json::Value::Null,
            mcp_test_results: BTreeMap::new(),
            pending_delete_mcp: None,
            router_settings: serde_json::Value::Null,
            router_config: Default::default(),
            provider_std_settings: serde_json::Value::Null,
            peers: vec![],
            api_keys: vec![],
            admin_keys: vec![],
            zone_profiles: vec![],
            issued_key: None,
            logs: vec![],
            log_files: vec![],
            selected_log_file: None,
            log_tail_content: String::new(),
            log_tail_loading: false,
            traces: vec![],
            selected_trace_id: None,
            network_config: Default::default(),
            network_config_seq: 0,
            network_test_result: None,
            network_testing: false,
            provider_quotas: None,
            provider_quotas_loading: false,
            sse_connected: false,
            usage_last_refreshed: None,
            pipeline: Default::default(),
            protocol: Default::default(),
            log_filter: 0,
            autostart: false,
            ota: None,
            local_plugins: None,
            remote_catalog: None,
            catalog_syncing: false,
            storage: None,
            sync: None,
            generated_sync_key: None,
            prefs: Default::default(),
            plugin_section: PluginSection::Installed,
            installed_plugin_category: PluginCategory::All,
            marketplace_plugin_category: PluginCategory::All,
            snapshot_loaded: false,
            pending_focus_agent: None,
            pending_open_agents_md: false,
            mcp_enabled: true,
            skills_enabled: false,
            plugin_ui_cache: BTreeMap::new(),
            plugin_status_views: BTreeMap::new(),
            plugin_ui_loading: BTreeSet::new(),
            plugin_ui_errors: BTreeMap::new(),
            plugin_action_results: BTreeMap::new(),
            install_info: initial_install_info(),
            approval: None,
            pending_remove: None,
            agent_rows: vec![],
            global_rules: Default::default(),
            agent_preview: None,
            status: Status::Ok,
            message: None,
        };
        (live, rx)
    }
}

#[core::prelude::v1::test]
fn unified_diff_computes_added_removed_and_context_lines() {
    let before = "line1\nold_url = \"http://old\"\nline3\n";
    let after = "line1\nnew_url = \"http://127.0.0.1:3625\"\nline3\nextra = true\n";
    let lines = unified_diff_lines(Some(before), Some(after));
    assert!(lines.contains(&DiffLine {
        kind: DiffKind::Context,
        text: "line1".into(),
    }));
    assert!(lines.contains(&DiffLine {
        kind: DiffKind::Removed,
        text: "old_url = \"http://old\"".into(),
    }));
    assert!(lines.contains(&DiffLine {
        kind: DiffKind::Added,
        text: "new_url = \"http://127.0.0.1:3625\"".into(),
    }));
    assert!(lines.contains(&DiffLine {
        kind: DiffKind::Added,
        text: "extra = true".into(),
    }));
    assert!(unified_diff_lines(Some(after), Some(after)).is_empty());
}

#[core::prelude::v1::test]
fn live_matrix_test_constructor_starts_on_local_workspace() {
    let (live, _rx) = LiveMatrix::new_for_test();
    assert_eq!(live.active_workspace, WorkspaceTarget::Local);
    assert!(live.rows.is_empty());
}

#[core::prelude::v1::test]
fn palette_filter_matches_multi_term_case_insensitively() {
    let items = vec![
        PaletteItem {
            title: "模型供应商".into(),
            subtitle: "管理模型供应商与密钥".into(),
            keywords: "models providers keypool".into(),
            action: PaletteAction::Goto(PageId::Providers),
        },
        PaletteItem {
            title: "检查软件更新".into(),
            subtitle: "检查是否有新版 ZenPie 可用".into(),
            keywords: "ota update check".into(),
            action: PaletteAction::CheckUpdates,
        },
    ];
    assert_eq!(filter_palette_items("", &items).len(), 2);
    let hits = filter_palette_items("OTA update", &items);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].action, PaletteAction::CheckUpdates);
    assert!(filter_palette_items("nonexistent", &items).is_empty());
}

fn sample_offer(version: &str) -> zenpie_x::ota::ReleaseOffer {
    zenpie_x::ota::ReleaseOffer {
        version: version.into(),
        tag: format!("v{version}"),
        asset_name: format!("zenpie-v{version}-x86_64-pc-windows-msvc.zip"),
        download_url: format!(
            "https://github.com/ZenAppDev/zenpie/releases/download/v{version}/zenpie-v{version}-x86_64-pc-windows-msvc.zip"
        ),
        checksum_url: format!(
            "https://github.com/ZenAppDev/zenpie/releases/download/v{version}/zenpie-v{version}-x86_64-pc-windows-msvc.zip.sha256"
        ),
        notes_url: None,
        is_zip: true,
        is_prerelease: version.contains('-'),
    }
}

fn sample_prepared(version: &str) -> zenpie_x::ota::PreparedUpdate {
    zenpie_x::ota::PreparedUpdate {
        version: version.into(),
        manifest_path: std::path::PathBuf::from("manifest.json"),
        manifest: zenpie_x::ota::PendingManifest {
            version: version.into(),
            family: zenpie_x::ota::AssetFamily::Zenpie,
            entries: Vec::new(),
            relaunch_target: None,
            relaunch_args: vec!["--gui".into()],
        },
    }
}

fn snapshot(state: UpdateState, topbar_hint: Option<&str>) -> OtaSnapshot {
    OtaSnapshot {
        prefs: crate::updater::UpdatePreferences::default(),
        state,
        topbar_hint: topbar_hint.map(str::to_string),
        auto_disabled: false,
    }
}

#[core::prelude::v1::test]
fn ota_update_clears_transient_checking_message_on_resolution() {
    let mut ota_hint = None;
    let mut live_message = Some(OTA_CHECKING_MESSAGE.to_string());
    let mut live_ota = None;

    apply_ota_update(
        &mut ota_hint,
        &mut live_message,
        &mut live_ota,
        snapshot(UpdateState::Checking, None),
    );
    assert_eq!(live_message.as_deref(), Some(OTA_CHECKING_MESSAGE));

    apply_ota_update(
        &mut ota_hint,
        &mut live_message,
        &mut live_ota,
        snapshot(UpdateState::UpToDate, None),
    );
    assert_eq!(live_message, None);
    assert_eq!(ota_hint, None);

    live_message = Some(OTA_CHECKING_MESSAGE.to_string());
    apply_ota_update(
        &mut ota_hint,
        &mut live_message,
        &mut live_ota,
        snapshot(
            UpdateState::Available(sample_offer("0.4.1")),
            Some("更新可用 v0.4.1"),
        ),
    );
    assert_eq!(live_message, None);
    assert_eq!(ota_hint.as_deref(), Some("更新可用 v0.4.1"));

    live_message = Some(OTA_CHECKING_MESSAGE.to_string());
    apply_ota_update(
        &mut ota_hint,
        &mut live_message,
        &mut live_ota,
        snapshot(UpdateState::Failed("network timeout".into()), None),
    );
    assert_eq!(live_message, None);
    assert_eq!(ota_hint, None);
}

#[core::prelude::v1::test]
fn ota_update_clears_downloading_message_and_preserves_applied_notice() {
    let mut ota_hint = Some("已更新到 v0.4.1".to_string());
    let mut live_message = Some("分配已保存".to_string());
    let mut live_ota = None;

    apply_ota_update(
        &mut ota_hint,
        &mut live_message,
        &mut live_ota,
        snapshot(UpdateState::UpToDate, None),
    );
    assert_eq!(ota_hint.as_deref(), Some("已更新到 v0.4.1"));
    assert_eq!(live_message.as_deref(), Some("分配已保存"));

    live_message = Some(OTA_DOWNLOADING_MESSAGE.to_string());
    apply_ota_update(
        &mut ota_hint,
        &mut live_message,
        &mut live_ota,
        snapshot(
            UpdateState::Downloading {
                version: "0.4.2".into(),
            },
            Some("正在下载 v0.4.2…"),
        ),
    );
    assert_eq!(live_message.as_deref(), Some(OTA_DOWNLOADING_MESSAGE));
    assert_eq!(ota_hint.as_deref(), Some("正在下载 v0.4.2…"));

    apply_ota_update(
        &mut ota_hint,
        &mut live_message,
        &mut live_ota,
        snapshot(
            UpdateState::Ready(sample_prepared("0.4.2")),
            Some("重启以更新"),
        ),
    );
    assert_eq!(live_message, None);
    assert_eq!(ota_hint.as_deref(), Some("重启以更新"));
}

#[core::prelude::v1::test]
fn applied_update_notice_helper_only_dismisses_post_update_hints() {
    assert_eq!(APPLIED_NOTICE_AUTO_DISMISS, Duration::from_secs(8));

    assert!(is_applied_update_hint("已更新到 v0.4.5"));
    assert!(is_applied_update_hint("已更新到 v1.0.0-rc.1"));
    assert!(!is_applied_update_hint("更新可用 v0.4.6"));
    assert!(!is_applied_update_hint("正在下载 v0.4.6…"));
    assert!(!is_applied_update_hint("重启以更新"));
    assert!(!is_applied_update_hint(""));

    let mut hint = Some("已更新到 v0.4.5".to_string());
    assert!(dismiss_applied_ota_hint(&mut hint));
    assert_eq!(hint, None);
    assert!(!dismiss_applied_ota_hint(&mut hint));

    for actionable in ["更新可用 v0.4.6", "正在下载 v0.4.6…", "重启以更新"] {
        let mut h = Some(actionable.to_string());
        assert!(!dismiss_applied_ota_hint(&mut h));
        assert_eq!(h.as_deref(), Some(actionable));
    }

    let mut ota_hint = Some("已更新到 v0.4.5".to_string());
    let mut live_message = None;
    let mut live_ota = None;
    apply_ota_update(
        &mut ota_hint,
        &mut live_message,
        &mut live_ota,
        snapshot(UpdateState::UpToDate, None),
    );
    assert_eq!(ota_hint.as_deref(), Some("已更新到 v0.4.5"));
    assert!(dismiss_applied_ota_hint(&mut ota_hint));
    assert_eq!(ota_hint, None);

    ota_hint = Some("已更新到 v0.4.5".to_string());
    apply_ota_update(
        &mut ota_hint,
        &mut live_message,
        &mut live_ota,
        snapshot(
            UpdateState::Available(sample_offer("0.4.6")),
            Some("更新可用 v0.4.6"),
        ),
    );
    assert!(!dismiss_applied_ota_hint(&mut ota_hint));
    assert_eq!(ota_hint.as_deref(), Some("更新可用 v0.4.6"));
}

#[core::prelude::v1::test]
fn startup_recovery_clears_stale_boot_error_but_preserves_post_connect_errors() {
    let mut status = Status::Idle;
    let mut message = Some("正在连接本地服务…".into());
    recover_startup_connection_status(&mut status, &mut message, false);
    assert_eq!(status, Status::Ok);
    assert_eq!(message, None);

    let mut status = Status::Error;
    let mut message = Some("本地服务未就绪".into());
    recover_startup_connection_status(&mut status, &mut message, false);
    assert_eq!(status, Status::Ok);
    assert_eq!(message, None);

    let mut status = Status::Error;
    let mut message = Some("保存供应商配置失败".into());
    recover_startup_connection_status(&mut status, &mut message, true);
    assert_eq!(status, Status::Ok);
    assert_eq!(message.as_deref(), Some("保存供应商配置失败"));
}

#[core::prelude::v1::test]
fn with_preview_live_renders_all_live_pages_offscreen() {
    use cpui::{Context, Offscreen, Theme};

    use crate::shell::SettingsSection;
    use crate::tokens::ThemeMode;

    let cases = [
        (PageId::Overview, false),
        (PageId::Agents, false),
        (PageId::Agents, true),
        (PageId::Mcp, false),
        (PageId::Skills, false),
        (PageId::Providers, false),
        (PageId::Routing, false),
        (PageId::Gateway, false),
        (PageId::Usage, false),
        (PageId::Requests, false),
        (PageId::Requests, true),
        (PageId::Logs, false),
        (PageId::Plugins, false),
        (PageId::Plugins, true),
        (PageId::Settings(SettingsSection::Appearance), false),
        (PageId::Settings(SettingsSection::Network), false),
        (PageId::Settings(SettingsSection::General), false),
        (PageId::Settings(SettingsSection::Sync), false),
        (PageId::Settings(SettingsSection::Storage), false),
    ];

    let mut target = Offscreen::new(1240.0, 800.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());

    for (page, drawer) in cases {
        let mut shell = ShellView::new(page.clone(), ThemeMode::Light, drawer).with_preview_live();
        assert!(shell.live.is_some(), "live fixture missing for {page:?}");
        assert!(shell.is_mcp_enabled(), "mcp_enabled should be true");
        assert!(shell.is_skills_enabled(), "skills_enabled should be true");
        ctx.frame(&mut target, &mut shell);
        ctx.frame(&mut target, &mut shell);
        assert!(
            !target.snapshot().pixels.is_empty(),
            "empty render for {page:?} (drawer={drawer})"
        );
    }
}
