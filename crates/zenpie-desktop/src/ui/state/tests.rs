use super::*;
use crate::shell::PageId;
use zenpie_x::ota::UpdateState;

impl LiveMatrix {
    pub(in crate::ui) fn new_for_test() -> (Self, tokio::sync::mpsc::UnboundedReceiver<Command>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let live = Self {
            tx,
            active_workspace: WorkspaceTarget::Local,
            local_inference_url: "http://127.0.0.1:3625".into(),
            local_connection: InstanceConnectionState::Running,
            local_version: Some(env!("CARGO_PKG_VERSION").into()),
            remote_connection: InstanceConnectionState::Running,
            workspace_servers: vec![],
            remote_probe_testing: false,
            remote_probe_result: None,
            remote_connect_busy: false,
            remote_connect_result: None,
            rows: vec![],
            agents: vec![],
            selected: BTreeMap::new(),
            drafts: BTreeMap::new(),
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
            router_status: None,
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
            usage: usage_state::LiveUsageState::default(),
            network_config: Default::default(),
            network_config_seq: 0,
            network_test_result: None,
            network_testing: false,
            provider_quotas: None,
            provider_quotas_fetched_at: None,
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
            batch_updating_plugins: false,
            storage: None,
            sync: None,
            generated_sync_key: None,
            prefs: Default::default(),
            plugin_section: PluginSection::Installed,
            installed_plugin_category: PluginCategory::All,
            marketplace_plugin_category: PluginCategory::All,
            snapshot_loaded: false,
            pending_focus_agent: None,
            mcp_enabled: true,
            skills_enabled: false,
            plugin_ui_cache: BTreeMap::new(),
            plugin_status_views: BTreeMap::new(),
            plugin_ui_loading: BTreeSet::new(),
            plugin_ui_errors: BTreeMap::new(),
            plugin_action_results: BTreeMap::new(),
            plugin_action_latest: BTreeMap::new(),
            plugin_action_running: BTreeMap::new(),
            mcp_curated_meta: crate::matrix::catalog::McpCuratedCatalogMeta::default(),
            mcp_curated_meta_plugin: None,
            skills_curated_meta: crate::matrix::skills_catalog::SkillsCuratedCatalogMeta::default(),
            skills_curated_meta_plugin: None,
            protocol_catalog: None,
            protocol_snippets: None,
            protocol_meta_plugin: None,
            custom_provider_presets: None,
            custom_provider_presets_plugin: None,
            meta_requests_sent: std::sync::Mutex::new(BTreeSet::new()),
            install_info: initial_install_info(),
            approval: None,
            approval_request_seq: 0,
            pending_remove: None,
            agent_rows: vec![],
            global_rules: Default::default(),
            agent_preview: None,
            agent_pending_changes: BTreeMap::new(),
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
        release_notes: None,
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
            release_notes: None,
            notes_url: None,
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
        (PageId::AgentDefaults, false),
        (PageId::GlobalRules, false),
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
        (PageId::Settings(SettingsSection::RemoteServers), false),
        (PageId::Settings(SettingsSection::About), false),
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

#[core::prelude::v1::test]
fn approval_loading_survives_background_notice_and_clears_on_workspace_switch() {
    use crate::plugins::PluginHost;
    use crate::session::{Update, WorkspaceTarget};
    use crate::tokens::ThemeMode;
    use crate::ui::state::{ApprovalLoadingContext, ApprovalModalState};

    let mut shell = ShellView::new(PageId::Plugins, ThemeMode::Light, false);
    let (live, _rx) = LiveMatrix::new_for_test();
    shell.live = Some(live);
    shell.live.as_mut().expect("live").approval =
        Some(ApprovalModalState::Loading(ApprovalLoadingContext {
            request_id: 7,
            plugin_id: "tools-doctor".into(),
            display_name: "配置诊断助手".into(),
            description: Some("快速巡检本地配置".into()),
            target_version: Some("1.2.0".into()),
            source: Some("official".into()),
            host: PluginHost::Gateway,
        }));

    // Unrelated background notice (e.g. OTA or safe update toast) must NOT dismiss Loading skeleton
    shell.apply_session_update(Update::Notice("后台常规插件检查完成".into()));
    assert!(
        matches!(
            shell.live.as_ref().expect("live").approval,
            Some(ApprovalModalState::Loading(ref ctx)) if ctx.request_id == 7
        ),
        "background Notice must preserve active Loading approval modal"
    );

    // Switching workspace must clear the approval modal so stale remote/local preview cannot leak
    shell.apply_session_update(Update::WorkspaceState {
        active: WorkspaceTarget::Remote("srv-1".into()),
        local_inference_url: "http://127.0.0.1:3625".into(),
        servers: Vec::new(),
    });
    assert!(
        shell.live.as_ref().expect("live").approval.is_none(),
        "workspace switch must dismiss in-flight approval modal"
    );
}

#[core::prelude::v1::test]
fn approval_modal_dispatches_install_only_and_install_and_enable_flags() {
    use cpui::{Context, Offscreen, Theme};
    use zenpie_api::{CapabilityDiff, PluginUpdateDiff};

    use crate::plugins::{ApprovalDialogModel, PluginHost};
    use crate::session::Command;
    use crate::tokens::ThemeMode;
    use crate::ui::state::ApprovalModalState;

    let make_dialog = || {
        ApprovalDialogModel::from_diff(
            PluginUpdateDiff {
                id: "tools-doctor".into(),
                repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
                from_version: None,
                to_version: "1.2.0".into(),
                old_combined_sha256: None,
                new_combined_sha256: "combined-sha".into(),
                package_sha256: "pkg-sha".into(),
                capabilities: serde_json::Value::Null,
                kind: "wasm".into(),
                kind_escalated: false,
                added: CapabilityDiff::default(),
                requires_individual_confirmation: false,
            },
            PluginHost::Gateway,
        )
    };

    let mut shell = ShellView::new(PageId::Plugins, ThemeMode::Light, false);
    let (live, mut rx) = LiveMatrix::new_for_test();
    shell.live = Some(live);
    let mut target = Offscreen::new(1180.0, 760.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());

    let click_rect =
        |ctx: &mut Context, target: &mut Offscreen, shell: &mut ShellView, sel: &str| {
            let rect = shell
                .plugin_debug_bounds(sel)
                .unwrap_or_else(|| panic!("missing selector `{sel}`"));
            let cx = rect.x + rect.w * 0.5;
            let cy = rect.y + rect.h * 0.5;
            ctx.input.pointer = Some((cx, cy));
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(target, shell);
            ctx.input.pointer = Some((cx, cy));
            ctx.input.down = false;
            ctx.input.released = true;
            ctx.frame(target, shell);
            ctx.frame(target, shell);
        };

    // 1. 「仅安装」dispatches ConfirmApply { enable_after_install: false }
    shell.live.as_mut().expect("live").approval = Some(ApprovalModalState::Ready(make_dialog()));
    ctx.frame(&mut target, &mut shell);
    ctx.frame(&mut target, &mut shell);
    while rx.try_recv().is_ok() {}
    click_rect(
        &mut ctx,
        &mut target,
        &mut shell,
        "approval-modal-install-only",
    );
    let mut saw_install_only = false;
    while let Ok(cmd) = rx.try_recv() {
        if matches!(
            cmd,
            Command::ConfirmApply {
                enable_after_install: false,
                ..
            }
        ) {
            saw_install_only = true;
        }
    }
    assert!(
        saw_install_only,
        "clicking 仅安装 must send ConfirmApply with enable_after_install: false"
    );

    // 2. 「安装并启用」dispatches ConfirmApply { enable_after_install: true }
    shell.live.as_mut().expect("live").approval = Some(ApprovalModalState::Ready(make_dialog()));
    ctx.frame(&mut target, &mut shell);
    ctx.frame(&mut target, &mut shell);
    while rx.try_recv().is_ok() {}
    click_rect(&mut ctx, &mut target, &mut shell, "approval-modal-confirm");
    let mut saw_install_enable = false;
    while let Ok(cmd) = rx.try_recv() {
        if matches!(
            cmd,
            Command::ConfirmApply {
                enable_after_install: true,
                ..
            }
        ) {
            saw_install_enable = true;
        }
    }
    assert!(
        saw_install_enable,
        "clicking 安装并启用 must send ConfirmApply with enable_after_install: true"
    );
}

#[core::prelude::v1::test]
fn navigating_to_usage_or_overview_uses_60s_quota_cache() {
    use zenpie_api::ProviderQuotaResponse;

    use crate::session::Command;
    use crate::tokens::ThemeMode;

    let mut shell = ShellView::new(PageId::Providers, ThemeMode::Light, false);
    let (live, mut rx) = LiveMatrix::new_for_test();
    shell.live = Some(live);

    // 1. Cold cache: entering Usage triggers cached EnsureProviderQuotasFresh (not forced).
    shell.navigate_to(PageId::Usage);
    let cmds: Vec<Command> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        cmds.iter()
            .any(|c| matches!(c, Command::EnsureProviderQuotasFresh)),
        "cold cache on Usage entry should request EnsureProviderQuotasFresh, got {cmds:?}"
    );
    assert!(
        !cmds
            .iter()
            .any(|c| matches!(c, Command::RefreshProviderQuotas)),
        "page navigation must never trigger manual force RefreshProviderQuotas"
    );

    // 2. Fresh cache (< 60s): switching Overview <-> Usage skips refetch completely.
    let now = zenpie_x::now_unix_secs();
    if let Some(live) = shell.live.as_mut() {
        live.provider_quotas = Some(ProviderQuotaResponse {
            fetched_at: now,
            entries: Vec::new(),
        });
        live.provider_quotas_fetched_at = Some(now);
    }
    shell.navigate_to(PageId::Overview);
    shell.navigate_to(PageId::Usage);
    let fresh_cmds: Vec<Command> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        !fresh_cmds.iter().any(|c| matches!(
            c,
            Command::EnsureProviderQuotasFresh | Command::RefreshProviderQuotas
        )),
        "fresh (<60s) quota cache must skip refetch on tab switches, got {fresh_cmds:?}"
    );

    // 3. Stale cache (>= 60s): entering Usage triggers EnsureProviderQuotasFresh again.
    if let Some(live) = shell.live.as_mut() {
        live.provider_quotas_fetched_at = Some(now.saturating_sub(65));
    }
    shell.navigate_to(PageId::Usage);
    let stale_cmds: Vec<Command> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        stale_cmds
            .iter()
            .any(|c| matches!(c, Command::EnsureProviderQuotasFresh)),
        "stale (>=60s) quota cache must trigger EnsureProviderQuotasFresh, got {stale_cmds:?}"
    );
}

