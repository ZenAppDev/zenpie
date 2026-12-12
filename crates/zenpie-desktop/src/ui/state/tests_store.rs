use gpui_kit::AppContext as _;
use tokio::sync::mpsc::unbounded_channel;

use super::helpers::current_unix_ms;
use super::*;
use crate::demo::{DemoDataset, DemoMode};
use crate::federation::TraceRow;
use crate::matrix::Capability;
use crate::session::{Command, Update};
use crate::ui::shell::NavTab;

#[gpui_kit::test]
fn desktop_store_entity_bridges_live_channel_updates_and_commands(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
    let (upd_tx, upd_rx) = unbounded_channel::<Update>();

    let store = cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

    let demo = DemoDataset::normal();
    upd_tx
        .send(Update::SseConnected(true))
        .expect("send sse connected");
    upd_tx
        .send(Update::Overview(demo.to_live_overview()))
        .expect("send overview");
    upd_tx
        .send(Update::Agents(demo.to_live_agents()))
        .expect("send agents");
    upd_tx
        .send(Update::KeyPools(demo.keypools.clone()))
        .expect("send keypools");
    upd_tx
        .send(Update::Snapshot(
            Vec::new(),
            demo.matrix_rows.clone(),
            demo.agents.iter().map(|a| a.agent_id.clone()).collect(),
        ))
        .expect("send snapshot");

    cx.run_until_parked();

    store.read_with(cx, |s, _| {
        assert_eq!(s.mode(), StoreMode::Live);
        assert!(s.model().is_sse_connected());
        assert_eq!(s.model().managed_agent_count(), (5, 6));
        assert_eq!(s.model().keypools().len(), demo.keypools.len());
    });

    // 在 Live 模式下触发切换工具分配、刷新配额、切换路由策略与二次确认删除
    store.update(cx, |s, cx| {
        let outcome = s.toggle_tool_assignment("pi", Capability::Mcp, "github", cx);
        assert!(matches!(outcome, AssignmentToggleOutcome::Toggled { .. }));
        s.refresh_provider_quotas(cx);
        s.set_pool_strategy("provider-std", "anthropic", "round_robin", cx);

        let del = DangerAction::DeleteMcpServer {
            id: "linear-docs".into(),
        };
        assert!(matches!(
            s.trigger_danger_action(del.clone(), cx),
            DangerClickOutcome::Armed(_)
        ));
        assert!(matches!(
            s.trigger_danger_action(del, cx),
            DangerClickOutcome::Confirmed(_)
        ));
    });

    let mut received = Vec::new();
    while let Ok(cmd) = cmd_rx.try_recv() {
        received.push(cmd);
    }
    assert!(received.iter().any(|c| matches!(c, Command::SaveMatrix(_))));
    assert!(
        received
            .iter()
            .any(|c| matches!(c, Command::RefreshProviderQuotas))
    );
    assert!(
        received
            .iter()
            .any(|c| matches!(c, Command::SetPoolStrategy { .. }))
    );
    assert!(
        received
            .iter()
            .any(|c| matches!(c, Command::DeleteMcpServer { id } if id == "linear-docs"))
    );
}

