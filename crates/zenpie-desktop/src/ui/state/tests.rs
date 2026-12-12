use super::*;
use crate::agent_sync::AgentOwnershipMode;
use crate::demo::{AssignmentSyncState, DemoDataset, DemoMode};
use crate::matrix::Capability;
use crate::orrery::math::{NodeStatus, ToolKind, project_active_scene};
use crate::ui::components::{AgentChipState, KeySegmentState, StatusTone};
use crate::ui::shell::{NavBadges, NavTab};

#[test]
fn demo_normal_and_worst_case_boot_cleanly_with_valid_defaults() {
    let mut normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
    assert_eq!(normal.mode(), StoreMode::Demo(DemoMode::Normal));
    assert!(normal.is_demo());
    assert_eq!(normal.managed_agent_count(), (5, 6));
    assert_eq!(normal.selected_agent_id.as_deref(), Some("opencode"));
    assert_eq!(normal.pending_write_count(), 0);
    assert!(normal.current_tps() > 0.0);
    assert!(!normal.is_demo_429_simulated());

    // 平静健康默认基线：顶部三个页签均无告警色点
    assert_eq!(normal.nav_badges(), NavBadges::default());

    // 每个已接管 Agent 均具备独立真实的 TPS 与 TTFT，未接管 Agent 严格为 0.0 / None
    assert!((normal.agent_tps("opencode") - 44.0).abs() < 1e-6);
    assert_eq!(normal.agent_ttft_ms("opencode"), Some(38));
    assert!((normal.agent_tps("claude") - 31.0).abs() < 1e-6);
    assert_eq!(normal.agent_ttft_ms("claude"), Some(52));
    assert!((normal.agent_tps("codex") - 58.0).abs() < 1e-6);
    assert_eq!(normal.agent_ttft_ms("codex"), Some(29));
    assert!((normal.agent_tps("pi") - 22.0).abs() < 1e-6);
    assert_eq!(normal.agent_ttft_ms("pi"), Some(64));
    assert!((normal.agent_tps("zed") - 18.0).abs() < 1e-6);
    assert_eq!(normal.agent_ttft_ms("zed"), Some(47));
    assert_eq!(normal.agent_tps("dsh"), 0.0);
    assert_eq!(normal.agent_ttft_ms("dsh"), None);

    // 按需开启/关闭 429 限流模拟：仅在手动触发时将 Anthropic 切为 Warn 故障转移并可恢复
    assert!(normal.toggle_demo_429_simulation());
    assert!(normal.is_demo_429_simulated());
    assert_eq!(normal.nav_badges().models, Some(StatusTone::Warn));
    assert_eq!(normal.nav_badges().workbench, None);
    assert!(normal.toggle_demo_429_simulation());
    assert!(!normal.is_demo_429_simulated());
    assert_eq!(normal.nav_badges(), NavBadges::default());

    let worst = DesktopModel::from_demo(DemoMode::WorstCase, NavTab::Capabilities);
    assert_eq!(worst.mode(), StoreMode::Demo(DemoMode::WorstCase));
    assert_eq!(worst.active_tab, NavTab::Capabilities);
    assert!(worst.matrix_rows().len() >= 100);
    assert!(worst.selected_agent_id.is_some());

    let empty = DesktopModel::from_demo_dataset(DemoDataset::empty(), NavTab::Workbench);
    assert_eq!(empty.managed_agent_count(), (0, 0));
    assert_eq!(empty.selected_agent_id, None);
    assert_eq!(empty.pending_write_count(), 0);
    assert_eq!(empty.current_tps(), 0.0);
    assert_eq!(empty.nav_badges(), NavBadges::default());

    // 系统抽屉标签与不可逆动作文案统一校验
    assert_eq!(SystemSection::Network.label(), "网络代理");
    assert_eq!(SystemSection::Sync.label(), "跨设备同步");
    assert_eq!(SystemSection::Federation.label(), "远程节点");
    assert_eq!(SystemSection::Updates.label(), "应用更新");
    assert_eq!(
        DangerAction::DeleteMcpServer { id: "demo".into() }.confirm_label(),
        "确认移除"
    );

    // refresh_quotas_demo 确定性 6 步微调循环：每次刷新都驱动游标刻度尺且在 Normal 模式下保持充裕配额
    let initial_zm = normal
        .provider_quotas()
        .entries
        .iter()
        .find(|e| e.provider_id == "zenmux-builder")
        .and_then(|e| e.quota.as_ref())
        .and_then(|q| q.windows.first())
        .and_then(|w| w.usage_percent)
        .expect("zenmux quota");
    let mut prev_zm = initial_zm;
    for _ in 0..6 {
        normal.refresh_quotas_demo();
        let cur = normal
            .provider_quotas()
            .entries
            .iter()
            .find(|e| e.provider_id == "zenmux-builder")
            .and_then(|e| e.quota.as_ref())
            .and_then(|q| q.windows.first())
            .and_then(|w| w.usage_percent)
            .expect("zenmux quota");
        assert!(
            (cur - prev_zm).abs() >= 1.0,
            "每次刷新应产生可感知的配额变动"
        );
        assert!(!normal.is_provider_quota_low("zenmux-builder"));
        prev_zm = cur;
    }
    assert!(
        (prev_zm - initial_zm).abs() < 0.1,
        "6 步循环后应回到基线配额"
    );

    // 将已接管 Agent 切为不接管后，agent_tps / agent_ttft_ms 必须严格归零 / 返回 None
    let mut private_policy = normal
        .find_agent("opencode")
        .expect("opencode")
        .policy
        .clone();
    private_policy.mode = AgentOwnershipMode::Private;
    assert!(normal.save_agent_sync_policy("opencode", private_policy));
    assert_eq!(normal.agent_tps("opencode"), 0.0);
    assert_eq!(normal.agent_ttft_ms("opencode"), None);
}