#[core::prelude::v1::test]
fn opening_models_agents_or_provider_tools_views_triggers_swr_models_fresh() {
    use std::collections::BTreeMap;

    use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
    use crate::session::Command;
    use crate::shell::CapabilityPlugin;
    use crate::tokens::ThemeMode;
    use zenpie_decl::PageLayout;

    let mut shell = ShellView::new(PageId::Overview, ThemeMode::Light, false);
    shell.capabilities = vec![
        CapabilityPlugin {
            plugin_id: "catalog-tools".into(),
            label: "Model Catalog".into(),
            slot: "tools".into(),
            layout: PageLayout::GridCards,
        },
        CapabilityPlugin {
            plugin_id: "mcp-extra".into(),
            label: "MCP Extra".into(),
            slot: "mcp".into(),
            layout: PageLayout::MasterDetail,
        },
    ];
    let (mut live, mut rx) = LiveMatrix::new_for_test();
    let make_row = |id: &str, slot: &str, active: bool, enabled: bool| InstalledPluginRow {
        id: id.into(),
        name: id.into(),
        version: "1.0.0".into(),
        kind: "wasm".into(),
        slots: vec![slot.into()],
        host: PluginHost::Gateway,
        source: "official".into(),
        enabled,
        active,
        state_label: if active { "已激活" } else { "未启用" }.into(),
        sha256: None,
        update: None,
        can_rollback: false,
        pinned: false,
        pending_reasons: Vec::new(),
        capabilities: serde_json::Value::Null,
    };
    live.local_plugins = Some(LocalPluginsSnapshot {
        installed: vec![
            make_row("catalog-tools", "tools", true, true),
            make_row("provider-demo", "provider", true, true),
            make_row("tools-disabled", "tools", false, false),
            make_row("observer-demo", "observer", true, true),
        ],
        exclusive_slots: Vec::new(),
        update_count: 0,
        diagnostics: BTreeMap::new(),
        descriptions: BTreeMap::new(),
        icons: BTreeMap::new(),
    });
    shell.live = Some(live);

    for page in [
        PageId::Providers,
        PageId::Routing,
        PageId::Agents,
        PageId::AgentDefaults,
        PageId::Capability("catalog-tools".into()),
    ] {
        shell.navigate_to(page.clone());
        let cmds: Vec<Command> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(
            cmds.iter()
                .any(|c| matches!(c, Command::EnsureProviderModelsFresh)),
            "entering {page:?} should dispatch EnsureProviderModelsFresh, got {cmds:?}"
        );
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, Command::RefreshProviderModels { .. })),
            "entering {page:?} must never dispatch manual force RefreshProviderModels"
        );
    }

    for page in [PageId::Logs, PageId::Capability("mcp-extra".into())] {
        shell.navigate_to(page.clone());
        let cmds: Vec<Command> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, Command::EnsureProviderModelsFresh)),
            "entering unrelated {page:?} should not dispatch EnsureProviderModelsFresh, got {cmds:?}"
        );
    }

    for pid in ["catalog-tools", "provider-demo"] {
        shell.open_plugin_inspector(pid.into());
        let cmds: Vec<Command> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(
            cmds.iter()
                .any(|c| matches!(c, Command::EnsureProviderModelsFresh)),
            "opening inspector for active {pid} should dispatch EnsureProviderModelsFresh, got {cmds:?}"
        );
    }

    for pid in ["tools-disabled", "observer-demo"] {
        shell.open_plugin_inspector(pid.into());
        let cmds: Vec<Command> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, Command::EnsureProviderModelsFresh)),
            "opening inspector for {pid} should not dispatch EnsureProviderModelsFresh, got {cmds:?}"
        );
    }
}