#[gpui_kit::test]
fn desktop_store_demo_mode_mutates_without_daemon(cx: &mut gpui_kit::TestAppContext) {
    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));

    store.update(cx, |s, cx| {
        assert!(s.model().is_demo());
        let before_usage = s
            .model()
            .provider_quotas()
            .entries
            .iter()
            .find(|e| e.provider_id == "zenmux-builder")
            .and_then(|e| e.quota.as_ref())
            .and_then(|q| q.windows.first())
            .and_then(|w| w.usage_percent)
            .expect("zenmux 初始配额应存在");
        s.refresh_provider_quotas(cx);
        assert!(s.model().is_event_lit("quotas", s.model().now_ms()));
        let after_usage = s
            .model()
            .provider_quotas()
            .entries
            .iter()
            .find(|e| e.provider_id == "zenmux-builder")
            .and_then(|e| e.quota.as_ref())
            .and_then(|q| q.windows.first())
            .and_then(|w| w.usage_percent)
            .expect("刷新后 zenmux 配额应存在");
        assert!(
            (after_usage - before_usage).abs() >= 1.0,
            "刷新演示配额应微调用量占比以驱动游标弹簧（before={before_usage}, after={after_usage}）"
        );

        // 验证 DesktopStore 按需切换 429 限流模拟
        assert!(!s.model().is_demo_429_simulated());
        s.toggle_demo_429_simulation(cx);
        assert!(s.model().is_demo_429_simulated());
        s.toggle_demo_429_simulation(cx);
        assert!(!s.model().is_demo_429_simulated());

        s.set_provider_model_enabled("provider-std", "openai", "gpt-5.4", false, cx);
        let openai_entry = s
            .model()
            .provider_models()
            .providers
            .iter()
            .find(|p| p.provider_id == "openai")
            .expect("openai 目录应存在");
        assert_eq!(openai_entry.enabled_count, 0);

        s.set_mcp_enabled(false, cx);
        assert!(!s.model().is_mcp_enabled());
        s.set_skills_enabled(false, cx);
        assert!(!s.model().is_skills_enabled());

        s.test_mcp_server("context7", cx);
        let test_res = s
            .model()
            .mcp_test_result("context7")
            .expect("演示模式测活应立即返回结果");
        assert!(test_res.ok);
        assert!(s.model().is_event_lit("mcp:context7", s.model().now_ms()));
    });
}

#[gpui_kit::test]
fn desktop_store_live_sync_diff_and_trace_routes_work_end_to_end(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
    let (upd_tx, upd_rx) = unbounded_channel::<Update>();

    let store =
        cx.new(|cx| DesktopStore::from_live_channel(NavTab::Capabilities, cmd_tx, upd_rx, cx));

    let demo = DemoDataset::normal();
    upd_tx
        .send(Update::Agents(demo.to_live_agents()))
        .expect("send agents");
    upd_tx
        .send(Update::KeyPools(demo.keypools.clone()))
        .expect("send keypools");
    upd_tx
        .send(Update::Snapshot(
            Vec::new(),
            demo.matrix_rows.clone(),
            demo.agents.iter().map(|a| a.agent_id.clone()).collect(),
        ))
        .expect("send snapshot");
    cx.run_until_parked();

    // 1. 能力页触发 open_agent_diff -> 切换至工作台并发送 PlanAgentSync
    store.update(cx, |s, cx| {
        s.open_agent_diff("claude", cx);
        assert_eq!(s.model().active_tab, NavTab::Workbench);
        assert_eq!(s.model().selected_agent_id.as_deref(), Some("claude"));
        let modal = s
            .model()
            .sync_diff_modal
            .as_ref()
            .expect("实时模式应先打开加载中的 Diff 模态");
        assert!(modal.loading);
    });
    assert!(matches!(
        cmd_rx.try_recv().expect("PlanAgentSync command"),
        Command::PlanAgentSync { ref plugin_id, .. } if plugin_id == "agent-claude"
    ));

    // 2. 后端返回 AgentPreview -> 自动计算 PreviewDiff 并进入可应用态
    let preview = demo
        .previews
        .get("agent-claude")
        .expect("normal 夹具应包含 agent-claude 预览")
        .clone();
    upd_tx
        .send(Update::AgentPreview {
            plugin_id: "agent-claude".into(),
            preview,
        })
        .expect("send agent preview");
    cx.run_until_parked();

    store.update(cx, |s, cx| {
        let modal = s
            .model()
            .sync_diff_modal
            .as_ref()
            .expect("模态应已填充预览");
        assert!(modal.is_ready_to_apply());
        assert!(modal.diff.is_some());
        assert!(s.apply_sync_diff(cx));
        assert!(
            s.model()
                .sync_diff_modal
                .as_ref()
                .is_some_and(|m| m.applying)
        );
    });
    assert!(matches!(
        cmd_rx.try_recv().expect("ApplyAgentSync command"),
        Command::ApplyAgentSync { ref plugin_id, .. } if plugin_id == "agent-claude"
    ));

    // 3. 后端返回 AgentSynced -> 关闭模态、写入新快照并点亮 live 事件
    upd_tx
        .send(Update::AgentSynced {
            plugin_id: "agent-claude".into(),
            snapshot: "snap-live-99".into(),
        })
        .expect("send agent synced");
    cx.run_until_parked();

    store.read_with(cx, |s, _| {
        assert!(s.model().sync_diff_modal.is_none());
        assert_eq!(
            s.model()
                .find_agent("claude")
                .and_then(|a| a.last_snapshot.as_deref()),
            Some("snap-live-99")
        );
        assert!(s.model().is_event_lit("agent:claude", s.model().now_ms()));
    });

    // 4. 后端推送近期真实 TraceRow -> 产出天体仪 RouteRequest 与真实 TPS
    let now_ms = current_unix_ms();
    let live_row = TraceRow {
        request_id: "req_live_001".into(),
        started_at_ms: now_ms.saturating_sub(4_000),
        kind: "inference".into(),
        agent: "claude".into(),
        target: "claude-opus-4-6".into(),
        provider: "anthropic".into(),
        status: 200,
        total_ms: 2_250,
        ttft_ms: Some(250),
        output_tokens: Some(240),
        ..TraceRow::default()
    };
    upd_tx
        .send(Update::Traces(vec![live_row]))
        .expect("send live traces");
    cx.run_until_parked();

    store.update(cx, |s, _| {
        // 240 tokens / (2250 - 250 = 2000ms) = 120.0 TPS
        let tps = s.model().current_tps();
        assert!((tps - 120.0).abs() < 1e-6, "期望 120.0 TPS，实际 {tps}");
        let routes = s.model.drain_new_orrery_routes();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].agent_id, "claude");
        assert_eq!(routes[0].pool_id, "anthropic");
    });
}

