use gpui_kit::AppContext as _;
use tokio::sync::mpsc::unbounded_channel;
use zenpie_api::{
    AddPeerRequest, MiddlewareBinding, NetworkConfigDto, NetworkZone, NewKeyRequest,
    ProtocolConfig, ProtocolLossyMode, SyncConfigDto, SyncResolutionChoice, UpdatePeerRequest,
    ZoneProfile,
};
use zenpie_x::ota::{ReleaseOffer, UpdateState};

use crate::demo::DemoMode;
use crate::plugins::PluginHost;
use crate::session::{Command, Update};
use crate::ui::shell::NavTab;
use crate::ui::state::{DangerAction, DangerClickOutcome, DesktopModel, DesktopStore};
use crate::updater::UpdatePreferences;
use crate::win_install::InstallInfo;

#[test]
fn log_level_detection_and_filtering_work_accurately() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
    let (all_lines, total) = model.filtered_log_lines();
    assert_eq!(all_lines.len(), total);
    assert!(total >= 3);

    model.set_log_level_filter(Some("ERROR".into()));
    let (err_lines, _) = model.filtered_log_lines();
    assert_eq!(err_lines.len(), 1);
    assert_eq!(err_lines[0].level, "ERROR");

    model.set_log_level_filter(None);
    model.set_log_search_query("429".into());
    let (kw_lines, _) = model.filtered_log_lines();
    assert_eq!(kw_lines.len(), 1);
    assert!(kw_lines[0].text.contains("429"));

    let summary = model.build_diagnostic_summary();
    assert!(summary.contains("ZenPie 排障摘要"));
    assert!(!summary.contains("联邦"));
    assert!(!summary.contains("对等节点"));
}