#[core::prelude::v1::test]
fn live_usage_state_reconciles_inflight_prevents_resurrection_and_filters_mcp_noise() {
    use zenpie_api::{FlowMetricsDto, InFlightRequest, RequestPhase};

    use crate::federation::TraceRow;
    use crate::session::{Update, WorkspaceTarget};
    use crate::tokens::ThemeMode;

    let mut shell = ShellView::new(PageId::Overview, ThemeMode::Light, false);
    let (live, _rx) = LiveMatrix::new_for_test();
    shell.live = Some(live);

    // 1. Routing -> Thinking upgrades metadata and refuses regression back to Routing or provider=None.
    shell.apply_session_update(Update::RequestPhaseEvent(InFlightRequest {
        request_id: "req_1".into(),
        kind: "inference".into(),
        agent: Some("demo-agent".into()),
        provider: None,
        model: Some("model-v4".into()),
        phase: RequestPhase::Routing,
        started_at_ms: 1_000,
        phase_since_ms: 1_000,
        ..InFlightRequest::default()
    }));
    shell.apply_session_update(Update::RequestPhaseEvent(InFlightRequest {
        request_id: "req_1".into(),
        kind: "inference".into(),
        agent: Some("demo-agent".into()),
        provider: Some("opendesign".into()),
        model: Some("model-v4".into()),
        phase: RequestPhase::Thinking,
        started_at_ms: 1_000,
        phase_since_ms: 1_200,
        ..InFlightRequest::default()
    }));
    shell.apply_session_update(Update::InFlightSnapshot(vec![InFlightRequest {
        request_id: "req_1".into(),
        kind: "inference".into(),
        agent: None,
        provider: None,
        model: None,
        phase: RequestPhase::Routing,
        started_at_ms: 1_000,
        phase_since_ms: 1_000,
        ..InFlightRequest::default()
    }]));
    {
        let usage = &shell.live.as_ref().expect("live").usage;
        assert_eq!(usage.inflight.len(), 1);
        assert_eq!(usage.inflight[0].phase, RequestPhase::Thinking);
        assert_eq!(usage.inflight[0].provider.as_deref(), Some("opendesign"));
        assert_eq!(usage.inflight[0].agent.as_deref(), Some("demo-agent"));
    }

    // 2. Terminal event removes flight, preserves metadata, and blocks stale snapshot / late SSE resurrection.
    shell.apply_session_update(Update::RequestPhaseEvent(InFlightRequest {
        request_id: "req_1".into(),
        kind: "inference".into(),
        phase: RequestPhase::Completed,
        ..InFlightRequest::default()
    }));
    shell.apply_session_update(Update::InFlightSnapshot(vec![InFlightRequest {
        request_id: "req_1".into(),
        kind: "inference".into(),
        provider: Some("opendesign".into()),
        phase: RequestPhase::Thinking,
        ..InFlightRequest::default()
    }]));
    shell.apply_session_update(Update::RequestPhaseEvent(InFlightRequest {
        request_id: "req_1".into(),
        kind: "inference".into(),
        provider: Some("opendesign".into()),
        phase: RequestPhase::Answering,
        ..InFlightRequest::default()
    }));
    {
        let usage = &shell.live.as_ref().expect("live").usage;
        assert!(usage.inflight.is_empty());
        assert_eq!(usage.recent_terminal.len(), 1);
        assert_eq!(
            usage.recent_terminal[0].req.provider.as_deref(),
            Some("opendesign")
        );
    }

    // 3. MCP noise is ignored, while a real MCP tool call is tracked and cleanly removed even by a bare terminal event.
    shell.apply_session_update(Update::RequestPhaseEvent(InFlightRequest {
        request_id: "mcp_noise".into(),
        kind: "mcp".into(),
        provider: Some("mcp".into()),
        model: Some("tool:hub::zenpie_find_tools".into()),
        phase: RequestPhase::ToolCalling,
        ..InFlightRequest::default()
    }));
    shell.apply_session_update(Update::RequestPhaseEvent(InFlightRequest {
        request_id: "mcp_real".into(),
        kind: "mcp".into(),
        agent: Some("demo-agent".into()),
        provider: Some("mcp".into()),
        model: Some("tool:mcp-search::web_search".into()),
        active_tool: Some("tool:mcp-search::web_search".into()),
        phase: RequestPhase::ToolCalling,
        ..InFlightRequest::default()
    }));
    assert_eq!(shell.live.as_ref().expect("live").usage.inflight.len(), 1);
    assert_eq!(
        shell.live.as_ref().expect("live").usage.inflight[0].request_id,
        "mcp_real"
    );
    shell.apply_session_update(Update::RequestPhaseEvent(InFlightRequest {
        request_id: "mcp_real".into(),
        kind: "mcp".into(),
        phase: RequestPhase::Completed,
        ..InFlightRequest::default()
    }));
    assert!(shell.live.as_ref().expect("live").usage.inflight.is_empty());

    // 4. `Update::Traces` prunes any active flight whose request_id already landed in history.
    shell.apply_session_update(Update::RequestPhaseEvent(InFlightRequest {
        request_id: "req_missed_done".into(),
        kind: "inference".into(),
        provider: Some("opendesign".into()),
        phase: RequestPhase::Routing,
        ..InFlightRequest::default()
    }));
    shell.apply_session_update(Update::Traces(vec![TraceRow {
        request_id: "req_missed_done".into(),
        status: 200,
        ..TraceRow::default()
    }]));
    assert!(shell.live.as_ref().expect("live").usage.inflight.is_empty());

    // 5. SSE disconnect and workspace switch both clear in-flight state.
    shell.apply_session_update(Update::RequestPhaseEvent(InFlightRequest {
        request_id: "req_disconnect".into(),
        kind: "inference".into(),
        phase: RequestPhase::Routing,
        ..InFlightRequest::default()
    }));
    shell.apply_session_update(Update::SseConnected(false));
    assert!(shell.live.as_ref().expect("live").usage.inflight.is_empty());

    shell.apply_session_update(Update::RequestPhaseEvent(InFlightRequest {
        request_id: "req_ws".into(),
        kind: "inference".into(),
        phase: RequestPhase::Thinking,
        ..InFlightRequest::default()
    }));
    shell.live.as_mut().expect("live").usage.flow_metrics = Some(FlowMetricsDto::default());
    shell.apply_session_update(Update::WorkspaceState {
        active: WorkspaceTarget::Remote("remote-1".into()),
        local_inference_url: String::new(),
        servers: Vec::new(),
    });
    let usage = &shell.live.as_ref().expect("live").usage;
    assert!(usage.inflight.is_empty());
    assert!(usage.recent_terminal.is_empty());
    assert!(usage.flow_metrics.is_none());
}

