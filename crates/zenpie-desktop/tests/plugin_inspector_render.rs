//! 无头 CPUI 视觉集成测试：双轴「已安装 / 插件市场」与 7 分类切换、
//! 已弃用插件默认折叠、520px 滑出式插件详情抽屉重绘复用、滚动保持、40 行表格截断与长中文自动换行。

use std::collections::BTreeMap;

use cpui::{Context, Offscreen, Theme};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use zenpie_api::{RegistryEntryInfo, RegistrySlot, SourceSyncInfo};
use zenpie_decl::{DeclNode, PluginUiDescribe};
use zenpie_desktop::plugins::{
    CatalogPluginRow, ExclusiveSlotRow, InstalledPluginRow, LocalPluginsSnapshot,
    PluginDetailSnapshot, PluginDispatchedEvent, PluginDrawerRequest, PluginDrawerResponse,
    PluginHost, PluginSessionTap, RemoteCatalogSnapshot,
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
    fn new(mode: ThemeMode) -> (Self, PluginSessionTap) {
        let mut shell = ShellView::new(PageId::Plugins, mode, false);
        shell.set_reduce_motion_for_test(true);
        let tap = shell.connect_plugin_test_tap();
        let target = Offscreen::new(1180.0, 760.0, 1.0).expect("offscreen");
        let theme = if mode == ThemeMode::Dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        let ctx = Context::new(theme);
        (Self { target, ctx, shell }, tap)
    }

    fn draw(&mut self) {
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.shell.pump_plugin_test_tap();
    }

    fn scroll(&mut self, x: f32, y: f32, dy: f32) {
        // CPUI `Input::scroll` is positive downwards (scrolling content up).
        self.ctx.input.pointer = Some((x, y));
        self.ctx.input.scroll = dy;
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.draw();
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

fn sample_catalog(
    id: &str,
    name: &str,
    slot: &str,
    ver: &str,
    new_in_registry: bool,
    deprecated: Option<Value>,
) -> CatalogPluginRow {
    CatalogPluginRow {
        source_id: "official".into(),
        entry: RegistryEntryInfo {
            id: id.into(),
            name: name.into(),
            description: format!("{name} 平实功能简介，帮助用户判断安装用途。"),
            path: format!("plugins/{id}"),
            version: ver.into(),
            tag: format!("{id}-v{ver}"),
            abi_version: "1.0".into(),
            kind: "wasm".into(),
            targets: vec!["*".into()],
            slots: vec![RegistrySlot {
                slot: slot.into(),
                cardinality: "multi".into(),
            }],
            download_url: format!("https://example.com/{id}.zenpie-plugin"),
            sha256: "0".repeat(64),
            published_at: "2026-12-10T00:00:00Z".into(),
            deprecated,
            ..RegistryEntryInfo::default()
        },
        host: PluginHost::for_slots(&[slot.to_string()]),
        installed: false,
        new_in_registry,
        incompatible: None,
    }
}

fn next_drawer_action(
    tap: &mut PluginSessionTap,
) -> (
    PluginDrawerRequest,
    oneshot::Sender<Result<PluginDrawerResponse, String>>,
) {
    while let Some(ev) = tap.try_recv() {
        if let PluginDispatchedEvent::DrawerAction { request, reply } = ev {
            return (request, reply);
        }
    }
    panic!("expected PluginDispatchedEvent::DrawerAction in PluginSessionTap");
}

fn detail_reply(id: &str, settings: Value) -> Result<PluginDrawerResponse, String> {
    Ok(PluginDrawerResponse::Detail(PluginDetailSnapshot {
        id: id.into(),
        host: PluginHost::Gateway,
        module: "default".into(),
        granted_hosts: Vec::new(),
        settings,
    }))
}

fn route_table_describe(rows: usize) -> PluginUiDescribe {
    let table_rows = (0..rows)
        .map(|idx| {
            vec![
                format!("glm-{idx:02}"),
                "故障转移".into(),
                "provider-std/zhipu:glm-4.5 → provider-zenmux/zenmux:glm-4.5".into(),
                "禁止（默认）".into(),
            ]
        })
        .collect();
    PluginUiDescribe {
        nodes: vec![DeclNode::Section {
            title: "路由组".into(),
            children: vec![DeclNode::Table {
                columns: vec![
                    "模型别名".into(),
                    "策略".into(),
                    "候选路线".into(),
                    "跨安全域回退".into(),
                ],
                rows: table_rows,
            }],
        }],
        ..Default::default()
    }
}

#[core::prelude::v1::test]
fn visual_plugins_two_axis_section_and_seven_category_switching() {
    let (mut h, _tap) = TestHarness::new(ThemeMode::Light);

    let mut descriptions = BTreeMap::new();
    descriptions.insert("mcp-hub".into(), "内置 MCP 工具与网页搜索能力。".into());
    descriptions.insert("router-core".into(), "多供应商路由线路与智能选路。".into());
    descriptions.insert("provider-glm".into(), "接入智谱 GLM 系列模型。".into());

    let local = LocalPluginsSnapshot {
        installed: vec![
            sample_installed("mcp-hub", "MCP 工具", "mcp"),
            sample_installed("router-core", "智能路由", "router"),
            sample_installed("provider-glm", "智谱 GLM", "provider"),
            sample_installed("agent-claude", "Claude Code", "agent"),
            sample_installed("middleware-redact", "敏感信息保护", "middleware"),
            sample_installed("observer-usage", "本地用量记录", "observer"),
        ],
        exclusive_slots: vec![
            ExclusiveSlotRow {
                slot: "mcp".into(),
                host: PluginHost::Gateway,
                active_id: Some("mcp-hub".into()),
                candidates: vec!["mcp-hub".into()],
            },
            ExclusiveSlotRow {
                slot: "skills".into(),
                host: PluginHost::Local,
                active_id: None,
                candidates: Vec::new(),
            },
            ExclusiveSlotRow {
                slot: "router".into(),
                host: PluginHost::Gateway,
                active_id: Some("router-core".into()),
                candidates: vec!["router-core".into()],
            },
            ExclusiveSlotRow {
                slot: "protocol".into(),
                host: PluginHost::Gateway,
                active_id: None,
                candidates: Vec::new(),
            },
        ],
        update_count: 0,
        diagnostics: BTreeMap::new(),
        descriptions,
        icons: BTreeMap::new(),
    };
    let remote = RemoteCatalogSnapshot {
        catalog: vec![
            sample_catalog("mcp-hub", "MCP 工具", "mcp", "1.0.0", false, None),
            sample_catalog("provider-glm", "智谱 GLM", "provider", "1.1.0", false, None),
            sample_catalog("provider-zenmux", "ZenMux", "provider", "1.0.0", true, None),
            sample_catalog("agent-claude", "Claude Code", "agent", "1.0.0", false, None),
            sample_catalog(
                "protocol-hub",
                "旧版协议转换",
                "protocol",
                "0.9.0",
                false,
                Some(json!({"replacement": "protocol-bridge"})),
            ),
        ],
        new_count: 1,
        last_synced_at: Some(1_700_000_000),
        stale: false,
        sources: vec![SourceSyncInfo {
            source: "official".into(),
            outcome: "updated".into(),
            ..SourceSyncInfo::default()
        }],
        icons: BTreeMap::new(),
    };

    h.shell.seed_plugin_test_state(local, Some(remote));
    h.draw();
    assert!(!h.target.snapshot().pixels.is_empty());

    assert!(h.shell.plugin_debug_bounds("plugins-header-row1").is_some());
    assert!(h.shell.plugin_debug_bounds("plugins-header-row2").is_some());
    assert!(
        h.shell
            .plugin_debug_bounds("plugins-installed-section")
            .is_some()
    );
    assert!(
        h.shell
            .plugin_debug_bounds("plugins-marketplace-section")
            .is_none()
    );
    let glm_row = h
        .shell
        .plugin_debug_bounds("installed-plugin-row-provider-glm")
        .expect("provider-glm row");
    let glm_status = h
        .shell
        .plugin_debug_bounds("installed-plugin-status-provider-glm")
        .expect("provider-glm status tag");
    let glm_switch = h
        .shell
        .plugin_debug_bounds("installed-plugin-switch-provider-glm")
        .expect("provider-glm enable switch");
    assert!(
        glm_status.x > glm_row.x + glm_row.w * 0.5 && glm_status.right() <= glm_switch.x + 1.0,
        "status tag ({glm_status:?}) must sit at the trailing end of row ({glm_row:?}) next to switch ({glm_switch:?})"
    );

    // Cycle all 7 categories on Installed
    for &cat in PluginCategory::ALL {
        h.shell.set_plugin_category(cat);
        h.draw();
        assert_eq!(h.shell.installed_plugin_category(), cat);

        if cat == PluginCategory::Core {
            assert!(
                h.shell
                    .plugin_debug_bounds("plugins-core-status-strip")
                    .is_none(),
                "core status strip module must be removed"
            );
            assert!(
                h.shell
                    .plugin_debug_bounds("installed-plugin-row-mcp-hub")
                    .is_some(),
                "Core category must still list installed core plugins"
            );
        }
        if cat == PluginCategory::Tools {
            assert!(
                h.shell
                    .plugin_debug_bounds("installed-plugin-row-mcp-hub")
                    .is_none(),
                "Tools category with 0 installed items must render empty state without MCP rows"
            );
        }
    }

    // Switch primary section: Installed -> Marketplace
    h.shell
        .open_plugins(PluginSection::Marketplace, PluginCategory::All);
    h.draw();

    assert!(
        h.shell
            .plugin_debug_bounds("plugins-marketplace-section")
            .is_some()
    );
    assert!(
        h.shell
            .plugin_debug_bounds("plugins-installed-section")
            .is_none()
    );
    assert!(
        h.shell
            .plugin_debug_bounds("marketplace-card-provider-glm")
            .is_some()
    );
    assert!(
        h.shell
            .plugin_debug_bounds("marketplace-card-provider-zenmux")
            .is_some()
    );
    assert!(
        h.shell
            .plugin_debug_bounds("marketplace-card-protocol-hub")
            .is_none(),
        "deprecated plugins must be folded by default"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("marketplace-toggle-deprecated")
            .is_some()
    );

    // Unfold deprecated section and verify card renders
    h.click_bounds("marketplace-toggle-deprecated");
    assert!(
        h.shell
            .plugin_debug_bounds("marketplace-card-protocol-hub")
            .is_some(),
        "clicking deprecated disclosure must unfold deprecated plugin cards"
    );

    // Cycle all 7 categories on Marketplace and return to Installed
    for &cat in PluginCategory::ALL {
        h.shell.set_plugin_category(cat);
        h.draw();
        assert_eq!(h.shell.marketplace_plugin_category(), cat);
    }
    h.shell.set_plugin_section(PluginSection::Installed);
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("plugins-installed-section")
            .is_some()
    );
}

#[core::prelude::v1::test]
fn visual_inspector_survives_rerenders_scrolls_and_unmounts_on_close_and_navigation() {
    let (mut h, mut tap) = TestHarness::new(ThemeMode::Dark);
    let local = LocalPluginsSnapshot {
        installed: vec![sample_installed("router-core", "智能路由", "router")],
        ..LocalPluginsSnapshot::default()
    };
    h.shell.seed_plugin_test_state(local, None);
    h.shell
        .set_plugin_test_ui("router-core", Some(route_table_describe(30)), None, None);
    h.draw();
    let list_before = h
        .shell
        .plugin_debug_bounds("plugins-installed-section")
        .expect("installed section before opening drawer");

    h.shell.open_plugin_inspector("router-core".into());
    h.draw();

    let list_after = h
        .shell
        .plugin_debug_bounds("plugins-installed-section")
        .expect("installed section after opening drawer");
    assert!(
        (list_after.w - list_before.w).abs() <= 0.5,
        "floating in-page drawer must not squeeze page content: before={}, after={}",
        list_before.w,
        list_after.w
    );

    let panel = h
        .shell
        .plugin_debug_bounds("inspector-panel")
        .expect("520px inspector panel must mount");
    assert!(
        (panel.w - 520.0).abs() <= 1.0,
        "inspector panel must be 520px wide, got {}",
        panel.w
    );
    assert!(
        panel.y >= zenpie_desktop::tokens::size::TOPBAR_H - 0.5,
        "in-page plugin inspector drawer must stay inside workspace sheet below TopBar (y={})",
        panel.y
    );

    let initial_instance_id = h
        .shell
        .plugin_inspector_instance_id()
        .expect("inspector state retained");
    let (req, load_reply) = next_drawer_action(&mut tap);
    assert!(matches!(
        req,
        PluginDrawerRequest::LoadDetail { ref id, ref module, .. }
            if id == "router-core" && module == "default"
    ));
    assert!(h.shell.plugin_inspector_snapshot().expect("snapshot").busy);

    // Parent ShellView re-renders must reuse the same inspector instance without duplicate LoadDetail
    h.draw();
    assert_eq!(
        h.shell.plugin_inspector_instance_id(),
        Some(initial_instance_id)
    );
    assert!(
        tap.try_recv().is_none(),
        "parent re-render must not dispatch duplicate LoadDetail"
    );

    load_reply
        .send(detail_reply(
            "router-core",
            json!({"default_route": "glm-00"}),
        ))
        .expect("deliver LoadDetail");
    h.draw();

    let body = h
        .shell
        .plugin_debug_bounds("inspector-body")
        .expect("inspector-body");
    let y0 = h
        .shell
        .plugin_debug_bounds("inspector-raw-json-section")
        .expect("raw json disclosure")
        .y;
    let sx = panel.x + panel.w * 0.5;
    let sy = body.y + body.h * 0.5;
    h.scroll(sx, sy, 260.0);

    let y_scrolled = h
        .shell
        .plugin_debug_bounds("inspector-raw-json-section")
        .expect("raw json disclosure after scroll")
        .y;
    assert!(
        y_scrolled < y0,
        "overflowing 520px inspector must scroll upward: before={y0}, after={y_scrolled}"
    );

    // Scroll offset must persist across parent ShellView re-renders
    h.draw();
    let y_after_rerender = h
        .shell
        .plugin_debug_bounds("inspector-raw-json-section")
        .expect("raw json disclosure after rerender")
        .y;
    assert_eq!(
        y_after_rerender, y_scrolled,
        "scroll offset must persist across parent ShellView re-renders"
    );

    // Close button clears ShellView state and unmounts panel
    h.click_bounds("inspector-close");
    assert!(h.shell.inspected_plugin_id().is_none());
    assert!(h.shell.plugin_inspector_instance_id().is_none());
    assert!(
        h.shell.plugin_debug_bounds("inspector-panel").is_none(),
        "drawer must unmount completely when closed"
    );

    // Clicking outside the drawer panel inside the workspace page also dismisses it
    h.shell.open_plugin_inspector("router-core".into());
    h.draw();
    let reopened_panel = h
        .shell
        .plugin_debug_bounds("inspector-panel")
        .expect("reopened inspector-panel");
    h.click_at(
        (reopened_panel.x - 40.0).max(list_after.x + 20.0),
        reopened_panel.y + 80.0,
    );
    assert!(
        h.shell.inspected_plugin_id().is_none(),
        "clicking outside the inspector drawer must dismiss it"
    );
    assert!(h.shell.plugin_inspector_instance_id().is_none());
    assert!(h.shell.plugin_debug_bounds("inspector-panel").is_none());

    // Navigating to another page also clears the retained inspector state
    h.shell.open_plugin_inspector("router-core".into());
    h.draw();
    assert!(h.shell.plugin_inspector_instance_id().is_some());
    h.shell.navigate_to(PageId::Overview);
    h.draw();
    assert!(h.shell.inspected_plugin_id().is_none());
    assert!(h.shell.plugin_inspector_instance_id().is_none());
}

#[core::prelude::v1::test]
fn visual_inspector_long_settings_keep_drawer_scrollable_from_middle_band() {
    let (mut h, mut tap) = TestHarness::new(ThemeMode::Light);
    let routes: Vec<Value> = (0..60)
        .map(|idx| {
            json!({
                "name": format!("glm-{idx:02}"),
                "strategy": "failover",
                "candidates": [{"plugin": "provider-std", "provider": "zhipu", "model": "glm-4.5"}]
            })
        })
        .collect();
    let local = LocalPluginsSnapshot {
        installed: vec![sample_installed("router-core", "智能路由", "router")],
        ..LocalPluginsSnapshot::default()
    };
    h.shell.seed_plugin_test_state(local, None);
    h.shell
        .set_plugin_test_ui("router-core", Some(route_table_describe(18)), None, None);
    h.shell.open_plugin_inspector("router-core".into());
    h.draw();

    let (_req, load_reply) = next_drawer_action(&mut tap);
    load_reply
        .send(detail_reply(
            "router-core",
            json!({ "routes": routes, "default_route": "glm-00" }),
        ))
        .expect("deliver long settings");
    h.draw();

    assert!(h.shell.plugin_debug_bounds("inspector-guide").is_some());
    assert!(
        !h.shell
            .plugin_inspector_snapshot()
            .expect("snapshot")
            .show_raw_json,
        "raw JSON must start collapsed so long JSON never traps middle-band wheel scrolling"
    );

    let panel = h
        .shell
        .plugin_debug_bounds("inspector-panel")
        .expect("inspector-panel");
    let body = h
        .shell
        .plugin_debug_bounds("inspector-body")
        .expect("inspector-body");
    let sx = panel.x + panel.w * 0.5;
    for ratio in [0.2_f32, 0.4, 0.6, 0.8] {
        let before = h
            .shell
            .plugin_debug_bounds("inspector-raw-json-section")
            .expect("raw json section")
            .y;
        let sy = body.y + body.h * ratio;
        h.scroll(sx, sy, 90.0);
        let after = h
            .shell
            .plugin_debug_bounds("inspector-raw-json-section")
            .expect("raw json section")
            .y;
        assert!(
            after < before,
            "inspector must scroll at vertical ratio {ratio}: before={before}, after={after}"
        );
    }
}

#[core::prelude::v1::test]
fn visual_inspector_table_caps_at_40_rows_and_key_value_wraps_within_520px() {
    let (mut h, _tap) = TestHarness::new(ThemeMode::Light);
    let local = LocalPluginsSnapshot {
        installed: vec![
            sample_installed("router-core", "智能路由", "router"),
            sample_installed("provider-zenmux", "ZenMux", "provider"),
        ],
        ..LocalPluginsSnapshot::default()
    };
    h.shell.seed_plugin_test_state(local, None);
    h.shell
        .set_plugin_test_ui("router-core", Some(route_table_describe(45)), None, None);
    h.shell.open_plugin_inspector("router-core".into());
    h.draw();

    assert!(
        h.shell
            .plugin_debug_bounds("inspector-table-row-39")
            .is_some()
    );
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-table-row-40")
            .is_none(),
        "DeclNode::Table must cap visible rows at 40"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-table-more")
            .is_some(),
        "45-row table must show remaining-row count hint"
    );

    // Exact 40 rows omits the overflow hint
    h.shell
        .set_plugin_test_ui("router-core", Some(route_table_describe(40)), None, None);
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-table-more")
            .is_none()
    );

    // Long Chinese KeyValue value wraps strictly inside the 520px panel right edge
    let kv_describe = PluginUiDescribe {
        nodes: vec![DeclNode::Section {
            title: "订阅额度说明".into(),
            children: vec![DeclNode::KeyValue {
                label: "管理密钥".into(),
                value: "sk-mgmt- 开头，仅用于查询套餐额度与账单明细，不参与模型对话请求；如误填普通推理密钥会返回鉴权失败".into(),
            }],
        }],
        ..Default::default()
    };
    h.shell
        .set_plugin_test_ui("provider-zenmux", Some(kv_describe), None, None);
    h.shell.open_plugin_inspector("provider-zenmux".into());
    h.draw();

    let panel = h
        .shell
        .plugin_debug_bounds("inspector-panel")
        .expect("inspector-panel");
    let kv_val = h
        .shell
        .plugin_debug_bounds("inspector-decl-kv-value")
        .expect("inspector-decl-kv-value");
    let panel_right = panel.right();
    let val_right = kv_val.right();
    assert!(
        val_right <= panel_right + 0.5,
        "KeyValue value right edge ({val_right}) must not overflow 520px panel right edge ({panel_right})"
    );
    assert!(
        kv_val.h > 24.0,
        "long Chinese KeyValue description must wrap onto multiple lines, got height {}",
        kv_val.h
    );
}
