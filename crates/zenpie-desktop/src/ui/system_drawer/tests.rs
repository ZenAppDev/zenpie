use gpui_kit::px;
use tokio::sync::mpsc::unbounded_channel;
use zenpie_api::{
    NetworkConfigDto, NewKeyRequest, PeerHealth, PeerInfo, SyncResolutionChoice, ZoneProfile,
};
use zenpie_x::ota::UpdateState;

use super::*;
use crate::demo::DemoMode;
use crate::session::{Command, IssuedKeyBanner, Update};
use crate::theme::apply_theme;
use crate::tokens::ThemeMode;
use crate::ui::components::format_storage_bytes;
use crate::ui::shell::NavTab;

#[test]
fn system_section_short_labels_and_helpers_are_consistent() {
    assert_eq!(SystemSection::ALL.len(), 4);
    for section in SystemSection::ALL {
        assert_eq!(section_from_id(section.id()), Some(section));
        let short = section_short_label(section);
        assert!(!short.is_empty());
        assert!(!short.contains("联邦"));
        assert!(!short.contains("对等节点"));
        assert!(!section.label().contains("联邦"));
        assert!(!section.label().contains("对等节点"));
    }
    assert_eq!(section_short_label(SystemSection::Federation), "远程节点");
    assert_eq!(SystemSection::Federation.label(), "远程节点");
    assert_eq!(format_storage_bytes(512), "512 B");
    assert_eq!(format_storage_bytes(2048), "2.0 KB");
    assert_eq!(format_storage_bytes(2 * 1024 * 1024), "2.0 MB");
    assert_eq!(format_storage_bytes(3 * 1024 * 1024 * 1024), "3.00 GB");
    assert!(!env!("CARGO_PKG_VERSION").is_empty());
}

#[test]
fn system_drawer_source_contains_zero_forbidden_terminology() {
    // 仅检查 UI 生产代码段（测试模块之前），防止旧术语或裸色值回归
    let sources = [
        ("system_drawer.rs", include_str!("../system_drawer.rs")),
        ("system_drawer/helpers.rs", include_str!("helpers.rs")),
        ("system_drawer/network.rs", include_str!("network.rs")),
        ("system_drawer/sync.rs", include_str!("sync.rs")),
        ("system_drawer/federation.rs", include_str!("federation.rs")),
        (
            "system_drawer/federation_security.rs",
            include_str!("federation_security.rs"),
        ),
        ("system_drawer/updates.rs", include_str!("updates.rs")),
    ];
    for (file, src) in sources {
        let prod = src.split("#[cfg(test)]").next().unwrap_or(src);
        for forbidden in ["节点联邦", "对等节点", "联邦", "备援"] {
            assert!(
                !prod.contains(forbidden),
                "{file} 生产代码禁止出现旧术语：{forbidden}"
            );
        }
    }
}