#[core::prelude::v1::test]
fn instance_connection_state_stays_consistent_and_isolated_from_action_errors() {
    use zenpie_api::{NetworkZone, Status as GatewayStatus};

    use crate::pages::Status;
    use crate::session::{
        InstanceConnectionState, LiveOverview, Update, WorkspaceServerSummary, WorkspaceTarget,
    };
    use crate::tokens::ThemeMode;

    let mut shell = ShellView::new(PageId::Overview, ThemeMode::Light, false);
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.local_connection = InstanceConnectionState::Connecting;
    live.local_version = None;
    live.status = Status::Idle;
    shell.live = Some(live);

    assert_eq!(
        shell.live.as_ref().expect("live").active_connection(),
        InstanceConnectionState::Connecting
    );
    assert_eq!(shell.gateway_endpoint_and_status().1, Status::Idle);

    // 1. Startup daemon failure transitions both TopBar and WorkspacePopover source to Disconnected.
    shell.apply_session_update(Update::LocalServiceState {
        state: InstanceConnectionState::Disconnected,
        version: None,
    });
    shell.apply_session_update(Update::Error(
        "本地服务暂未就绪，正在自动重试：Address already in use".into(),
    ));
    let l = shell.live.as_ref().expect("live");
    assert_eq!(l.local_connection, InstanceConnectionState::Disconnected);
    assert_eq!(l.local_connection.status(), Status::Error);
    assert_eq!(l.local_connection.label(), "未连接");
    assert_eq!(l.local_version, None);
    assert_eq!(shell.gateway_endpoint_and_status().1, Status::Error);

    // 2. Overview recovery marks local service Running and populates actual daemon version.
    shell.apply_session_update(Update::Overview(LiveOverview {
        status: GatewayStatus {
            version: "0.0.9-rc.3".into(),
            instance_id: "inst_local".into(),
            zone: NetworkZone::Local,
            federation_protocol_version: 1,
            inference_addr: "127.0.0.1:3625".into(),
            admin_addr: "127.0.0.1:3626".into(),
            uptime_secs: 12,
            safe_mode: false,
            revision: 1,
            mcp_enabled: true,
            skills_enabled: true,
            web_search_mode: zenpie_api::WebSearchMode::Off,
            active_requests: 0,
            idle_secs: 0,
        },
        agent_count: 0,
        pool_count: 0,
        key_count: 0,
        healthy_keys: 0,
    }));
    let l = shell.live.as_ref().expect("live");
    assert_eq!(l.local_connection, InstanceConnectionState::Running);
    assert_eq!(l.local_connection.status(), Status::Ok);
    assert_eq!(l.local_connection.label(), "运行中");
    assert_eq!(l.local_version.as_deref(), Some("0.0.9-rc.3"));
    assert_eq!(shell.gateway_endpoint_and_status().1, Status::Ok);

    // 3. Unrelated business error updates toast/action status without poisoning instance health.
    shell.apply_session_update(Update::Error("清理失效链接仅适用于本机工作区".into()));
    let l = shell.live.as_ref().expect("live");
    assert_eq!(l.status, Status::Error);
    assert_eq!(l.local_connection, InstanceConnectionState::Running);
    assert_eq!(shell.gateway_endpoint_and_status().1, Status::Ok);

    // 4. Manual ShutdownDaemon marks local service Stopped even when followed by a Notice toast.
    shell.apply_session_update(Update::LocalServiceState {
        state: InstanceConnectionState::Stopped,
        version: Some("0.0.9-rc.3".into()),
    });
    shell.apply_session_update(Update::Notice("本地服务已停止".into()));
    let l = shell.live.as_ref().expect("live");
    assert_eq!(l.status, Status::Ok);
    assert_eq!(l.local_connection, InstanceConnectionState::Stopped);
    assert_eq!(l.local_connection.status(), Status::Idle);
    assert_eq!(l.local_connection.label(), "已停止");

    // 5. Remote workspace disconnect updates both remote_connection and server list online flag.
    shell.apply_session_update(Update::WorkspaceState {
        active: WorkspaceTarget::Remote("srv-prod".into()),
        local_inference_url: "http://127.0.0.1:3625".into(),
        servers: vec![WorkspaceServerSummary {
            id: "srv-prod".into(),
            name: "Prod Node".into(),
            zone: NetworkZone::Intranet,
            inference_url: "http://10.0.0.2:3625".into(),
            admin_url: Some("http://10.0.0.2:3626".into()),
            manageable: true,
            online: Some(true),
            latency_ms: Some(8),
            version: Some("0.0.9-rc.3".into()),
            last_error: None,
        }],
    });
    assert_eq!(
        shell.live.as_ref().expect("live").active_connection(),
        InstanceConnectionState::Running
    );
    shell.apply_session_update(Update::ActiveConnectionLost);
    let l = shell.live.as_ref().expect("live");
    assert_eq!(l.active_connection(), InstanceConnectionState::Disconnected);
    assert_eq!(l.workspace_servers[0].online, Some(false));
    assert_eq!(l.local_connection, InstanceConnectionState::Stopped);
}

