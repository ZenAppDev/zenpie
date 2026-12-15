//! 无头 CPUI 交互集成测试：插件市场「查看并安装」即开骨架屏与重试/取消、
//! 已安装插件整行点击打开抽屉、主标题刷新按钮、「管理插件源」520px 滑出抽屉及筛选栏右侧开关对齐。

use cpui::{Context, Offscreen, Theme};
use serde_json::Value;
use zenpie_api::{
    CapabilityDiff, PluginUpdateDiff, PluginUpdateStatus, RegistryEntryInfo, RegistrySlot,
};
use zenpie_desktop::plugins::{
    ApprovalDialogModel, CatalogPluginRow, InstalledPluginRow, LocalPluginsSnapshot,
    PluginDispatchedEvent, PluginDrawerRequest, PluginDrawerResponse, PluginHost, PluginSessionTap,
    RemoteCatalogSnapshot,
};
use zenpie_desktop::shell::{PageId, PluginCategory, PluginSection};
use zenpie_desktop::tokens::ThemeMode;
use zenpie_desktop::ui::ShellView;

struct TestHarness {
    target: Offscreen,
    ctx: Context,
    shell: ShellView,
}

impl TestHarness {
    fn new() -> (Self, PluginSessionTap) {
        let mut shell = ShellView::new(PageId::Plugins, ThemeMode::Light, false);
        shell.set_reduce_motion_for_test(true);
        let tap = shell.connect_plugin_test_tap();
        let target = Offscreen::new(1180.0, 760.0, 1.0).expect("offscreen");
        let ctx = Context::new(Theme::light());
        (Self { target, ctx, shell }, tap)
    }

    fn draw(&mut self) {
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.shell.pump_plugin_test_tap();
    }

    fn click_at(&mut self, cx: f32, cy: f32) {
        self.ctx.input.pointer = Some((cx, cy));
        self.ctx.input.pressed = true;
        self.ctx.input.down = true;
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.ctx.input.pointer = Some((cx, cy));
        self.ctx.input.down = false;
        self.ctx.input.released = true;
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.draw();
    }