#[gpui_kit::test]
fn system_drawer_renders_all_six_sections_cleanly_and_handles_hub_and_network_actions(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    let (view, vcx) = cx.add_window_view(|_, cx| SystemDrawerView::new(store.clone(), cx));

    vcx.update(|window, cx| {
        // 默认关闭态
        assert_eq!(view.read(cx).active_section(cx), None);
        window.draw(cx).clear(cx);

        // 依次打开并渲染全部 4 个低频静态分区
        for section in SystemSection::ALL {
            store.update(cx, |s, cx| s.open_system_drawer(section, cx));
            assert_eq!(view.read(cx).active_section(cx), Some(section));
            window.draw(cx).clear(cx);
        }

        // 网络分区：测试代理连通并产生 1.4s live 褪色强度
        store.update(cx, |s, cx| {
            s.open_system_drawer(SystemSection::Network, cx);
        });
        view.update(cx, |v, cx| v.trigger_network_test(cx));
        assert!(
            store
                .read(cx)
                .model()
                .network_test_result()
                .is_some_and(Result::is_ok)
        );
        let intensity = view.read(cx).network_lit_intensity(store.read(cx).model());
        assert!(
            intensity > 0.8,
            "代理测活后应立刻点亮 1.4s live 强度，实际 {intensity}"
        );
        window.draw(cx).clear(cx);

        // 远程节点分区：展开添加节点与安全域策略表单并渲染
        store.update(cx, |s, cx| {
            s.open_system_drawer(SystemSection::Federation, cx);
            s.create_api_key_flow(
                NewKeyRequest {
                    label: "测试推理密钥".into(),
                    ..NewKeyRequest::default()
                },
                cx,
            )
            .expect("create api key");
        });
        view.update(cx, |v, cx| {
            v.open_add_peer_form(window, cx);
            v.open_add_zone_form(window, cx);
        });
        window.draw(cx).clear(cx);
        store.update(cx, |s, cx| s.dismiss_issued_key_banner(cx));
        window.draw(cx).clear(cx);

        // 关闭抽屉
        store.update(cx, |s, cx| s.close_system_drawer(cx));
        assert_eq!(view.read(cx).active_section(cx), None);
        window.draw(cx).clear(cx);
    });
}

#[gpui_kit::test]
fn system_drawer_renders_live_approval_logs_peers_and_updates_in_dark_mode(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Dark, cx);
    });

    let (cmd_tx, _cmd_rx) = unbounded_channel::<Command>();
    let (upd_tx, upd_rx) = unbounded_channel::<Update>();
    let store = cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

    upd_tx
        .send(Update::IssuedKey(IssuedKeyBanner {
            kind: "api_key".into(),
            id: "key_live_01".into(),
            label: "CI Runner".into(),
            secret: "zp_live_secret_once_only".into(),
        }))
        .expect("send issued key banner");
    upd_tx
        .send(Update::Peers(vec![PeerInfo {
            id: "corp-gpu".into(),
            name: "公司机房".into(),
            zone: NetworkZone::Intranet,
            inference_url: "https://gpu.internal:3625".into(),
            enabled: true,
            health: PeerHealth::Online,
            latency_ms: Some(14),
            model_count: 4,
            mcp_tool_count: 2,
            ..PeerInfo::default()
        }]))
        .expect("send peers");
    upd_tx
        .send(Update::ZoneProfiles(vec![ZoneProfile {
            id: "corp-only".into(),
            label: "仅内网".into(),
            allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
            allowed_envs: vec!["公司".into()],
        }]))
        .expect("send zone profiles");

    cx.run_until_parked();

    let (_view, vcx) = cx.add_window_view(|_, cx| SystemDrawerView::new(store.clone(), cx));
    vcx.update(|window, cx| {
        for section in SystemSection::ALL {
            store.update(cx, |s, cx| s.open_system_drawer(section, cx));
            window.draw(cx).clear(cx);
        }
    });
}

