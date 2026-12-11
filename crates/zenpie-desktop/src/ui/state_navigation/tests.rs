use crate::demo::DemoMode;
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopModel, RuntimeConsoleTab};

#[test]
fn agent_reorder_syncs_orrery_and_managed_agents_and_resets() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
    let original: Vec<String> = model.agents().iter().map(|a| a.agent_id.clone()).collect();
    assert!(original.len() >= 3);
    let first = original[0].clone();
    let third = original[2].clone();

    assert!(!model.has_custom_agent_order());
    assert!(model.reorder_agent(&third, &first, false));
    assert!(model.has_custom_agent_order());
    assert_eq!(model.agents()[0].agent_id, third);
    assert_eq!(model.prefs().agent_order[0], third);

    // 天体仪西侧子午弧与全局 AgentStrip（managed_agents）必须严格与侧栏同序
    let orrery_ids: Vec<String> = model
        .orrery_scene_input()
        .agents
        .into_iter()
        .map(|a| a.id)
        .collect();
    let managed_ids: Vec<String> = model
        .managed_agents()
        .into_iter()
        .map(|a| a.agent_id.clone())
        .collect();
    assert_eq!(orrery_ids[0], third);
    assert_eq!(managed_ids[0], third);

    assert!(model.reset_agent_order());
    assert!(!model.has_custom_agent_order());
    let restored: Vec<String> = model.agents().iter().map(|a| a.agent_id.clone()).collect();
    assert_eq!(restored, original);
}

#[test]
fn runtime_console_and_nav_back_stack_restore_exact_context() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
    assert!(model.select_agent("codex"));
    assert!(!model.is_runtime_console_open());

    model.open_runtime_console(RuntimeConsoleTab::Traces, Some("req_demo_01".into()));
    assert!(model.is_runtime_console_open());
    assert_eq!(model.runtime_console_tab(), RuntimeConsoleTab::Traces);
    assert_eq!(model.nav_return_label(), Some("工作台"));
    assert_eq!(
        model.take_focused_trace_request_id().as_deref(),
        Some("req_demo_01")
    );

    assert!(model.navigate_back());
    assert!(!model.is_runtime_console_open());
    assert_eq!(model.active_tab, NavTab::Workbench);
    assert_eq!(model.selected_agent_id.as_deref(), Some("codex"));
}

#[test]
fn staging_summary_tracks_rules_and_discard_restores_baseline() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
    assert_eq!(model.total_staged_changes_count(), 0);

    let toggled = model.toggle_agent_global_rules_sync("opencode");
    assert!(toggled.is_some());
    assert!(model.total_staged_changes_count() >= 1);
    assert!(
        model
            .dirty_agents_summary()
            .iter()
            .any(|d| d.agent_id == "opencode")
    );

    let _ = model.discard_all_staged_changes();
    assert_eq!(model.total_staged_changes_count(), 0);
    assert!(model.dirty_agents_summary().is_empty());
}