    fn click_bounds(&mut self, selector: &str) {
        let rect = self
            .shell
            .plugin_debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing plugin_debug_bounds for `{selector}`"));
        assert!(
            rect.w > 0.0 && rect.h > 0.0,
            "selector `{selector}` has zero size: {rect:?}"
        );
        self.click_at(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
    }
}

fn sample_installed(id: &str, name: &str, slot: &str) -> InstalledPluginRow {
    let slots = vec![slot.to_string()];
    InstalledPluginRow {
        id: id.into(),
        name: name.into(),
        version: "1.0.0".into(),
        kind: "wasm".into(),
        host: PluginHost::for_slots(&slots),
        slots,
        source: "official".into(),
        enabled: true,
        active: true,
        state_label: "已激活".into(),
        sha256: None,
        update: None,
        can_rollback: false,
        pinned: false,
        pending_reasons: Vec::new(),
        capabilities: Value::Null,
    }
}

fn sample_approval_dialog(plugin_id: &str, version: &str) -> ApprovalDialogModel {
    ApprovalDialogModel::from_diff(
        PluginUpdateDiff {
            id: plugin_id.into(),
            repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
            from_version: None,
            to_version: version.into(),
            old_combined_sha256: None,
            new_combined_sha256: "combined-sha-123456".into(),
            package_sha256: "pkg-sha-abcdef".into(),
            capabilities: Value::Null,
            kind: "wasm".into(),
            kind_escalated: false,
            added: CapabilityDiff {
                http_allow_hosts: vec!["api.example.com".into()],
                ..CapabilityDiff::default()
            },
            requires_individual_confirmation: true,
        },
        PluginHost::Gateway,
    )
}

#[core::prelude::v1::test]
fn marketplace_install_opens_skeleton_modal_immediately_and_handles_ready_cancel_and_retry() {
    let (mut h, mut tap) = TestHarness::new();
    let catalog = RemoteCatalogSnapshot {
        catalog: vec![CatalogPluginRow {
            source_id: "official".into(),
            host: PluginHost::Gateway,
            entry: RegistryEntryInfo {
                id: "tools-doctor".into(),
                name: "配置诊断助手".into(),
                version: "1.2.0".into(),
                tag: "tools-doctor-v1.2.0".into(),
                abi_version: "1.0".into(),
                kind: "wasm".into(),
                targets: vec!["*".into()],
                slots: vec![RegistrySlot {
                    slot: "tools".into(),
                    cardinality: "multi".into(),
                }],
                description: "快速巡检本地配置与连通性".into(),
                download_url: "https://example.com/tools-doctor.zenpie-plugin".into(),
                sha256: "0".repeat(64),
                published_at: "2026-12-10T00:00:00Z".into(),
                ..RegistryEntryInfo::default()
            },
            installed: false,
            new_in_registry: true,
            incompatible: None,
        }],
        ..RemoteCatalogSnapshot::default()
    };
    h.shell
        .seed_plugin_test_state(LocalPluginsSnapshot::default(), Some(catalog));
    h.shell
        .open_plugins(PluginSection::Marketplace, PluginCategory::Tools);
    h.draw();
    while tap.try_recv().is_some() {}

    // 1. Clicking 查看并安装 immediately opens the modal in Loading skeleton state
    //    before any backend response arrives, with description & top-right close button ready.
    h.click_bounds("marketplace-cta-tools-doctor");

    let req1 = h
        .shell
        .approval_modal_request_id()
        .expect("clicking 查看并安装 must immediately open loading approval modal");
    assert!(
        h.shell.plugin_debug_bounds("approval-modal").is_some(),
        "approval modal container must render immediately on click"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-close")
            .is_some(),
        "top-right close button must render immediately in Loading state"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-description")
            .is_some(),
        "known marketplace description must render immediately in Loading state"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-loading")
            .is_some(),
        "skeleton loading body must render while preview is in flight"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-ready")
            .is_none(),
        "ready body must not render before preview resolves"
    );

    let mut preview_count = 0usize;
    while let Some(ev) = tap.try_recv() {
        if matches!(
            ev,
            PluginDispatchedEvent::PreviewInstall { ref id, .. } if id == "tools-doctor"
        ) {
            preview_count += 1;
        }
    }
    assert_eq!(preview_count, 1, "must dispatch exactly one PreviewInstall");

    // 2. Stale response with mismatched request_id must be ignored
    h.shell
        .deliver_install_preview_ready(req1 + 99, sample_approval_dialog("tools-doctor", "1.2.0"));
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-loading")
            .is_some(),
        "mismatched request_id must not leave Loading state"
    );

    // 3. Matching Ready response transitions skeleton -> Ready modal with description,
    //    collapsed checksums, top-right close button, and 仅安装 / 安装并启用 buttons.
    h.shell
        .deliver_install_preview_ready(req1, sample_approval_dialog("tools-doctor", "1.2.0"));
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-ready")
            .is_some(),
        "matching preview response must transition modal to Ready"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-description")
            .is_some(),
        "Ready modal must show plugin description"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-checksums-toggle")
            .is_some(),
        "Ready modal must show checksums collapse toggle under repository row"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-checksums-body")
            .is_none(),
        "checksums must be collapsed by default"
    );
    h.click_bounds("approval-modal-checksums-toggle");
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-checksums-body")
            .is_some(),
        "clicking checksums toggle must expand package & combined SHA-256"
    );
    h.click_bounds("approval-modal-checksums-toggle");
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-checksums-body")
            .is_none(),
        "clicking checksums toggle again must collapse SHA-256 details"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-loading")
            .is_none(),
        "skeleton loading body must unmount once Ready"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-install-only")
            .is_some(),
        "first-install Ready modal must show 仅安装 button"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-confirm")
            .is_some(),
        "first-install Ready modal must show 安装并启用 button"
    );

    h.click_bounds("approval-modal-install-only");
    assert!(h.shell.plugin_debug_bounds("approval-modal").is_none());
    assert_eq!(
        h.shell.live_status_message().as_deref(),
        Some("正在安装插件…")
    );

    // 4. Close via top-right × while Loading closes modal immediately & late response stays ignored
    h.click_bounds("marketplace-cta-tools-doctor");
    let req2 = h
        .shell
        .approval_modal_request_id()
        .expect("re-opening must start loading modal");
    assert!(req2 > req1);
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-loading")
            .is_some()
    );

    h.click_bounds("approval-modal-close");
    assert!(
        h.shell.plugin_debug_bounds("approval-modal").is_none(),
        "clicking top-right close button while loading must close modal immediately"
    );
    h.shell
        .deliver_install_preview_ready(req2, sample_approval_dialog("tools-doctor", "1.2.0"));
    h.draw();
    assert!(
        h.shell.plugin_debug_bounds("approval-modal").is_none(),
        "late response for cancelled preview must not reopen modal"
    );

    // 5. Failure transitions to Failed state inside modal, and Retry re-enters Loading
    while tap.try_recv().is_some() {}
    h.click_bounds("marketplace-cta-tools-doctor");
    let req3 = h
        .shell
        .approval_modal_request_id()
        .expect("must open loading modal");
    while tap.try_recv().is_some() {}

    h.shell
        .deliver_install_preview_failed(req3, "连接 GitHub Release 超时");
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-failed")
            .is_some(),
        "failed preview must show error state inside modal"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-retry")
            .is_some(),
        "failed modal must offer retry button"
    );

    h.click_bounds("approval-modal-retry");
    let req4 = h
        .shell
        .approval_modal_request_id()
        .expect("retry must re-enter Loading with new request_id");
    assert!(req4 > req3);
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-loading")
            .is_some(),
        "retry must immediately restore skeleton loading state"
    );
    let mut retried = false;
    while let Some(ev) = tap.try_recv() {
        if matches!(
            ev,
            PluginDispatchedEvent::PreviewInstall { ref id, .. } if id == "tools-doctor"
        ) {
            retried = true;
        }
    }
    assert!(retried, "clicking retry must re-dispatch PreviewInstall");

    // 6. Ready after retry -> clicking 安装并启用 closes modal with enable message
    h.shell
        .deliver_install_preview_ready(req4, sample_approval_dialog("tools-doctor", "1.2.0"));
    h.draw();
    h.click_bounds("approval-modal-confirm");
    assert!(h.shell.plugin_debug_bounds("approval-modal").is_none());
    assert_eq!(
        h.shell.live_status_message().as_deref(),
        Some("正在安装并启用插件…")
    );
}