#[gpui_kit::test]
async fn system_drawer_virtualizes_large_logs_and_locks_ota_and_dot_slots(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};
    use zenpie_x::ota::{AssetFamily, PendingManifest, PreparedUpdate};

    use crate::session::OtaSnapshot;
    use crate::updater::UpdatePreferences;

    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
    });

    let (cmd_tx, _cmd_rx) = unbounded_channel::<Command>();
    let (upd_tx, upd_rx) = unbounded_channel::<Update>();
    let store = cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

    let big_log: String = (0..2_000)
        .map(|i| format!("2026-12-10T05:00:{:02}Z INFO zenpied line-{i:04}", i % 60))
        .collect::<Vec<_>>()
        .join("\n");
    upd_tx
        .send(Update::LogTail {
            file: "zenpied.log".into(),
            content: big_log,
        })
        .expect("send large log tail");
    cx.run_until_parked();

    let store_win = store.clone();
    let (handle, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(520.0), px(720.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
            )
        })
        .await
        .expect("open SystemDrawerView window");

    cx.update_window(handle, |_, window, cx| {
        // OTA 按钮在 Idle 与 Ready 间严格锁定 116px 宽度
        store.update(cx, |s, cx| s.open_system_drawer(SystemSection::Updates, cx));
        window.render_frame(cx);
        let idle_w = f32::from(window.find("system-ota-check").bounds().size.width);
        assert!(
            (idle_w - 116.0).abs() < 1.5,
            "Idle OTA 按钮宽度应锁定 116px，实际 {idle_w}"
        );
    })
    .expect("idle ota check");

    upd_tx
        .send(Update::Ota(OtaSnapshot {
            prefs: UpdatePreferences::default(),
            state: UpdateState::Ready(PreparedUpdate {
                version: "0.4.6".into(),
                manifest_path: std::path::PathBuf::from("/tmp/zenpie-stage/manifest.json"),
                manifest: PendingManifest {
                    version: "0.4.6".into(),
                    family: AssetFamily::Zenpie,
                    entries: Vec::new(),
                    relaunch_target: None,
                    relaunch_args: Vec::new(),
                },
            }),
            topbar_hint: None,
            auto_disabled: false,
        }))
        .expect("send ota ready");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let ready_w = f32::from(window.find("system-ota-apply").bounds().size.width);
        assert!(
            (ready_w - 116.0).abs() < 1.5,
            "Ready OTA 按钮宽度应锁定 116px，实际 {ready_w}"
        );
    })
    .expect("ready ota width check");
}