#[gpui_kit::test]
fn demo_system_state_roundtrips_all_six_sections(cx: &mut gpui_kit::TestAppContext) {
    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Workbench, cx));

    cx.update(|cx| {
        // 1. 远程节点 + 密钥签发 + 一次性横幅 + 安全域策略 + 二次确认删除
        store.update(cx, |s, cx| {
            s.add_peer_flow(
                AddPeerRequest {
                    id: String::new(),
                    name: "东京 GPU".into(),
                    zone: Some(NetworkZone::External),
                    inference_url: "https://tokyo.example.com:3625".into(),
                    api_key: "zp_test_secret".into(),
                    enabled: true,
                    ..AddPeerRequest::default()
                },
                cx,
            )
            .expect("add peer");
        });
        assert!(
            store
                .read(cx)
                .model()
                .peers()
                .iter()
                .any(|p| p.name == "东京 GPU")
        );

        let added_id = store
            .read(cx)
            .model()
            .peers()
            .iter()
            .find(|p| p.name == "东京 GPU")
            .map(|p| p.id.clone())
            .expect("added peer id");
        store.update(cx, |s, cx| {
            s.update_peer_flow(
                added_id.clone(),
                UpdatePeerRequest {
                    name: Some("东京推理节点".into()),
                    ..UpdatePeerRequest::default()
                },
                cx,
            )
            .expect("update peer");
            s.probe_peer_flow(added_id.clone(), cx);
        });
        assert!(
            store
                .read(cx)
                .model()
                .peers()
                .iter()
                .any(|p| p.id == added_id && p.name == "东京推理节点")
        );

        // 两段点击移除远程节点
        store.update(cx, |s, cx| {
            let act = DangerAction::RemovePeer {
                id: added_id.clone(),
            };
            assert!(matches!(
                s.trigger_danger_action(act.clone(), cx),
                DangerClickOutcome::Armed(_)
            ));
            assert!(matches!(
                s.trigger_danger_action(act, cx),
                DangerClickOutcome::Confirmed(_)
            ));
        });
        assert!(
            !store
                .read(cx)
                .model()
                .peers()
                .iter()
                .any(|p| p.id == added_id)
        );

        // API Key & Admin Key 签发与横幅关闭
        store.update(cx, |s, cx| {
            s.create_api_key_flow(
                NewKeyRequest {
                    label: "CI Runner".into(),
                    ..NewKeyRequest::default()
                },
                cx,
            )
            .expect("create api key");
        });
        assert!(store.read(cx).model().issued_key_banner().is_some());
        store.update(cx, |s, cx| s.dismiss_issued_key_banner(cx));
        assert!(store.read(cx).model().issued_key_banner().is_none());

        store.update(cx, |s, cx| {
            s.create_admin_key_flow("自动化运维".into(), cx)
                .expect("create admin key");
        });
        assert_eq!(
            store
                .read(cx)
                .model()
                .issued_key_banner()
                .map(|b| b.kind.as_str()),
            Some("admin_key")
        );

        // 安全域策略新增 / 更新 / 两段删除
        store.update(cx, |s, cx| {
            s.save_zone_profile_flow(
                false,
                ZoneProfile {
                    id: "strict-local".into(),
                    label: "仅本机".into(),
                    allowed_zones: vec![NetworkZone::Local],
                    allowed_envs: Vec::new(),
                },
                cx,
            )
            .expect("add zone profile");
            s.save_zone_profile_flow(
                true,
                ZoneProfile {
                    id: "strict-local".into(),
                    label: "仅本机执行".into(),
                    allowed_zones: vec![NetworkZone::Local],
                    allowed_envs: vec!["实验室".into()],
                },
                cx,
            )
            .expect("update zone profile");
        });
        assert!(
            store
                .read(cx)
                .model()
                .zone_profiles()
                .iter()
                .any(|z| z.id == "strict-local" && z.label == "仅本机执行")
        );

        // 2. 网络代理保存与自定义目标探测
        store.update(cx, |s, cx| {
            s.save_network_config_flow(
                NetworkConfigDto {
                    mode: "custom".into(),
                    all_proxy: Some("http://127.0.0.1:7897".into()),
                    no_proxy: "localhost,127.0.0.1".into(),
                    ..NetworkConfigDto::default()
                },
                cx,
            )
            .expect("save network");
            s.test_network_proxy_flow(None, Some("https://api.openai.com".into()), cx);
        });
        assert_eq!(store.read(cx).model().network_config().mode, "custom");
        assert!(
            store
                .read(cx)
                .model()
                .network_test_result()
                .is_some_and(Result::is_ok)
        );

        // 3. 跨设备同步配置 / 冲突裁决 / 快照导出与导入
        store.update(cx, |s, cx| {
            s.save_sync_config_flow(
                SyncConfigDto {
                    enabled: true,
                    remote_url: "git@github.com:demo/new-sync.git".into(),
                    branch: "sync-main".into(),
                    device_name: "Studio".into(),
                    ..SyncConfigDto::default()
                },
                cx,
            )
            .expect("save sync");
            s.sync_resolve_flow(
                "gateway/router.json".into(),
                SyncResolutionChoice::AcceptRemote,
                cx,
            );
            s.export_sync_snapshot(false, cx);
        });
        assert!(store.read(cx).model().sync_status().conflicts.is_empty());
        let exported = store
            .read(cx)
            .model()
            .sync_snapshot_export()
            .expect("exported snapshot")
            .to_string();
        store.update(cx, |s, cx| {
            assert!(s.import_sync_snapshot("{bad".into(), cx).is_err());
            assert!(s.import_sync_snapshot(exported, cx).is_ok());
        });
        assert!(
            store
                .read(cx)
                .model()
                .sync_snapshot_import_status()
                .is_some_and(Result::is_ok)
        );

        // 4. 插件管理：预览安装 -> Stage 0 确认 -> 声明式设置与动作 -> 中间件/协议配置
        store.update(cx, |s, cx| {
            s.preview_plugin_install_flow(
                "observer-otlp".into(),
                Some("official".into()),
                PluginHost::Gateway,
                cx,
            );
        });
        assert!(store.read(cx).model().pending_approval().is_some());
        store.update(cx, |s, cx| {
            s.apply_plugin_approval_flow(cx);
            s.set_plugin_pinned_flow("provider-std".into(), PluginHost::Gateway, true, cx);
            s.open_plugin_ui_panel("middleware-redact".into(), cx);
            s.invoke_plugin_ui_action(
                "middleware-redact".into(),
                "test_redact".into(),
                serde_json::json!({}),
                cx,
            );
            s.save_protocol_flow(
                ProtocolConfig {
                    lossy_mode: ProtocolLossyMode::Strict,
                    expose_warning_header: false,
                    max_instances: 32,
                },
                cx,
            );
        });
        assert!(
            store
                .read(cx)
                .model()
                .local_plugins()
                .installed
                .iter()
                .any(|p| p.id == "observer-otlp")
        );
        assert_eq!(
            store.read(cx).model().protocol_status().config.lossy_mode,
            ProtocolLossyMode::Strict
        );

        // 5. 应用更新：偏好、清缓存、Windows 快捷方式修复
        store.update(cx, |s, cx| {
            s.set_update_prefs_flow(
                UpdatePreferences {
                    auto_check: false,
                    auto_download: true,
                    ..UpdatePreferences::default()
                },
                cx,
            );
            s.clear_cache_flow(cx);
        });
        assert_eq!(
            store.read(cx).model().storage().map(|st| st.cache_bytes),
            Some(0)
        );
        assert!(!store.read(cx).model().effective_update_prefs().auto_check);

        // 6. 日志切换
        store.update(cx, |s, cx| {
            s.load_log_tail_flow("zenpie-desktop.2026-12-09.log".into(), 200, cx);
        });
        assert_eq!(
            store.read(cx).model().log_tail().map(|(f, _)| f),
            Some("zenpie-desktop.2026-12-09.log")
        );
    });
}