#[core::prelude::v1::test]
fn installed_plugin_row_click_opens_inspector_while_switch_click_does_not() {
    let (mut h, mut tap) = TestHarness::new();
    let glm = sample_installed("provider-glm", "智谱 GLM", "provider");
    h.shell.seed_plugin_test_state(
        LocalPluginsSnapshot {
            installed: vec![glm],
            ..LocalPluginsSnapshot::default()
        },
        None,
    );
    h.shell
        .open_plugins(PluginSection::Installed, PluginCategory::All);
    h.draw();
    while tap.try_recv().is_some() {}

    // 1. Clicking the enable switch must NOT open the inspector drawer
    h.click_bounds("installed-plugin-switch-provider-glm");
    assert!(
        h.shell.inspected_plugin_id().is_none(),
        "clicking toggle switch must not open plugin inspector"
    );

    // 2. Clicking the row itself opens the inspector drawer and requests LoadUi
    let row_rect = h
        .shell
        .plugin_debug_bounds("installed-plugin-row-provider-glm")
        .expect("installed plugin row bounds");
    let click_x = row_rect.x + 120.0;
    let click_y = row_rect.y + row_rect.h * 0.5;
    h.ctx.input.pointer = Some((click_x, click_y));
    h.ctx.input.pressed = true;
    h.ctx.input.down = true;
    h.ctx.frame(&mut h.target, &mut h.shell);
    h.ctx.input.pointer = Some((click_x, click_y));
    h.ctx.input.down = false;
    h.ctx.input.released = true;
    h.ctx.frame(&mut h.target, &mut h.shell);
    h.draw();

    assert_eq!(
        h.shell.inspected_plugin_id().as_deref(),
        Some("provider-glm"),
        "clicking installed plugin row must open its inspector drawer"
    );
    let mut saw_load_ui = false;
    while let Some(ev) = tap.try_recv() {
        if matches!(ev, PluginDispatchedEvent::LoadUi(ref id) if id == "provider-glm") {
            saw_load_ui = true;
        }
    }
    assert!(
        saw_load_ui,
        "opening inspector from row click must dispatch LoadUi"
    );
}