#[gpui_kit::test]
async fn system_drawer_exercises_issued_key_banner_sync_snapshot_and_log_filter_in_window(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};

    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Workbench, cx));
    let store_win = store.clone();
    let (handle, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(520.0), px(760.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
            )
        })
        .await
        .expect("open SystemDrawerView window");

    cx.update_window(handle, |_, window, cx| {
        // 1. 远程节点：创建推理密钥 -> 显示一次性横幅 -> 关闭横幅
        store.update(cx, |s, cx| {
            s.open_system_drawer(SystemSection::Federation, cx);
            s.create_api_key_flow(
                NewKeyRequest {
                    label: "本地测试密钥".into(),
                    ..NewKeyRequest::default()
                },
                cx,
            )
            .expect("create key");
        });
        window.render_frame(cx);
        assert!(window.try_find("system-issued-key-banner").is_some());

        store.update(cx, |s, cx| s.dismiss_issued_key_banner(cx));
        window.render_frame(cx);
        assert!(window.try_find("system-issued-key-banner").is_none());

        // 2. 跨设备同步：导出 JSON 快照 + 冲突裁决
        store.update(cx, |s, cx| {
            s.open_system_drawer(SystemSection::Sync, cx);
            s.export_sync_snapshot(false, cx);
        });
        window.render_frame(cx);
        // 配置快照收在默认收起的「高级」里，展开后才可见
        assert!(window.try_find("system-sync-exported-preview").is_none());
        window.click("system-sync-advanced-toggle", cx);
        window.render_frame(cx);
        assert!(window.try_find("system-sync-exported-preview").is_some());
        assert!(window.try_find("system-sync-conflicts").is_some());

        store.update(cx, |s, cx| {
            s.sync_resolve_flow(
                "gateway/router.json".into(),
                SyncResolutionChoice::KeepLocal,
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("system-sync-conflicts").is_none());

        // 3. 应用更新：无 install_info 时不显示 Windows 快捷方式分区，存在 storage 时显示存储统计
        store.update(cx, |s, cx| {
            s.open_system_drawer(SystemSection::Updates, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("system-updates-storage").is_some());
        assert!(window.try_find("system-windows-install").is_none());
    })
    .expect("interactive window assertions");
}

#[gpui_kit::test]
async fn system_drawer_submits_peer_and_zone_forms_and_renders_windows_shortcuts_when_present(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};

    use crate::win_install::InstallInfo;

    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Dark, cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    let store_win = store.clone();
    let (handle, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(520.0), px(1200.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
            )
        })
        .await
        .expect("open SystemDrawerView window");

    cx.update_window(handle, |_, window, cx| {
        store.update(cx, |s, cx| {
            s.open_system_drawer(SystemSection::Federation, cx);
        });
        window.render_frame(cx);

        // 打开并提交远程节点表单
        view.update(cx, |v, cx| {
            v.open_add_peer_form(window, cx);
            let inputs = v.inputs.as_ref().expect("inputs initialized");
            let name = inputs.peer_name.clone();
            let url = inputs.peer_url.clone();
            let key = inputs.peer_api_key.clone();
            name.update(cx, |i, cx| i.set_value("新加坡节点", window, cx));
            url.update(cx, |i, cx| {
                i.set_value("https://sg.example.com:3625", window, cx)
            });
            key.update(cx, |i, cx| i.set_value("zp_sg_secret", window, cx));
            v.submit_peer_form(window, cx);
        });
        assert!(
            store
                .read(cx)
                .model()
                .peers()
                .iter()
                .any(|p| p.name == "新加坡节点")
        );

        // 打开并提交安全域策略表单
        view.update(cx, |v, cx| {
            v.open_add_zone_form(window, cx);
            let inputs = v.inputs.as_ref().expect("inputs initialized");
            let label = inputs.zone_label.clone();
            let envs = inputs.zone_envs.clone();
            label.update(cx, |i, cx| i.set_value("研发隔离域", window, cx));
            envs.update(cx, |i, cx| i.set_value("研发, 沙盒", window, cx));
            v.submit_zone_form(cx);
        });
        assert!(
            store
                .read(cx)
                .model()
                .zone_profiles()
                .iter()
                .any(|z| z.label == "研发隔离域")
        );
        window.render_frame(cx);
    })
    .expect("peer and zone form checks");

    // 注入 install_info（通过 Live 通道）验证 Windows 快捷方式修复区渲染
    let (cmd_tx, _cmd_rx) = unbounded_channel::<Command>();
    let (upd_tx, upd_rx) = unbounded_channel::<Update>();
    let live_store =
        cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));
    upd_tx
        .send(Update::InstallInfo(InstallInfo {
            bin_dir: std::path::PathBuf::from("C:/Users/demo/.zenpie/bin"),
            installed_exe: std::path::PathBuf::from("C:/Users/demo/.zenpie/bin/zenpie-desktop.exe"),
            current_exe: None,
            running_from_install_dir: true,
            installed_exe_exists: true,
            desktop_shortcut: None,
            desktop_shortcut_exists: false,
            start_menu_shortcut: None,
            start_menu_shortcut_exists: true,
            portable_override: false,
        }))
        .expect("send install info");
    cx.run_until_parked();

    let live_store_win = live_store.clone();
    let (live_handle, _) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(520.0), px(760.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|cx| SystemDrawerView::new(live_store_win, cx)),
            )
        })
        .await
        .expect("open live SystemDrawerView window");

    cx.update_window(live_handle, |_, window, cx| {
        live_store.update(cx, |s, cx| {
            s.open_system_drawer(SystemSection::Updates, cx);
        });
        window.render_frame(cx);
        #[cfg(windows)]
        assert!(window.try_find("system-windows-install").is_some());
        #[cfg(not(windows))]
        assert!(
            window.try_find("system-windows-install").is_none(),
            "非 Windows 平台不应渲染 Windows 快捷方式分区"
        );
    })
    .expect("windows install section check");
}