#[test]
fn bidirectional_workbench_and_capabilities_toggle_stays_synchronized() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
    let initial_pending = model.pending_write_count();
    assert_eq!(initial_pending, 0);

    // 1. 工作台为 pi 开启未分配的 github（MCP）-> 立即变为 PendingWrite，待写入数 +1
    let outcome = model.toggle_tool_assignment("pi", Capability::Mcp, "github");
    match outcome {
        AssignmentToggleOutcome::Toggled {
            assigned,
            sync_state,
            ..
        } => {
            assert!(assigned);
            assert_eq!(sync_state, AssignmentSyncState::PendingWrite);
        }
        other => panic!("期望切换成功，实际得到：{other:?}"),
    }
    assert_eq!(model.pending_write_count(), initial_pending + 1);

    // 能力页 AgentStrip 同步反映 pi 为 PendingWrite
    let github_row = model
        .find_matrix_row_by_id("github")
        .expect("normal 数据集应包含 github")
        .clone();
    let chips = model.capability_agent_chips(&github_row);
    assert!(
        !chips.is_empty() && chips.iter().all(|c| c.icon_path.is_some()),
        "capability_agent_chips 必须为全部已接管 Agent 附带单色 SVG 图标路径"
    );
    let pi_chip = chips
        .iter()
        .find(|c| c.id.as_ref() == "pi")
        .expect("已接管 Agent 条应包含 pi");
    assert_eq!(pi_chip.state, AgentChipState::PendingWrite);
    // 未接管的 dsh 不应出现在能力页 AgentStrip 中（Interaction Convention #7）
    assert!(!chips.iter().any(|c| c.id.as_ref() == "dsh"));

    // 2. 从能力页再次关闭 pi 的 github -> 恢复与已落盘基线一致，待写入数回到初始值
    let revert = model.toggle_tool_assignment("pi", Capability::Mcp, "github");
    match revert {
        AssignmentToggleOutcome::Toggled {
            assigned,
            sync_state,
            ..
        } => {
            assert!(!assigned);
            assert_eq!(sync_state, AssignmentSyncState::Unassigned);
        }
        other => panic!("期望取消分配成功，实际得到：{other:?}"),
    }
    assert_eq!(model.pending_write_count(), initial_pending);

    // 3. 尝试为 zed 分配 Skills（不支持组合）-> 必须显式返回原因，绝不静默修改
    let blocked = model.toggle_tool_assignment("zed", Capability::Skills, "rust-review");
    match blocked {
        AssignmentToggleOutcome::Unsupported { reason } => {
            assert!(reason.contains("Zed"));
        }
        other => panic!("期望拒绝不支持组合，实际得到：{other:?}"),
    }
    assert_eq!(model.pending_write_count(), initial_pending);
}