#[gpui_kit::test]
fn live_system_commands_dispatch_expected_variants(cx: &mut gpui_kit::TestAppContext) {
    let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
    let (upd_tx, upd_rx) = unbounded_channel::<Update>();
    let store = cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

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
            start_menu_shortcut_exists: false,
            portable_override: false,
        }))
        .expect("send install info");
    cx.run_until_parked();

    store.update(cx, |s, cx| {
        s.export_sync_snapshot(false, cx);
        let _ = s.import_sync_snapshot(r#"{"files":{}}"#.into(), cx);
        s.confirm_pending_plugin_flow("plugin-x".into(), PluginHost::Gateway, "abc123".into(), cx);
        s.flush_observer_flow("observer-otlp".into(), cx);
        s.recreate_windows_shortcuts_flow(cx);
    });

    let mut saw_export = false;
    let mut saw_import = false;
    let mut saw_confirm_plugin = false;
    let mut saw_flush = false;
    let mut saw_shortcuts = false;
    while let Ok(cmd) = cmd_rx.try_recv() {
        match cmd {
            Command::SyncExportSnapshotAsync { .. } => saw_export = true,
            Command::SyncImportSnapshotAsync { .. } => saw_import = true,
            Command::ConfirmPlugin { .. } => saw_confirm_plugin = true,
            Command::FlushObserver { .. } => saw_flush = true,
            Command::RecreateWindowsShortcuts => saw_shortcuts = true,
            _ => {}
        }
    }
    assert!(saw_export);
    assert!(saw_import);
    assert!(saw_confirm_plugin);
    assert!(saw_flush);
    assert!(saw_shortcuts);
}