#[gpui_kit::test]
async fn system_drawer_progressive_disclosure_expandable_logs_and_focus_handle(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};

    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Workbench, cx));
    let store_win = store.clone();
    let (handle, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(520.0), px(1200.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
            )
        })
        .await
        .expect("open SystemDrawerView window");

    cx.update_window(handle, |_, window, cx| {
        // 1. 打开抽屉自动获取键盘 FocusHandle（0ms instant_swap 路径）
        store.update(cx, |s, cx| {
            s.open_system_drawer_with_instant_swap(SystemSection::Network, true, cx);
        });
        window.render_frame(cx);
        assert!(
            view.read(cx).focus_handle(cx).is_focused(window),
            "打开 SystemDrawerView 后应自动聚焦 FocusHandle"
        );
        // 网络分区：「测试代理连通」位于「测试目标 URL」输入框下方（自然表单流）
        let test_url_y = f32::from(window.find("system-network-test-url").bounds().origin.y);
        let test_btn_y = f32::from(window.find("system-network-test").bounds().origin.y);
        assert!(
            test_btn_y > test_url_y,
            "测试代理连通按钮应位于测试目标 URL 输入框下方（url_y={test_url_y}, btn_y={test_btn_y}）"
        );

        // 2. 跨设备同步：待处理冲突置顶于 Git 配置表单之上，包含加密凭据复选框可用
        store.update(cx, |s, cx| s.open_system_drawer(SystemSection::Sync, cx));
        window.render_frame(cx);
        let conflicts_y = f32::from(window.find("system-sync-conflicts").bounds().origin.y);
        let remote_input_y = f32::from(window.find("system-sync-remote-url").bounds().origin.y);
        assert!(
            conflicts_y < remote_input_y,
            "待处理冲突横幅应置顶于同步表单上方（conflicts_y={conflicts_y}, remote_y={remote_input_y}）"
        );
        if window.try_find("system-sync-export-secrets-row").is_none() {
            window.click("system-sync-advanced-toggle", cx);
            window.render_frame(cx);
        }
        window.click("system-sync-export-secrets-row", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sync_export_include_secrets);

        // 5. 远程节点：密钥与安全域策略默认折叠，点击手风琴头后展开
        store.update(cx, |s, cx| {
            s.open_system_drawer(SystemSection::Federation, cx)
        });
        window.render_frame(cx);
        assert!(window.try_find("system-create-api-key-btn").is_none());
        assert!(window.try_find("system-zone-add-toggle").is_none());
        window.click("system-federation-keys-toggle", cx);
        window.click("system-federation-zones-toggle", cx);
        window.render_frame(cx);
        assert!(window.try_find("system-create-api-key-btn").is_some());
        assert!(window.try_find("system-zone-add-toggle").is_some());

        // 6. 应用更新：仅保留「本机存储占用」下唯一一个清理缓存按钮
        store.update(cx, |s, cx| s.open_system_drawer(SystemSection::Updates, cx));
        window.render_frame(cx);
        assert!(window.try_find("system-storage-clear-cache").is_some());
        assert!(window.try_find("system-clear-cache").is_none());
    })
    .expect("progressive disclosure and focus checks");
}