#[test]
fn capabilities_single_cmd_shift_arrow_selection_and_batch_eligibility_summary() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
    let visible_order: Vec<String> = model
        .matrix_rows()
        .iter()
        .map(|r| r.assignment.id.clone())
        .collect();
    assert!(visible_order.len() >= 8);

    // 单击选中第一项并打开抽屉，再点同一项关闭抽屉
    model.click_capability_row(&visible_order[0]);
    assert_eq!(
        model.capabilities_selected_ids,
        vec![visible_order[0].clone()]
    );
    assert!(model.capabilities_drawer_open);
    model.click_capability_row(&visible_order[0]);
    assert!(!model.capabilities_drawer_open);

    // 方向键只移动选择，不主动打开抽屉
    let moved = model.move_selection(1, &visible_order);
    assert_eq!(moved, Some(visible_order[1].clone()));
    assert!(!model.capabilities_drawer_open);

    // 回车打开抽屉后，方向键移动选择且抽屉保持打开
    model.open_capabilities_drawer();
    assert!(model.capabilities_drawer_open);
    let moved2 = model.move_selection(1, &visible_order);
    assert_eq!(moved2, Some(visible_order[2].clone()));
    assert!(model.capabilities_drawer_open);

    // ⌘ 单击增选一项，进入批量模式
    model.toggle_select(&visible_order[0]);
    assert!(model.is_capabilities_batch_mode());
    assert_eq!(model.capabilities_selected_ids.len(), 2);

    // Shift 范围选择：从 context7 到 rust-review（跨 MCP 与 Skills）
    model.select_single("context7");
    model.select_range("rust-review", &visible_order);
    assert!(model.is_capabilities_batch_mode());
    assert!(model.is_capability_selected("context7"));
    assert!(model.is_capability_selected("rust-review"));

    // 检查批量资格汇总：Zed 应把 Skills 计入 skipped 并给出明确原因
    let summaries = model.capabilities_batch_summary();
    let zed_summary = summaries
        .iter()
        .find(|s| s.agent_id == "zed")
        .expect("批量汇总应包含已接管的 zed");
    assert!(
        !zed_summary.eligibility.skipped.is_empty(),
        "选中含 Skills 时 Zed 必须明确列出跳过的组合与原因"
    );
    assert!(
        zed_summary
            .eligibility
            .skipped
            .iter()
            .all(|s| s.reason.contains("Zed"))
    );

    // 执行批量分配给 Zed：MCP 生效、Skills 显式报告跳过
    let report = model.batch_assign_selected_to_agent("zed", true);
    assert_eq!(report.agent_id, "zed");
    assert!(!report.skipped.is_empty());
    assert!(report.applied_count > 0);
}