#[test]
fn phase_a_foundation_unprobed_demo_fixtures_and_reactive_updates() {
    // 1. 首次启动未探测本机 Agent 模式
    let unprobed = DesktopModel::new_demo_unprobed(DemoMode::Normal);
    assert!(!unprobed.is_agents_probed());
    assert!(unprobed.agents().is_empty());
    assert!(unprobed.selected_agent_id.is_none());
    assert!(!unprobed.demo_unprobed_agents.is_empty());

    // 2. Normal 演示夹具完整水合（远程节点模型/工具、多跳追踪、插件 UI、快照、漂移路径）
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
    assert!(model.is_agents_probed());
    assert!(
        model
            .detailed_models()
            .iter()
            .any(|m| m.id == "hk-gpu/deepseek-r1" && m.owned_by == "peer:hk-gpu")
    );
    assert!(model.find_matrix_row_by_id("peer:hk-gpu").is_some());
    assert!(
        model
            .trace_rows()
            .iter()
            .any(|t| t.request_id == "req_demo_fallback_08" && t.hops.len() == 2)
    );
    assert!(model.plugin_ui("middleware-redact").is_some());
    assert!(!model.peers().is_empty());
    assert!(model.demo_drift_paths.contains_key("agent-claude"));

    // 3. 响应式 Update：Drift / HubOutcome / SyncSnapshotExported / SyncSnapshotImported
    let drift_events = model.apply_update(Update::AgentSyncDrift {
        plugin_id: "agent-claude".into(),
        path: "~/.claude/CLAUDE.md".into(),
        message: "~/.claude/CLAUDE.md 已被手动修改，已暂停自动覆盖".into(),
    });
    assert!(!drift_events.is_empty());
    assert_eq!(model.sync_drift_path(), Some("~/.claude/CLAUDE.md"));
    assert_eq!(
        model
            .sync_diff_modal
            .as_ref()
            .and_then(|m| m.drift_path.as_deref()),
        Some("~/.claude/CLAUDE.md")
    );

    model.apply_update(Update::HubOutcome {
        tag: "oauth:github-copilot".into(),
        done: true,
        result: Ok(crate::hub::Response::ProviderAuthorized(
            serde_json::json!({
                "verification_uri": "https://github.com/login/device",
                "user_code": "ABCD-1234",
                "expires_in": 900
            }),
        )),
    });
    let flow = model.oauth_flow().expect("oauth flow");
    assert_eq!(flow.stage, OAuthFlowStage::AwaitingUser);
    assert_eq!(flow.user_code.as_deref(), Some("ABCD-1234"));

    model.apply_update(Update::SyncSnapshotExported(Ok("{\"files\":{}}".into())));
    assert_eq!(model.sync_snapshot_export(), Some("{\"files\":{}}"));

    model.apply_update(Update::SyncSnapshotImported(Ok("已导入 2 个配置项".into())));
    assert_eq!(
        model.sync_snapshot_import_status(),
        Some(&Ok("已导入 2 个配置项".to_string()))
    );
}