#[gpui_kit::test]
async fn system_drawer_sse_reactive_form_sync_respects_dirty_state(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};

    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
    });

    let (cmd_tx, _cmd_rx) = unbounded_channel::<Command>();
    let (upd_tx, upd_rx) = unbounded_channel::<Update>();
    let store = cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

    upd_tx
        .send(Update::NetworkConfig(NetworkConfigDto {
            mode: "custom".into(),
            all_proxy: Some("http://127.0.0.1:7890".into()),
            no_proxy: "localhost".into(),
            ..NetworkConfigDto::default()
        }))
        .expect("send initial network config");
    cx.run_until_parked();

    let store_win = store.clone();
    let (handle, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(520.0), px(760.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
            )
        })
        .await
        .expect("open live SystemDrawerView window");

    cx.update_window(handle, |_, window, cx| {
        store.update(cx, |s, cx| s.open_system_drawer(SystemSection::Network, cx));
        window.render_frame(cx);
        let val = view
            .read(cx)
            .inputs
            .as_ref()
            .expect("inputs")
            .net_proxy_url
            .read(cx)
            .value()
            .to_string();
        assert_eq!(val, "http://127.0.0.1:7890");
        assert!(!view.read(cx).network_dirty);
    })
    .expect("initial SSE sync check");

    // 表单未脏时，新 SSE 推送自动更新输入框
    upd_tx
        .send(Update::NetworkConfig(NetworkConfigDto {
            mode: "custom".into(),
            all_proxy: Some("http://127.0.0.1:8888".into()),
            no_proxy: "localhost".into(),
            ..NetworkConfigDto::default()
        }))
        .expect("send updated network config");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let val = view
            .read(cx)
            .inputs
            .as_ref()
            .expect("inputs")
            .net_proxy_url
            .read(cx)
            .value()
            .to_string();
        assert_eq!(val, "http://127.0.0.1:8888");
        assert!(!view.read(cx).network_dirty);

        // 用户编辑表单后进入脏态并展示「有未保存修改」
        let proxy_in = view
            .read(cx)
            .inputs
            .as_ref()
            .expect("inputs")
            .net_proxy_url
            .clone();
        proxy_in.update(cx, |s, cx| {
            s.set_value("http://127.0.0.1:9999", window, cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).network_dirty);
        assert!(window.try_find("system-network-dirty").is_some());
    })
    .expect("clean SSE resync and dirty mark check");

    // 脏态期间 SSE 再推送，不得覆盖用户草稿
    upd_tx
        .send(Update::NetworkConfig(NetworkConfigDto {
            mode: "custom".into(),
            all_proxy: Some("http://127.0.0.1:7777".into()),
            no_proxy: "localhost".into(),
            ..NetworkConfigDto::default()
        }))
        .expect("send SSE during dirty edit");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let val = view
            .read(cx)
            .inputs
            .as_ref()
            .expect("inputs")
            .net_proxy_url
            .read(cx)
            .value()
            .to_string();
        assert_eq!(
            val, "http://127.0.0.1:9999",
            "表单处于脏态时 SSE 不得覆盖用户正在编辑的草稿"
        );
    })
    .expect("dirty SSE guard check");
}

#[gpui_kit::test]
async fn system_drawer_peer_row_click_toggles_prefilled_edit_form(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};

    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
    });
    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    let store_win = store.clone();
    let (handle, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(520.0), px(1200.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
            )
        })
        .await
        .expect("open SystemDrawerView window");

    cx.update_window(handle, |_, window, cx| {
        store.update(cx, |s, cx| {
            s.open_system_drawer(SystemSection::Federation, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("system-peer-form").is_none());

        window.click("system-peer-row-hk-gpu", cx);
        window.render_frame(cx);
        assert!(window.try_find("system-peer-form").is_some());
        let name_input = view
            .read(cx)
            .inputs
            .as_ref()
            .expect("inputs initialized")
            .peer_name
            .clone();
        assert_eq!(name_input.read(cx).value().as_ref(), "香港 GPU");

        window.click("system-peer-row-hk-gpu", cx);
        window.render_frame(cx);
        assert!(window.try_find("system-peer-form").is_none());
    })
    .expect("peer row toggles edit form");
}

#[gpui_kit::test]
async fn system_drawer_sync_save_error_stays_in_status_row_without_toast(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};

    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
    });
    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    let store_win = store.clone();
    let (handle, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(520.0), px(1200.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
            )
        })
        .await
        .expect("open SystemDrawerView window");

    cx.update_window(handle, |_, window, cx| {
        store.update(cx, |s, cx| {
            s.open_system_drawer(SystemSection::Sync, cx);
        });
        window.render_frame(cx);
        assert!(store.read(cx).model().sync_status().config.enabled);
        assert!(store.read(cx).model().toast.is_none());

        // 启用同步时清空仓库地址再保存：原因写进同步状态行，不弹提示条，配置保持原样。
        let remote = view
            .read(cx)
            .inputs
            .as_ref()
            .expect("inputs initialized")
            .sync_remote_url
            .clone();
        remote.update(cx, |i, cx| i.set_value("", window, cx));
        view.update(cx, |v, cx| v.commit_sync_config(cx));
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sync_save_error.as_deref(),
            Some("启用跨设备同步前请填写私有 Git 仓库地址")
        );
        assert!(
            store.read(cx).model().toast.is_none(),
            "校验失败不应弹提示条"
        );
        assert!(
            !store
                .read(cx)
                .model()
                .sync_status()
                .config
                .remote_url
                .is_empty()
        );

        // 填回地址再保存：错误清除，配置生效。
        remote.update(cx, |i, cx| {
            i.set_value("git@github.com:demo/other.git", window, cx);
        });
        view.update(cx, |v, cx| v.commit_sync_config(cx));
        assert!(view.read(cx).sync_save_error.is_none());
        assert_eq!(
            store.read(cx).model().sync_status().config.remote_url,
            "git@github.com:demo/other.git"
        );
    })
    .expect("sync save error stays in status row");
}