#[test]
fn sync_diff_plan_preview_apply_and_rollback_cycle_works_end_to_end() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);

    // 先为 claude 产生一条待写入能力分配，再从能力页点击「预览 Diff」
    let toggled = model.toggle_tool_assignment("claude", Capability::Skills, "docstrata");
    assert!(matches!(toggled, AssignmentToggleOutcome::Toggled { .. }));

    // 从能力页点击「预览 Diff」：跳转工作台、选中 claude 并打开 SyncDiffSession
    let planned = model.open_agent_diff("claude");
    assert!(planned.is_some());
    assert_eq!(model.active_tab, NavTab::Workbench);
    assert_eq!(model.selected_agent_id.as_deref(), Some("claude"));

    let session = model
        .sync_diff_modal
        .as_ref()
        .expect("演示模式应立即产出 Sync Diff 预览");
    assert_eq!(session.agent_id, "claude");
    assert!(session.is_ready_to_apply());
    let diff = session.diff.as_ref().expect("应已计算 PreviewDiff");
    assert!(diff.summary.files_changed >= 1);

    let before_claude_pending = model.agent_pending_count("claude");
    assert!(before_claude_pending >= 1);
    let prev_snapshot = model
        .find_agent("claude")
        .and_then(|a| a.last_snapshot.clone());

    // 确认落盘：清空 claude 待写入计数、关闭模态、记录新快照并点亮 1.4s live 事件
    let new_snapshot = model
        .apply_current_sync_diff_demo()
        .expect("应成功写入并生成新快照");
    assert!(model.sync_diff_modal.is_none());
    assert_eq!(model.agent_pending_count("claude"), 0);
    assert_eq!(
        model
            .find_agent("claude")
            .and_then(|a| a.last_snapshot.as_deref()),
        Some(new_snapshot.as_str())
    );
    assert!(model.is_event_lit("agent:claude", model.now_ms()));

    // 验证 1.4s 事件亮起衰减曲线
    assert!(model.event_lit_intensity("agent:claude", model.now_ms()) > 0.99);
    model.advance_demo_clock_ms(700);
    assert!(model.is_event_lit("agent:claude", model.now_ms()));
    let mid = model.event_lit_intensity("agent:claude", model.now_ms());
    assert!((mid - 0.5).abs() < 0.05);
    model.advance_demo_clock_ms(700);
    assert!(!model.is_event_lit("agent:claude", model.now_ms()));
    assert_eq!(
        model.event_lit_intensity("agent:claude", model.now_ms()),
        0.0
    );

    // 一键回滚：恢复 claude 的待写入状态与旧快照
    let rolled_back = model.rollback_agent_sync_demo("claude", Some(&new_snapshot));
    assert!(rolled_back);
    assert_eq!(model.agent_pending_count("claude"), before_claude_pending);
    assert_eq!(
        model
            .find_agent("claude")
            .and_then(|a| a.last_snapshot.clone()),
        prev_snapshot
    );
}

#[test]
fn cross_page_jump_and_topmost_first_escape_order() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);

    // 从工作台或天体仪点击密钥池 -> 跳转模型页并打开该池抽屉
    model.open_pool_in_models("zenmux-builder");
    assert_eq!(model.active_tab, NavTab::Models);
    assert_eq!(model.models_drawer_pool.as_deref(), Some("zenmux-builder"));
    assert!(model.has_any_right_drawer_open());

    // 单抽屉互斥：打开系统抽屉自动关闭模型页抽屉，绝不双抽屉叠加
    model.open_system_drawer(SystemSection::Network);
    assert_eq!(model.system_drawer, Some(SystemSection::Network));
    assert!(model.models_drawer_pool.is_none());

    // 依次叠加：同步 Diff 模态 -> 危险二次确认 -> 命令面板
    model.begin_plan_agent_sync("claude", false);
    assert!(model.sync_diff_modal.is_some());

    let danger = DangerAction::RemovePoolKey {
        plugin: "provider-zenmux".into(),
        pool: "zenmux-builder".into(),
        key_id: 1,
    };
    assert_eq!(
        model.trigger_danger_action(danger.clone()),
        DangerClickOutcome::Armed(danger.clone())
    );
    assert!(model.is_danger_armed(&danger));

    model.set_command_palette_open(true);
    assert!(model.command_palette_open);

    // Esc 1：先关命令面板
    assert!(model.handle_escape());
    assert!(!model.command_palette_open);
    assert!(model.pending_danger_confirm.is_some());

    // Esc 2：再关危险二次确认
    assert!(model.handle_escape());
    assert!(model.pending_danger_confirm.is_none());
    assert!(model.sync_diff_modal.is_some());

    // Esc 3：再关同步 Diff 模态
    assert!(model.handle_escape());
    assert!(model.sync_diff_modal.is_none());
    assert!(model.system_drawer.is_some());

    // Esc 4：再关系统抽屉
    assert!(model.handle_escape());
    assert!(model.system_drawer.is_none());
    assert!(!model.has_any_right_drawer_open());

    // Esc 5：无浮层可关，返回 false
    assert!(!model.handle_escape());

    // 单独验证当前页详情抽屉的 Esc 关闭
    model.open_pool_in_models("zenmux-builder");
    assert!(model.handle_escape());
    assert!(model.models_drawer_pool.is_none());
}