#[core::prelude::v1::test]
fn plugins_header_refresh_manage_sources_drawer_and_row2_toggles_layout() {
    let (mut h, mut tap) = TestHarness::new();
    let glm = sample_installed("provider-glm", "智谱 GLM", "provider");
    let catalog = RemoteCatalogSnapshot {
        catalog: vec![CatalogPluginRow {
            source_id: "official".into(),
            host: PluginHost::Gateway,
            entry: RegistryEntryInfo {
                id: "tools-doctor".into(),
                name: "配置诊断助手".into(),
                version: "1.2.0".into(),
                tag: "tools-doctor-v1.2.0".into(),
                abi_version: "1.0".into(),
                kind: "wasm".into(),
                targets: vec!["*".into()],
                slots: vec![RegistrySlot {
                    slot: "tools".into(),
                    cardinality: "multi".into(),
                }],
                description: "快速巡检本地配置与连通性".into(),
                download_url: "https://example.com/tools-doctor.zenpie-plugin".into(),
                sha256: "0".repeat(64),
                published_at: "2026-12-10T00:00:00Z".into(),
                ..RegistryEntryInfo::default()
            },
            installed: false,
            new_in_registry: true,
            incompatible: None,
        }],
        ..RemoteCatalogSnapshot::default()
    };
    h.shell.seed_plugin_test_state(
        LocalPluginsSnapshot {
            installed: vec![glm],
            ..LocalPluginsSnapshot::default()
        },
        Some(catalog),
    );
    h.shell
        .open_plugins(PluginSection::Marketplace, PluginCategory::All);
    h.draw();
    while tap.try_recv().is_some() {}

    // 1. Refresh icon sits immediately to the right of the main title 「插件管理」
    let title_rect = h
        .shell
        .plugin_debug_bounds("plugins-page-title")
        .expect("plugins-page-title");
    let refresh_rect = h
        .shell
        .plugin_debug_bounds("plugins-header-refresh")
        .expect("plugins-header-refresh");
    assert!(
        refresh_rect.x >= title_rect.right() && (refresh_rect.y - title_rect.y).abs() < 16.0,
        "refresh icon ({refresh_rect:?}) must sit beside main title ({title_rect:?})"
    );

    h.click_bounds("plugins-header-refresh");
    let mut saw_sync = false;
    while let Some(ev) = tap.try_recv() {
        if matches!(ev, PluginDispatchedEvent::SyncCatalog { force: true, .. }) {
            saw_sync = true;
        }
    }
    assert!(
        saw_sync,
        "clicking header refresh icon must dispatch SyncCatalog"
    );

    // 2. 「管理插件源」 text link sits to the right of the 已安装/插件市场 tabs
    let tabs_rect = h
        .shell
        .plugin_debug_bounds("plugins-section-tabs")
        .expect("plugins-section-tabs");
    let manage_rect = h
        .shell
        .plugin_debug_bounds("plugins-manage-sources-link")
        .expect("plugins-manage-sources-link");
    assert!(
        manage_rect.x >= tabs_rect.right() && (manage_rect.y - tabs_rect.y).abs() < 16.0,
        "管理插件源 link ({manage_rect:?}) must sit to the right of section tabs ({tabs_rect:?})"
    );

    // 3. 「隐藏已安装」 switch sits at the right end of the category filter bar (row 2)
    let row2_rect = h
        .shell
        .plugin_debug_bounds("plugins-header-row2")
        .expect("plugins-header-row2");
    let hide_rect = h
        .shell
        .plugin_debug_bounds("plugins-hide-installed-toggle")
        .expect("plugins-hide-installed-toggle");
    assert!(
        hide_rect.x > row2_rect.x + row2_rect.w * 0.65
            && hide_rect.y >= row2_rect.y - 2.0
            && hide_rect.bottom() <= row2_rect.bottom() + 2.0,
        "隐藏已安装 ({hide_rect:?}) must align right inside category filter bar ({row2_rect:?})"
    );

    // 4. Clicking 「管理插件源」 opens standard 520px in-page floating drawer (leaving TopBar visible)
    h.click_bounds("plugins-manage-sources-link");
    let drawer_rect = h
        .shell
        .plugin_debug_bounds("sources-drawer-panel")
        .expect("sources in-page floating drawer must open");
    assert!(
        (drawer_rect.w - 520.0).abs() <= 1.0,
        "sources drawer must use standard 520px drawer width, got {}",
        drawer_rect.w
    );
    assert!(
        drawer_rect.y > 0.0,
        "sources drawer must stay inside workspace sheet below TopBar, got y={}",
        drawer_rect.y
    );
    assert!(
        h.shell
            .plugin_debug_bounds("sources-drawer-backdrop")
            .is_none(),
        "in-page sources drawer must not render an app-level full-window backdrop"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("sources-drawer-close")
            .is_some()
    );

    let mut saw_list_sources = false;
    while let Some(ev) = tap.try_recv() {
        if let PluginDispatchedEvent::DrawerAction {
            request: PluginDrawerRequest::ListSources,
            reply,
        } = ev
        {
            saw_list_sources = true;
            let _ = reply.send(Ok(PluginDrawerResponse::Sources(Vec::new())));
        }
    }
    assert!(
        saw_list_sources,
        "opening 管理插件源 drawer must request ListSources"
    );

    h.click_bounds("sources-drawer-close");
    assert!(
        h.shell
            .plugin_debug_bounds("sources-drawer-panel")
            .is_none(),
        "clicking drawer close button must dismiss sources drawer"
    );

    // Clicking outside the sources drawer panel inside the workspace page also dismisses it
    h.click_bounds("plugins-manage-sources-link");
    let reopened = h
        .shell
        .plugin_debug_bounds("sources-drawer-panel")
        .expect("reopened sources-drawer-panel");
    h.click_at(
        (reopened.x - 40.0).max(row2_rect.x + 20.0),
        reopened.y + 80.0,
    );
    assert!(
        h.shell
            .plugin_debug_bounds("sources-drawer-panel")
            .is_none(),
        "clicking outside the sources drawer must dismiss it"
    );

    // 5. On 已安装 tab, 「自动更新插件」 sits right-aligned inside the category filter bar (row 2)
    h.shell
        .open_plugins(PluginSection::Installed, PluginCategory::All);
    h.draw();
    let inst_row2 = h
        .shell
        .plugin_debug_bounds("plugins-header-row2")
        .expect("installed row 2");
    let auto_upd_rect = h
        .shell
        .plugin_debug_bounds("plugins-auto-update-toggle")
        .expect("plugins-auto-update-toggle");
    assert!(
        auto_upd_rect.x > inst_row2.x + inst_row2.w * 0.65
            && auto_upd_rect.y >= inst_row2.y - 2.0
            && auto_upd_rect.bottom() <= inst_row2.bottom() + 2.0,
        "自动更新插件 ({auto_upd_rect:?}) must align right inside installed category filter bar ({inst_row2:?})"
    );
}