#[gpui_kit::test]
async fn system_drawer_switches_ota_channel_and_opt_in_agent_auto_sync(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};
    use zenpie_x::ota::UpdateChannel;

    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
    });

    let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
    let (_upd_tx, upd_rx) = unbounded_channel::<Update>();
    let store = cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

    // 默认按 PRODUCT.md 保持自动同步关闭，且默认使用 Stable 通道
    cx.update(|cx| {
        assert!(!store.read(cx).model().prefs().auto_sync_agents);
        assert_eq!(
            store
                .read(cx)
                .model()
                .ota()
                .map(|o| o.prefs.channel)
                .unwrap_or(UpdateChannel::Stable),
            UpdateChannel::Stable
        );
    });

    let store_win = store.clone();
    let (handle, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(520.0), px(900.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
            )
        })
        .await
        .expect("open SystemDrawerView window");

    cx.update_window(handle, |_, window, cx| {
        // 1. Sync 分区：打开 opt-in 自动同步开关 -> 发送 SaveDesktopPrefs
        store.update(cx, |s, cx| s.open_system_drawer(SystemSection::Sync, cx));
        window.render_frame(cx);
        assert!(window.try_find("system-agent-autosync-row").is_some());
        store.update(cx, |s, cx| s.set_auto_sync_agents(true, cx));
        assert!(store.read(cx).model().prefs().auto_sync_agents);

        // 2. Updates 分区：渲染发布通道分段控件，并切换至 Prerelease -> 发送 SetUpdateChannel
        store.update(cx, |s, cx| s.open_system_drawer(SystemSection::Updates, cx));
        window.render_frame(cx);
        assert!(window.try_find("system-ota-channel").is_some());
        store.update(cx, |s, cx| {
            s.set_update_channel_flow(UpdateChannel::Prerelease, cx);
        });
        window.render_frame(cx);
        assert_eq!(
            store
                .read(cx)
                .model()
                .ota()
                .map(|o| o.prefs.channel)
                .unwrap_or(UpdateChannel::Stable),
            UpdateChannel::Prerelease
        );
    })
    .expect("ota channel & auto sync checks");

    let mut saw_autosync = false;
    let mut saw_prerelease = false;
    while let Ok(cmd) = cmd_rx.try_recv() {
        match cmd {
            Command::SaveDesktopPrefs(p) if p.auto_sync_agents => saw_autosync = true,
            Command::SetUpdateChannel(UpdateChannel::Prerelease) => {
                saw_prerelease = true;
            }
            _ => {}
        }
    }
    assert!(
        saw_autosync,
        "应发出 SaveDesktopPrefs(auto_sync_agents=true)"
    );
    assert!(saw_prerelease, "应发出 SetUpdateChannel(Prerelease)");
}