#[test]
fn dual_entry_context_bus_single_drawer_exclusion_and_live_p0_5_contract() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);

    // 1. 双入口上下文总线：从工作台带来源 Agent 跳往模型页，关闭抽屉并置自动聚焦标志
    model.open_system_drawer(SystemSection::Network);
    assert!(model.has_any_right_drawer_open());
    model.jump_to_intake_for_agent("agent-claude", NavTab::Models);
    assert_eq!(model.active_tab, NavTab::Models);
    assert!(!model.has_any_right_drawer_open());
    assert_eq!(model.intake_origin_agent(), Some("claude"));
    assert!(!model.take_focus_intake_for(NavTab::Capabilities));
    assert!(model.take_focus_intake_for(NavTab::Models));
    assert!(!model.take_focus_intake_for(NavTab::Models));

    // 2. open_pending_sync_diff 从任意页签就地弹出（优先 intake_origin_agent，不强切页签）
    let _ = model.toggle_tool_assignment("claude", Capability::Mcp, "tool:tools-web-search::fetch");
    assert!(model.open_pending_sync_diff(None).is_some());
    assert_eq!(model.active_tab, NavTab::Models);
    assert_eq!(
        model.sync_diff_modal.as_ref().map(|m| m.agent_id.as_str()),
        Some("claude")
    );
    assert_eq!(model.take_intake_origin_agent().as_deref(), Some("claude"));
    model.close_sync_diff_modal();

    // 3. P0 #5：ProviderAuthorized 优先读取 auth_id / auth-id，回退 state / device_code
    model.apply_update(Update::HubOutcome {
        tag: "oauth:authorize:copilot".into(),
        done: true,
        result: Ok(crate::hub::Response::ProviderAuthorized(
            serde_json::json!({
                "verification_uri": "https://github.com/login/device",
                "user_code": "AUTH-7777",
                "auth_id": "primary-auth-id-01",
                "state": "legacy-state",
                "device_code": "legacy-device"
            }),
        )),
    });
    assert_eq!(
        model.oauth_flow().and_then(|f| f.state_token.as_deref()),
        Some("primary-auth-id-01")
    );

    // 4. P0 #5：Live McpServerSaved 与 Response::Added 自动关闭对应抽屉并写入高亮 ID
    model.intake_drawer = Some(IntakeDraftState::default());
    model.apply_update(Update::HubOutcome {
        tag: "mcp:save".into(),
        done: true,
        result: Ok(crate::hub::Response::McpServerSaved(
            zenpie_api::McpServerInfo {
                plugin_id: "mcp-hub".into(),
                id: "notion-live".into(),
                label: "Notion".into(),
                url: "https://mcp.notion.com/mcp".into(),
                auth_pool: None,
                auth_headers: Vec::new(),
                source: None,
            },
        )),
    });
    assert!(model.intake_drawer().is_none());
    assert_eq!(model.newly_added_highlight_id(), Some("notion-live"));

    model.custom_provider_drawer = Some(CustomProviderDraft {
        id: "acme-vllm".into(),
        label: "Acme vLLM".into(),
        protocol: "openai".into(),
        base_url: "http://127.0.0.1:8000/v1".into(),
        initial_api_key: String::new(),
        editing_id: None,
        saving: true,
        error: None,
    });
    model.apply_update(Update::HubOutcome {
        tag: "provider_std:save:acme-vllm".into(),
        done: true,
        result: Ok(crate::hub::Response::Added("已保存".into())),
    });
    assert!(model.custom_provider_drawer().is_none());
    assert_eq!(model.newly_added_highlight_id(), Some("acme-vllm"));
}