#[core::prelude::v1::test]
fn switching_to_remote_defaults_to_overview_and_blocks_local_only_pages() {
    use cpui::{Context, Offscreen, Theme};

    use crate::session::{Update, WorkspaceTarget};
    use crate::shell::{CapabilityPlugin, PageId};
    use crate::tokens::ThemeMode;
    use crate::ui::state::PaletteAction;
    use zenpie_decl::PageLayout;

    let mut shell = ShellView::new(PageId::Providers, ThemeMode::Light, false);
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.mcp_enabled = true;
    live.skills_enabled = true;
    shell.capabilities = vec![
        CapabilityPlugin {
            plugin_id: "mcp-hub".into(),
            slot: "mcp".into(),
            label: "MCPs".into(),
            layout: PageLayout::MasterDetail,
        },
        CapabilityPlugin {
            plugin_id: "skills-hub".into(),
            slot: "skills".into(),
            label: "技能库".into(),
            layout: PageLayout::MasterDetail,
        },
        CapabilityPlugin {
            plugin_id: "translate-hub".into(),
            slot: "translate".into(),
            label: "翻译".into(),
            layout: PageLayout::MasterDetail,
        },
    ];
    shell.live = Some(live);
    shell.rebuild_nav();
    assert_eq!(shell.current_page(), PageId::Providers);

    // 1. Switching from Local -> Remote A always lands on Overview and collapses Settings.
    shell
        .expanded_groups
        .insert(crate::shell::NavGroupId::Settings);
    shell.apply_session_update(Update::WorkspaceState {
        active: WorkspaceTarget::Remote("srv-a".into()),
        local_inference_url: "http://127.0.0.1:3625".into(),
        servers: Vec::new(),
    });
    assert_eq!(shell.current_page(), PageId::Overview);
    assert!(
        !shell
            .expanded_groups
            .contains(&crate::shell::NavGroupId::Settings),
        "switching to remote must collapse Settings group by default"
    );

    // 2. Navigating to remote-compatible pages works, and periodic WorkspaceState refresh
    //    for the same remote target keeps the current page.
    shell.goto(PageId::Providers);
    assert_eq!(shell.current_page(), PageId::Providers);
    shell.apply_session_update(Update::WorkspaceState {
        active: WorkspaceTarget::Remote("srv-a".into()),
        local_inference_url: "http://127.0.0.1:3625".into(),
        servers: Vec::new(),
    });
    assert_eq!(shell.current_page(), PageId::Providers);

    // 3. While managing a remote instance, local-only pages under AI 工具 / 工具与技能 / local Settings cannot be entered.
    for blocked in [
        PageId::Agents,
        PageId::AgentDefaults,
        PageId::Mcp,
        PageId::Skills,
        PageId::GlobalRules,
        PageId::Capability("translate-hub".into()),
        PageId::Settings(crate::shell::SettingsSection::Appearance),
        PageId::Settings(crate::shell::SettingsSection::General),
        PageId::Settings(crate::shell::SettingsSection::RemoteServers),
        PageId::Settings(crate::shell::SettingsSection::About),
    ] {
        shell.goto(blocked.clone());
        assert_eq!(
            shell.current_page(),
            PageId::Providers,
            "remote workspace must reject navigating to {blocked:?}"
        );
    }

    // Remote-compatible settings sub-pages remain reachable.
    for allowed in [
        PageId::Settings(crate::shell::SettingsSection::Network),
        PageId::Settings(crate::shell::SettingsSection::Sync),
        PageId::Logs,
    ] {
        shell.goto(allowed.clone());
        assert_eq!(
            shell.current_page(),
            allowed,
            "remote workspace must allow navigating to {allowed:?}"
        );
    }

    // 4. Command palette omits local-only pages and new remote pairing while managing a remote instance.
    let remote_palette = shell.command_palette_items();
    assert!(
        !remote_palette
            .iter()
            .any(|item| matches!(&item.action, PaletteAction::Goto(p) if p.is_local_only())),
        "remote command palette must not offer local-only pages"
    );
    assert!(
        !remote_palette
            .iter()
            .any(|item| matches!(&item.action, PaletteAction::OpenRemotePairing(_))),
        "remote command palette must not offer creating new remote server connections"
    );
    shell.open_remote_pairing_sheet(None);
    assert!(
        !shell.remote_sheet_open,
        "remote workspace must not open remote pairing sheet"
    );

    // 5. Switching from Remote A -> Remote B also defaults to Overview.
    shell.apply_session_update(Update::WorkspaceState {
        active: WorkspaceTarget::Remote("srv-b".into()),
        local_inference_url: "http://127.0.0.1:3625".into(),
        servers: Vec::new(),
    });
    assert_eq!(shell.current_page(), PageId::Overview);

    // 6. Offscreen render of both expanded (including Settings -> 常规与托盘) and collapsed remote sidebar succeeds cleanly.
    shell
        .expanded_groups
        .insert(crate::shell::NavGroupId::Settings);
    let mut off = Offscreen::new(1120.0, 720.0, 1.0).expect("offscreen renderer");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    assert!(!off.snapshot().pixels.is_empty());
    shell.sidebar_collapsed = true;
    ctx.frame(&mut off, &mut shell);
    assert!(!off.snapshot().pixels.is_empty());

    // 7. Switching back to Local re-enables navigation to AI 工具 and 工具与技能 pages.
    shell.apply_session_update(Update::WorkspaceState {
        active: WorkspaceTarget::Local,
        local_inference_url: "http://127.0.0.1:3625".into(),
        servers: Vec::new(),
    });
    shell.goto(PageId::Agents);
    assert_eq!(shell.current_page(), PageId::Agents);
    shell.goto(PageId::GlobalRules);
    assert_eq!(shell.current_page(), PageId::GlobalRules);
    let local_palette = shell.command_palette_items();
    assert!(
        local_palette
            .iter()
            .any(|item| matches!(&item.action, PaletteAction::Goto(PageId::Agents)))
    );
    assert!(
        local_palette
            .iter()
            .any(|item| matches!(&item.action, PaletteAction::Goto(PageId::GlobalRules)))
    );
}