#[test]
fn state_system_source_contains_zero_forbidden_terminology() {
    for (file, src) in [
        ("state_system.rs", include_str!("../state_system.rs")),
        ("state_system/model.rs", include_str!("model.rs")),
        (
            "state_system/store_network_sync.rs",
            include_str!("store_network_sync.rs"),
        ),
        (
            "state_system/store_plugins.rs",
            include_str!("store_plugins.rs"),
        ),
        (
            "state_system/store_updates_logs.rs",
            include_str!("store_updates_logs.rs"),
        ),
    ] {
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
fn two_click_revocations_pipeline_order_and_exclusive_slots_work(
    cx: &mut gpui_kit::TestAppContext,
) {
    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));

    cx.update(|cx| {
        // 1. 两段点击吊销推理密钥、管理密钥、安全域策略、插件
        let api_id = store.read(cx).model().api_keys()[0].id.clone();
        let admin_id = store.read(cx).model().admin_keys()[0].id.clone();
        let zone_id = store.read(cx).model().zone_profiles()[0].id.clone();

        store.update(cx, |s, cx| {
            for act in [
                DangerAction::RemoveApiKey { id: api_id.clone() },
                DangerAction::RemoveAdminKey {
                    id: admin_id.clone(),
                },
                DangerAction::RemoveZoneProfile {
                    id: zone_id.clone(),
                },
                DangerAction::RemovePlugin {
                    id: "provider-zenmux".into(),
                    host: PluginHost::Gateway,
                },
            ] {
                assert!(matches!(
                    s.trigger_danger_action(act.clone(), cx),
                    DangerClickOutcome::Armed(_)
                ));
                assert!(matches!(
                    s.trigger_danger_action(act, cx),
                    DangerClickOutcome::Confirmed(_)
                ));
            }
        });

        assert!(
            !store
                .read(cx)
                .model()
                .api_keys()
                .iter()
                .any(|k| k.id == api_id)
        );
        assert!(
            !store
                .read(cx)
                .model()
                .admin_keys()
                .iter()
                .any(|k| k.id == admin_id)
        );
        assert!(
            !store
                .read(cx)
                .model()
                .zone_profiles()
                .iter()
                .any(|z| z.id == zone_id)
        );
        assert!(
            !store
                .read(cx)
                .model()
                .local_plugins()
                .installed
                .iter()
                .any(|p| p.id == "provider-zenmux")
        );

        // 2. 独占槽位切换、回退版本、重载、声明式插件配置保存、中间件启停与排序
        store.update(cx, |s, cx| {
            s.switch_exclusive_slot_flow(
                "router-alt".into(),
                "router".into(),
                PluginHost::Gateway,
                cx,
            );
            s.rollback_plugin_flow("provider-std".into(), PluginHost::Gateway, cx);
            s.reload_plugin_flow("provider-std".into(), PluginHost::Gateway, cx);
            s.save_plugin_ui_settings(
                "middleware-redact".into(),
                PluginHost::Gateway,
                "default".into(),
                serde_json::json!({ "restore_response": false, "mode": "strict" }),
                cx,
            );
            s.mutate_pipeline_flow(
                |cfg| {
                    cfg.middlewares.push(MiddlewareBinding {
                        plugin_id: "middleware-audit".into(),
                        enabled: true,
                        ..MiddlewareBinding::default()
                    });
                    if cfg.middlewares.len() >= 2 {
                        cfg.middlewares.swap(0, 1);
                        cfg.middlewares[0].enabled = false;
                    }
                },
                cx,
            );
        });

        let router_active = store
            .read(cx)
            .model()
            .local_plugins()
            .exclusive_slots
            .iter()
            .find(|s| s.slot == "router")
            .and_then(|s| s.active_id.as_deref());
        assert_eq!(router_active, Some("router-alt"));

        let pipe = store.read(cx).model().effective_pipeline_status();
        assert_eq!(pipe.middlewares.len(), 2);
        assert_eq!(pipe.middlewares[0].plugin_id, "middleware-audit");
        assert!(!pipe.middlewares[0].enabled);

        // 3. OTA 检查 -> 下载 -> 重启应用
        store.update(cx, |s, cx| {
            s.ota_check_flow(cx);
            s.ota_download_flow(
                ReleaseOffer {
                    version: "0.9.0".into(),
                    tag: "v0.9.0".into(),
                    asset_name: "zenpie.zip".into(),
                    download_url: "https://example.com/zenpie.zip".into(),
                    checksum_url: "https://example.com/zenpie.zip.sha256".into(),
                    notes_url: None,
                    is_zip: true,
                    is_prerelease: false,
                },
                cx,
            );
            s.ota_restart_and_apply_flow(cx);
        });
        assert!(matches!(
            store.read(cx).model().ota().map(|o| &o.state),
            Some(UpdateState::Ready(_))
        ));
    });
}

#[test]
fn effective_pipeline_status_does_not_fabricate_request_counts() {
    let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
    let pipe = model.effective_pipeline_status();
    assert!(!pipe.middlewares.is_empty());
    for mw in &pipe.middlewares {
        assert_eq!(
            mw.requests_processed, 0,
            "未收到真实网关计数前不得伪造 requests_processed（插件 {}）",
            mw.plugin_id
        );
    }
}