#[gpui_kit::test]
fn ui_scale_zoom_shortcuts_clamp_and_reset(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::AppContext as _;

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    cx.update(|cx| {
        assert_eq!(store.read(cx).model().ui_scale_percent(), 100);
        for _ in 0..8 {
            store.update(cx, |s, cx| s.adjust_ui_scale_step(1, cx));
        }
        assert_eq!(store.read(cx).model().ui_scale_percent(), 125);
        for _ in 0..10 {
            store.update(cx, |s, cx| s.adjust_ui_scale_step(-1, cx));
        }
        assert_eq!(store.read(cx).model().ui_scale_percent(), 90);
        store.update(cx, |s, cx| s.reset_ui_scale(cx));
        assert_eq!(store.read(cx).model().ui_scale_percent(), 100);
    });
}

#[gpui_kit::test]
fn danger_arm_expires_after_four_seconds_and_live_probes_track_pending_state(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
    let (upd_tx, upd_rx) = unbounded_channel::<Update>();
    let store = cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));
    cx.run_until_parked();
    while cmd_rx.try_recv().is_ok() {}

    // 第一次点击只武装，4 秒内不再点击就自动解除，之后的点击重新从武装开始。
    store.update(cx, |s, cx| {
        let outcome = s.trigger_danger_action(DangerAction::RestartDaemon, cx);
        assert_eq!(
            outcome,
            DangerClickOutcome::Armed(DangerAction::RestartDaemon)
        );
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(3_900));
    cx.run_until_parked();
    store.read_with(cx, |s, _| {
        assert!(s.model().is_danger_armed(&DangerAction::RestartDaemon));
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    store.read_with(cx, |s, _| {
        assert!(!s.model().is_danger_armed(&DangerAction::RestartDaemon));
    });
    assert!(cmd_rx.try_recv().is_err(), "只武装不应发送重启指令");

    // 武装后再次点击才发送重启指令。
    store.update(cx, |s, cx| {
        s.trigger_danger_action(DangerAction::RestartDaemon, cx);
        let outcome = s.trigger_danger_action(DangerAction::RestartDaemon, cx);
        assert_eq!(
            outcome,
            DangerClickOutcome::Confirmed(DangerAction::RestartDaemon)
        );
    });
    assert!(matches!(cmd_rx.try_recv(), Ok(Command::RestartDaemon)));

    // MCP 测活：发出后处于测试中，收到结果即结束。
    store.update(cx, |s, cx| {
        s.test_mcp_server("context7", cx);
        assert!(s.model().is_probing("mcp:context7"));
    });
    upd_tx
        .send(Update::McpServerTested(zenpie_api::McpServerTestResult {
            id: "context7".into(),
            ok: true,
            tool_count: Some(2),
            latency_ms: 40,
            message: None,
        }))
        .expect("send mcp result");
    cx.run_until_parked();
    store.read_with(cx, |s, _| assert!(!s.model().is_probing("mcp:context7")));

    // 远程节点测活：没有收到结果时，10 秒后自动结束测试中状态。
    store.update(cx, |s, cx| {
        s.probe_peer_flow("hk-gpu".into(), cx);
        assert!(s.model().is_probing("peer:hk-gpu"));
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(10_100));
    cx.run_until_parked();
    store.read_with(cx, |s, _| assert!(!s.model().is_probing("peer:hk-gpu")));
}