#[core::prelude::v1::test]
fn one_click_update_link_enters_loading_immediately_and_blocks_duplicate_clicks() {
    let (mut h, mut tap) = TestHarness::new();
    let local = LocalPluginsSnapshot {
        installed: vec![sample_installed("provider-zenmux", "ZenMux", "provider")],
        update_count: 1,
        ..LocalPluginsSnapshot::default()
    };
    h.shell.seed_plugin_test_state(local, None);
    h.shell
        .open_plugins(PluginSection::Installed, PluginCategory::All);
    h.draw();
    while tap.try_recv().is_some() {}

    assert!(
        h.shell
            .plugin_debug_bounds("plugins-installed-update-banner")
            .is_some(),
        "update banner must render when update_count > 0"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("plugins-installed-update-banner-loading")
            .is_none(),
        "update link must start in idle clickable state"
    );

    // First click dispatches ApplySafeUpdates once and switches to loading state immediately
    h.click_bounds("plugins-installed-update-banner-action");
    let mut apply_events = 0usize;
    while let Some(ev) = tap.try_recv() {
        if matches!(ev, PluginDispatchedEvent::ApplySafeUpdates) {
            apply_events += 1;
        }
    }
    assert_eq!(
        apply_events, 1,
        "first click must dispatch ApplySafeUpdates exactly once"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("plugins-installed-update-banner-loading")
            .is_some(),
        "clicking update link must transition immediately into loading state"
    );

    // Second click while loading must be ignored (no duplicate ApplySafeUpdates command)
    h.click_bounds("plugins-installed-update-banner-action");
    let mut duplicate_events = 0usize;
    while let Some(ev) = tap.try_recv() {
        if matches!(ev, PluginDispatchedEvent::ApplySafeUpdates) {
            duplicate_events += 1;
        }
    }
    assert_eq!(
        duplicate_events, 0,
        "clicking while loading must not trigger duplicate ApplySafeUpdates"
    );

    // Once backend finishes (e.g. high-risk update still remaining so banner stays visible), link recovers
    h.shell.deliver_safe_plugin_updates_running(false);
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("plugins-installed-update-banner-loading")
            .is_none(),
        "finishing batch update must restore clickable state"
    );
    h.click_bounds("plugins-installed-update-banner-action");
    let mut recovered_events = 0usize;
    while let Some(ev) = tap.try_recv() {
        if matches!(ev, PluginDispatchedEvent::ApplySafeUpdates) {
            recovered_events += 1;
        }
    }
    assert_eq!(
        recovered_events, 1,
        "update link must be clickable again after batch update finishes"
    );
}