#[gpui_kit::test]
fn pairing_uri_and_plugin_sources_repo_install_and_safe_updates_work(
    cx: &mut gpui_kit::TestAppContext,
) {
    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Plugins, cx));

    cx.update(|cx| {
        // 1. 配对链接（Scheme A）与非法输入拦截
        store.update(cx, |s, cx| {
            assert!(
                s.pair_remote_uri_flow("https://not-a-zenpie-uri".to_string(), cx)
                    .is_err()
            );
        });
        assert!(
            store
                .read(cx)
                .model()
                .peers()
                .iter()
                .all(|p| !p.inference_url.contains("not-a-zenpie-uri"))
        );

        store.update(cx, |s, cx| {
            s.pair_remote_uri_flow(
                "zenpie://connect?url=https%3A%2F%2Fsg-gpu.example.com%3A3625&name=%E6%96%B0%E5%8A%A0%E5%9D%A1%20GPU&key=zpk_live_1234".to_string(), // gitleaks:allow
                cx,
            )
            .expect("valid pairing uri");
        });
        assert!(store.read(cx).model().peers().iter().any(
            |p| p.name == "新加坡 GPU" && p.inference_url == "https://sg-gpu.example.com:3625"
        ));

        // 2. 插件订阅源增删（official 受保护）
        store
            .update(cx, |s, cx| {
                s.add_plugin_source_flow("team-hub".into(), "acme/zenpie-plugins".into(), None, cx)
            })
            .expect("add custom source");
        assert!(
            store
                .read(cx)
                .model()
                .plugin_sources()
                .iter()
                .any(|src| src.id == "team-hub"
                    && src.repository == "https://github.com/acme/zenpie-plugins")
        );
        assert!(
            store
                .update(cx, |s, cx| s
                    .remove_plugin_source_flow("official".into(), cx))
                .is_err()
        );
        store
            .update(cx, |s, cx| {
                s.remove_plugin_source_flow("team-hub".into(), cx)
            })
            .expect("remove custom source");
        assert!(
            store
                .read(cx)
                .model()
                .plugin_sources()
                .iter()
                .all(|src| src.id != "team-hub")
        );

        // 3. GitHub 单仓库直装预览（Stage 0）与安全批量更新 & 观察者刷盘
        store
            .update(cx, |s, cx| {
                s.preview_install_repo_flow("acme/my-plugin".into(), cx)
            })
            .expect("repo preview");
        let approval = store
            .read(cx)
            .model()
            .pending_approval()
            .cloned()
            .expect("stage 0 approval");
        assert_eq!(approval.plugin_id, "my-plugin");
        assert_eq!(approval.repository, "https://github.com/acme/my-plugin");

        store.update(cx, |s, cx| {
            let _ = s.handle_escape(cx);
            s.batch_safe_update_plugins_flow(cx);
            s.flush_observer_flow("observer-audit".into(), cx);
        });
        let model = store.read(cx).model();
        assert_eq!(model.local_plugins().update_count, 0);
        assert!(
            model
                .local_plugins()
                .installed
                .iter()
                .any(|p| p.id == "provider-zenmux" && p.version == "1.2.0")
        );
    });
}

#[gpui_kit::test]
fn plugin_config_save_applies_without_toast(cx: &mut gpui_kit::TestAppContext) {
    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Plugins, cx));
    cx.update(|cx| {
        store.update(cx, |s, cx| {
            s.save_plugin_ui_settings(
                "middleware-redact".into(),
                PluginHost::Gateway,
                "default".into(),
                serde_json::json!({ "mode": "strict" }),
                cx,
            );
        });
        let model = store.read(cx).model();
        assert!(model.toast.is_none(), "配置项改动即生效，不弹提示条");
        let mode = model.plugin_ui_cache["middleware-redact"]
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .and_then(|s| s.fields.iter().find(|f| f.key == "mode"))
            .and_then(|f| f.default.clone());
        assert_eq!(mode, Some(serde_json::json!("strict")));
    });

    let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
    let (_upd_tx, upd_rx) = unbounded_channel::<Update>();
    let live = cx.new(|cx| DesktopStore::from_live_channel(NavTab::Plugins, cmd_tx, upd_rx, cx));
    cx.update(|cx| {
        live.update(cx, |s, cx| {
            s.save_plugin_ui_settings(
                "middleware-redact".into(),
                PluginHost::Gateway,
                "default".into(),
                serde_json::json!({ "mode": "strict" }),
                cx,
            );
        });
        assert!(live.read(cx).model().toast.is_none());
    });
    let mut sent_save = false;
    while let Ok(cmd) = cmd_rx.try_recv() {
        sent_save |= matches!(cmd, Command::PluginAction { .. });
    }
    assert!(sent_save, "Live 模式应发送保存命令");
}