#[test]
fn pool_strategy_switch_and_key_mutations_update_meter_segments_and_orrery() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);

    // Anthropic 在 Normal 夹具中为 failover，2 把健康密钥 -> [Active, Standby]
    let anthropic = model
        .find_pool("anthropic")
        .expect("normal 数据集应包含 anthropic 池")
        .clone();
    let before_segs = model.pool_meter_segments(&anthropic);
    assert_eq!(before_segs[0], KeySegmentState::Active);
    assert!(before_segs.contains(&KeySegmentState::Standby));

    // 切换为 round_robin -> 所有健康启用密钥均变为 Active
    assert!(model.set_pool_strategy("provider-std", "anthropic", "round_robin"));
    let after_pool = model
        .find_pool("anthropic")
        .expect("anthropic 池应存在")
        .clone();
    let after_segs = model.pool_meter_segments(&after_pool);
    assert!(!after_segs.contains(&KeySegmentState::Standby));
    assert!(
        after_segs
            .iter()
            .filter(|s| **s == KeySegmentState::Active)
            .count()
            >= 2
    );

    // 停用第 2 把密钥 -> 计量竖条变 Disabled，天体仪中该 Key 不生成卫星但仍计入总数
    let before_scene = project_active_scene(&model.orrery_scene_input());
    let before_anthropic = before_scene
        .pools
        .iter()
        .find(|p| p.id == "anthropic")
        .expect("anthropic 池应出现在天体仪上");
    assert_eq!(before_anthropic.total_keys, 3);
    assert_eq!(before_anthropic.available_keys, 2);

    let key2_id = after_pool.keys[1].id;
    model
        .key_meta
        .entry(("provider-std".into(), "anthropic".into(), key2_id))
        .or_default()
        .disabled = true;
    let disabled_pool = model
        .find_pool("anthropic")
        .expect("anthropic 池应存在")
        .clone();
    let disabled_segs = model.pool_meter_segments(&disabled_pool);
    assert_eq!(disabled_segs[1], KeySegmentState::Disabled);

    let scene_input = model.orrery_scene_input();
    let active = project_active_scene(&scene_input);
    let projected_anthropic = active
        .pools
        .iter()
        .find(|p| p.id == "anthropic")
        .expect("被接管 Agent 使用的 anthropic 池应出现在天体仪上");
    assert_eq!(projected_anthropic.total_keys, 3);
    assert_eq!(projected_anthropic.available_keys, 1);

    // 永久移除已停用的第 3 把密钥 -> 总密钥数减至 2
    let key3_id = disabled_pool.keys[2].id;
    assert!(model.remove_pool_key("provider-std", "anthropic", key3_id));
    let after_remove = project_active_scene(&model.orrery_scene_input());
    let projected_after_remove = after_remove
        .pools
        .iter()
        .find(|p| p.id == "anthropic")
        .expect("anthropic 池仍应存在");
    assert_eq!(projected_after_remove.total_keys, 2);
    assert_eq!(projected_after_remove.available_keys, 1);
}