#[core::prelude::v1::test]
fn plugin_update_buttons_enter_loading_across_installed_marketplace_and_inspector() {
    let (mut h, mut tap) = TestHarness::new();
    let mut row = sample_installed("provider-zenmux", "ZenMux", "provider");
    row.update = Some(PluginUpdateStatus::UpdateAvailable {
        id: "provider-zenmux".into(),
        installed: "1.0.0".into(),
        latest: "1.1.0".into(),
        summary: None,
        changelog_url: None,
    });
    let local = LocalPluginsSnapshot {
        installed: vec![row],
        update_count: 1,
        ..LocalPluginsSnapshot::default()
    };
    let remote = RemoteCatalogSnapshot {
        catalog: vec![CatalogPluginRow {
            source_id: "official".into(),
            host: PluginHost::Gateway,
            entry: RegistryEntryInfo {
                id: "provider-zenmux".into(),
                name: "ZenMux".into(),
                version: "1.1.0".into(),
                tag: "provider-zenmux-v1.1.0".into(),
                abi_version: "1.0".into(),
                kind: "wasm".into(),
                targets: vec!["*".into()],
                slots: vec![RegistrySlot {
                    slot: "provider".into(),
                    cardinality: "multi".into(),
                }],
                description: "ZenMux provider plugin".into(),
                download_url: "https://example.com/provider-zenmux-1.1.0.zenpie-plugin".into(),
                sha256: "1".repeat(64),
                published_at: "2026-12-10T00:00:00Z".into(),
                ..RegistryEntryInfo::default()
            },
            installed: true,
            new_in_registry: false,
            incompatible: None,
        }],
        ..RemoteCatalogSnapshot::default()
    };
    h.shell.seed_plugin_test_state(local, Some(remote));
    h.shell
        .open_plugins(PluginSection::Installed, PluginCategory::All);
    h.draw();
    while tap.try_recv().is_some() {}

    // 1. Installed row update button enters loading immediately, blocks duplicates,
    //    and does not leak clicks into opening the inspector drawer.
    assert!(
        h.shell
            .plugin_debug_bounds("installed-plugin-update-provider-zenmux")
            .is_some()
    );
    assert!(
        h.shell
            .plugin_debug_bounds("installed-plugin-update-loading-provider-zenmux")
            .is_none()
    );
    h.click_bounds("installed-plugin-update-provider-zenmux");
    let mut preview_events = 0usize;
    while let Some(ev) = tap.try_recv() {
        if matches!(ev, PluginDispatchedEvent::PreviewUpdate { ref id, .. } if id == "provider-zenmux")
        {
            preview_events += 1;
        }
    }
    assert_eq!(
        preview_events, 1,
        "first click must dispatch PreviewUpdate once"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("installed-plugin-update-loading-provider-zenmux")
            .is_some(),
        "installed row update button must transition to loading state immediately"
    );
    assert_eq!(h.shell.inspected_plugin_id(), None);

    h.click_bounds("installed-plugin-update-provider-zenmux");
    let mut duplicate_events = 0usize;
    while let Some(ev) = tap.try_recv() {
        if matches!(ev, PluginDispatchedEvent::PreviewUpdate { .. }) {
            duplicate_events += 1;
        }
    }
    assert_eq!(
        duplicate_events, 0,
        "clicking loading update button must not dispatch duplicate PreviewUpdate"
    );
    assert_eq!(
        h.shell.inspected_plugin_id(),
        None,
        "clicking loading update button must not open inspector drawer"
    );

    h.shell.deliver_plugin_updating("provider-zenmux", false);
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("installed-plugin-update-loading-provider-zenmux")
            .is_none(),
        "finishing update must clear loading state on installed row button"
    );

    // 2. Batch safe update also reflects loading state on individual update buttons.
    h.shell.deliver_safe_plugin_updates_running(true);
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("installed-plugin-update-loading-provider-zenmux")
            .is_some(),
        "batch update must show loading state on individual plugin update buttons"
    );
    h.shell.deliver_safe_plugin_updates_running(false);
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("installed-plugin-update-loading-provider-zenmux")
            .is_none()
    );

    // 3. Marketplace card update button enters loading immediately and blocks duplicates.
    h.shell
        .open_plugins(PluginSection::Marketplace, PluginCategory::All);
    h.draw();
    while tap.try_recv().is_some() {}
    assert!(
        h.shell
            .plugin_debug_bounds("marketplace-update-provider-zenmux")
            .is_some()
    );
    assert!(
        h.shell
            .plugin_debug_bounds("marketplace-update-loading-provider-zenmux")
            .is_none()
    );
    h.click_bounds("marketplace-update-provider-zenmux");
    let mut market_events = 0usize;
    while let Some(ev) = tap.try_recv() {
        if matches!(ev, PluginDispatchedEvent::PreviewUpdate { ref id, .. } if id == "provider-zenmux")
        {
            market_events += 1;
        }
    }
    assert_eq!(market_events, 1);
    assert!(
        h.shell
            .plugin_debug_bounds("marketplace-update-loading-provider-zenmux")
            .is_some(),
        "marketplace card update button must transition to loading state immediately"
    );
    h.click_bounds("marketplace-update-provider-zenmux");
    let mut market_dups = 0usize;
    while let Some(ev) = tap.try_recv() {
        if matches!(ev, PluginDispatchedEvent::PreviewUpdate { .. }) {
            market_dups += 1;
        }
    }
    assert_eq!(market_dups, 0);
    h.shell.deliver_plugin_updating("provider-zenmux", false);
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("marketplace-update-loading-provider-zenmux")
            .is_none()
    );

    // 4. Inspector drawer update button enters loading immediately and blocks duplicates.
    h.shell
        .open_plugins(PluginSection::Installed, PluginCategory::All);
    h.shell.open_plugin_inspector("provider-zenmux".into());
    h.draw();
    while let Some(ev) = tap.try_recv() {
        if let PluginDispatchedEvent::DrawerAction {
            request: PluginDrawerRequest::LoadDetail { id, host, module },
            reply,
        } = ev
        {
            let _ = reply.send(Ok(PluginDrawerResponse::Detail(
                zenpie_desktop::plugins::PluginDetailSnapshot {
                    id,
                    host,
                    module,
                    granted_hosts: Vec::new(),
                    settings: serde_json::json!({}),
                },
            )));
        }
    }
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-update-plugin")
            .is_some()
    );
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-update-plugin-loading")
            .is_none()
    );
    h.click_bounds("inspector-update-plugin");
    let mut insp_events = 0usize;
    while let Some(ev) = tap.try_recv() {
        if matches!(ev, PluginDispatchedEvent::PreviewUpdate { ref id, .. } if id == "provider-zenmux")
        {
            insp_events += 1;
        }
    }
    assert_eq!(insp_events, 1);
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-update-plugin-loading")
            .is_some(),
        "inspector update button must transition to loading state immediately"
    );
    h.click_bounds("inspector-update-plugin");
    let mut insp_dups = 0usize;
    while let Some(ev) = tap.try_recv() {
        if matches!(ev, PluginDispatchedEvent::PreviewUpdate { .. }) {
            insp_dups += 1;
        }
    }
    assert_eq!(insp_dups, 0);

    // 5. Confirming a high-risk update approval modal puts the plugin update button into loading
    //    until backend clears updating state.
    let mut update_dialog = sample_approval_dialog("provider-zenmux", "1.1.0");
    update_dialog.from_version = Some("1.0.0".into());
    h.shell.deliver_plugin_updating("provider-zenmux", false);
    h.shell.deliver_approval_dialog(update_dialog);
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("approval-modal-confirm")
            .is_some()
    );
    h.click_bounds("approval-modal-confirm");
    assert!(
        h.shell.plugin_debug_bounds("approval-modal").is_none(),
        "confirming update modal must close it"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-update-plugin-loading")
            .is_some(),
        "confirming update modal must switch inspector update button to loading state"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("installed-plugin-update-loading-provider-zenmux")
            .is_some(),
        "confirming update modal must switch installed row update button to loading state"
    );
    h.shell.deliver_plugin_updating("provider-zenmux", false);
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-update-plugin-loading")
            .is_none()
    );
}