#[test]
fn orrery_scene_projection_filters_unmanaged_agents_and_unused_resources() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
    let input = model.orrery_scene_input();
    let active = project_active_scene(&input);

    // 6 个 Agent 中仅 5 个已接管，dsh 为 Private 不应出现在天体仪上
    assert_eq!(active.agents.len(), 5);
    assert!(!active.agents.iter().any(|a| a.id == "dsh"));

    // MiniMax CN 未被任何已接管 Agent 路由使用，不应出现在天体仪上
    assert!(!active.pools.iter().any(|p| p.id == "minimax-cn"));

    // 天体仪可用密钥口径与工作台路由条、模型页严格一致（排除停用与限流密钥）
    for projected in &active.pools {
        let kp = model
            .find_pool(&projected.id)
            .expect("天体仪激活池应存在于 keypools");
        assert_eq!(
            (projected.available_keys, projected.total_keys),
            model.pool_available_key_counts(kp),
            "密钥池 {} 的天体仪可用计数应与工作台/模型页完全一致",
            projected.id
        );
    }
    let zenmux = active
        .pools
        .iter()
        .find(|p| p.id == "zenmux-builder")
        .expect("zenmux-builder 池应出现在天体仪上");
    assert_eq!((zenmux.available_keys, zenmux.total_keys), (3, 3));
    assert_eq!(zenmux.status, NodeStatus::Neutral);
    let anthropic = active
        .pools
        .iter()
        .find(|p| p.id == "anthropic")
        .expect("anthropic 池应出现在天体仪上");
    assert_eq!((anthropic.available_keys, anthropic.total_keys), (2, 3));
    assert_eq!(anthropic.status, NodeStatus::Neutral);
    let openai = active
        .pools
        .iter()
        .find(|p| p.id == "openai")
        .expect("openai 应在激活池中");
    assert_eq!(openai.status, NodeStatus::Neutral);

    // 手动触发 429 模拟后，仅 Anthropic 变为 Warn（可用密钥降至 1/3），其余池保持 Neutral
    assert!(model.toggle_demo_429_simulation());
    let failover_scene = project_active_scene(&model.orrery_scene_input());
    let anthropic_warn = failover_scene
        .pools
        .iter()
        .find(|p| p.id == "anthropic")
        .expect("anthropic 应在激活池中");
    assert_eq!(anthropic_warn.status, NodeStatus::Warn);
    assert_eq!(
        (anthropic_warn.available_keys, anthropic_warn.total_keys),
        (1, 3)
    );
    let openai_still_calm = failover_scene
        .pools
        .iter()
        .find(|p| p.id == "openai")
        .expect("openai 仍在激活池中");
    assert_eq!(openai_still_calm.status, NodeStatus::Neutral);

    // 未分配的 linear-docs / sql-tuning 不应出现在天体仪工具星点中
    assert!(!active.tools.iter().any(|t| t.id == "linear-docs"));
    assert!(!active.tools.iter().any(|t| t.id == "sql-tuning"));
    assert!(
        active
            .tools
            .iter()
            .any(|t| t.id == "context7" && t.kind == ToolKind::Mcp)
    );
    assert!(
        active
            .tools
            .iter()
            .any(|t| t.id == "tool:tools-web-search::web_search" && t.kind == ToolKind::WebSearch)
    );
    assert!(
        active
            .tools
            .iter()
            .any(|t| t.id == "rust-review" && t.kind == ToolKind::Skill)
    );

    // 近期真实追踪可映射为天体仪路由光点
    let routes = model.recent_orrery_routes();
    assert!(!routes.is_empty());
}
