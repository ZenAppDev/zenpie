use super::*;

#[test]
fn eligibility_engine_is_consistent_across_short_and_plugin_ids() {
    // Zed 不支持 Skills，且给出 DESIGN.md 约定的事实原因
    let zed_short = check_tool_eligibility("zed", Capability::Skills, "rust-review");
    let zed_plugin = check_tool_eligibility("agent-zed", Capability::Skills, "rust-review");
    assert_eq!(zed_short, zed_plugin);
    assert_eq!(
        zed_short,
        EligibilityResult::Unsupported {
            reason: "Zed 没有 Skills 机制".into(),
        }
    );

    // Zed 支持 MCP
    assert!(check_tool_eligibility("zed", Capability::Mcp, "context7").is_eligible());
    assert!(
        check_tool_eligibility("agent-zed", Capability::Mcp, "tool:tools-web-search::fetch")
            .is_eligible()
    );

    // Dsh 不支持 Skills
    assert!(!check_tool_eligibility("dsh", Capability::Skills, "verify-test").is_eligible());
    assert!(check_tool_eligibility("dsh", Capability::Mcp, "context7").is_eligible());

    // 其余 4 家官方 Agent 同时支持 MCP 与 Skills
    for agent in ["opencode", "claude", "codex", "pi"] {
        assert!(
            check_tool_eligibility(agent, Capability::Mcp, "context7").is_eligible(),
            "{agent} 应支持 MCP"
        );
        assert!(
            check_tool_eligibility(agent, Capability::Skills, "rust-review").is_eligible(),
            "{agent} 应支持 Skills"
        );
    }

    // 空标识明确返回原因
    assert!(!check_tool_eligibility("", Capability::Mcp, "context7").is_eligible());
    assert!(!check_tool_eligibility("claude", Capability::Mcp, "  ").is_eligible());
}

#[test]
fn eligibility_policy_and_batch_summary_match_single_source_of_truth() {
    let ds = DemoDataset::normal();
    let private_policy = AgentSyncPolicy {
        mode: AgentOwnershipMode::Private,
        ..AgentSyncPolicy::default()
    };
    let res =
        ds.eligibility
            .check_with_policy("claude", &private_policy, Capability::Mcp, "context7");
    assert!(!res.is_eligible());
    assert!(res.reason().is_some_and(|r| r.contains("不接管")));

    // 对 Zed 批量检查全部矩阵条目：全部 Skills 应被跳过且原因统一为 "Zed 没有 Skills 机制"
    let batch = ds.eligibility.summarize_batch("zed", &ds.matrix_rows);
    let skill_count = ds
        .matrix_rows
        .iter()
        .filter(|r| r.capability == Capability::Skills)
        .count();
    let mcp_count = ds
        .matrix_rows
        .iter()
        .filter(|r| r.capability == Capability::Mcp)
        .count();
    assert_eq!(batch.eligible_count, mcp_count);
    assert_eq!(batch.skipped.len(), skill_count);
    for skipped in &batch.skipped {
        assert_eq!(skipped.reason, "Zed 没有 Skills 机制");
    }

    // 与逐行 assignment_state 结论严格一致
    for row in &ds.matrix_rows {
        let (state, reason) = ds.assignment_state("zed", row);
        if row.capability == Capability::Skills {
            assert_eq!(state, AssignmentSyncState::Unsupported);
            assert_eq!(reason.as_deref(), Some("Zed 没有 Skills 机制"));
        } else {
            assert_ne!(state, AssignmentSyncState::Unsupported);
            assert!(reason.is_none());
        }
    }
}

#[test]
fn normal_dataset_covers_all_required_entities_and_states() {
    let ds = DemoDataset::for_mode(DemoMode::Normal);
    assert_eq!(ds.mode, DemoMode::Normal);
    assert_eq!(ds.agents.len(), 6, "应包含全部 6 个官方 Agent");
    assert_eq!(ds.managed_agent_count(), (5, 6), "5 接管 + 1 未接管");

    let agent_ids: BTreeSet<&str> = ds.agents.iter().map(|a| a.agent_id.as_str()).collect();
    for expected in ["opencode", "claude", "codex", "pi", "dsh", "zed"] {
        assert!(agent_ids.contains(expected), "缺少官方 Agent: {expected}");
    }

    // 4 个模型密钥池：全部活跃密钥池健康无 429 限流，另含 1 把已停用密钥与 1 个未使用池
    assert_eq!(ds.keypools.len(), 4);
    assert!(ds.is_pool_used("anthropic"));
    assert!(ds.is_pool_used("zenmux-builder"));
    assert!(ds.is_pool_used("openai"));
    assert!(!ds.is_pool_used("minimax-cn"), "MiniMax 应为未使用池");
    assert_eq!(ds.active_pools().len(), 3);
    assert!(
        ds.keypools
            .iter()
            .flat_map(|kp| kp.keys.iter())
            .all(|k| k.health != "cooldown" && k.cooldown_secs.is_none()),
        "Normal 默认基线不应在启动时注入 429 限流密钥"
    );

    // 所有配额窗口保持充裕（剩余 >= 45%），默认启动保持平静无告警
    let has_low_quota = ds.provider_quotas.entries.iter().any(|e| {
        e.quota.as_ref().is_some_and(|q| {
            q.windows
                .iter()
                .any(|w| w.usage_percent.is_some_and(|u| (100.0 - u) < 45.0))
        })
    });
    assert!(
        !has_low_quota,
        "Normal 默认基线所有配额应健康充裕（>= 45%）"
    );

    // 全部 5 个接管 Agent 均已干净同步（0 待写入）
    assert_eq!(ds.pending_change_count(), 0);
    assert!(ds.agents.iter().all(|a| !a.pending_sync));

    // 校验默认基线中的稳定分配态（Synced / Unassigned / Unsupported）
    let mut seen_states = BTreeSet::new();
    for agent in &ds.agents {
        for row in &ds.matrix_rows {
            let (state, _) = ds.assignment_state(&agent.agent_id, row);
            seen_states.insert(format!("{state:?}"));
        }
    }
    for expected in ["Synced", "Unassigned", "Unsupported"] {
        assert!(
            seen_states.contains(expected),
            "Normal 数据集缺少分配状态：{expected}"
        );
    }
    assert!(!seen_states.contains("PendingWrite"));
    assert!(!seen_states.contains("PendingRemove"));

    // 同步 Preview 可直接经 diff_util 生成结构化差异
    let claude_diff = ds
        .preview_diff("agent-claude")
        .expect("claude preview diff");
    assert!(claude_diff.summary.files_changed >= 2);
    assert!(claude_diff.summary.lines_added > 0);

    // 可转换为无头会话结构（9 把密钥中 8 把健康、1 把已停用）
    assert_eq!(ds.to_live_agents().len(), 6);
    let overview = ds.to_live_overview();
    assert_eq!(overview.status.instance_id, ds.gateway_status.instance_id);
    assert_eq!(ds.keypools.len(), 4);
    let total_keys: usize = ds.keypools.iter().map(|kp| kp.keys.len()).sum();
    let healthy_keys: usize = ds
        .keypools
        .iter()
        .flat_map(|kp| {
            kp.keys.iter().map(|k| {
                let disabled = ds
                    .key_meta
                    .get(&(kp.plugin.clone(), kp.pool.clone(), k.id))
                    .is_some_and(|m| m.disabled);
                usize::from(!disabled && k.health == "healthy")
            })
        })
        .sum();
    assert_eq!((healthy_keys, total_keys), (8, 9));
    assert_eq!(ds.to_trace_rows().len(), ds.traces.len());
}

#[test]
fn worst_case_dataset_meets_break_ui_stress_criteria() {
    let ds = DemoDataset::for_mode(DemoMode::WorstCase);
    assert_eq!(ds.mode, DemoMode::WorstCase);

    // 120+ 字符模型 ID 与无空格不可断行 MCP URL
    assert!(WORST_CASE_LONG_MODEL_ID.len() >= 120);
    assert!(WORST_CASE_UNBREAKABLE_MCP_URL.len() >= 120);
    assert!(!WORST_CASE_UNBREAKABLE_MCP_URL.contains(' '));

    // 200+ 列表条目（矩阵与追踪）
    assert!(ds.matrix_rows.len() >= 200, "矩阵条目应不少于 200");
    assert!(ds.traces.len() >= 200, "追踪记录应不少于 200");

    // CJK + English + emoji 混合名称与单字母边界
    assert!(
        ds.agents
            .iter()
            .any(|a| a.name.contains('🦊') && a.name.contains("生产"))
    );
    assert!(ds.agents.iter().any(|a| a.name == "J"));

    // 0 项空池与 1 项边界池
    assert!(ds.keypools.iter().any(|kp| kp.keys.is_empty()));
    assert!(ds.keypools.iter().any(|kp| kp.keys.len() == 1));

    // 0% / 100% 配额极值
    let all_usage: Vec<f64> = ds
        .provider_quotas
        .entries
        .iter()
        .filter_map(|e| e.quota.as_ref())
        .flat_map(|q| q.windows.iter())
        .filter_map(|w| w.usage_percent)
        .collect();
    assert!(all_usage.iter().any(|&u| (u - 100.0).abs() < f64::EPSILON));
    assert!(all_usage.iter().any(|&u| u.abs() < f64::EPSILON));

    // 999,999 TPS 极值与空闲 Agent 0.0 TPS
    let peak_tps = ds.rolling_tps(DEFAULT_TPS_WINDOW_MS);
    assert!((peak_tps - 999_999.0).abs() < 1e-6);
    assert_eq!(ds.agent_rolling_tps("dsh", DEFAULT_TPS_WINDOW_MS), 0.0);

    // 独立空态与单条目边界夹具
    let empty = DemoDataset::empty();
    assert!(empty.agents.is_empty());
    assert!(empty.keypools.is_empty());
    assert_eq!(empty.rolling_tps(DEFAULT_TPS_WINDOW_MS), 0.0);

    let single = DemoDataset::single_item();
    assert_eq!(single.agents.len(), 1);
    assert_eq!(single.keypools.len(), 1);
    assert_eq!(single.matrix_rows.len(), 1);
    assert!((single.rolling_tps(DEFAULT_TPS_WINDOW_MS) - 120.0).abs() < 1e-6);
}

#[test]
fn rolling_tps_derives_exact_math_and_returns_zero_when_idle() {
    let now = DEMO_REFERENCE_NOW_MS;

    // 空列表与零窗口均返回 0.0
    assert_eq!(compute_rolling_tps(&[], now, DEFAULT_TPS_WINDOW_MS), 0.0);
    let ds = DemoDataset::normal();
    assert_eq!(compute_rolling_tps(&ds.traces, now, 0), 0.0);

    // 各 Agent 真实事件 TPS 与首字延迟精确校验
    assert!((ds.agent_rolling_tps("opencode", DEFAULT_TPS_WINDOW_MS) - 44.0).abs() < 1e-6);
    assert!((ds.agent_rolling_tps("claude", DEFAULT_TPS_WINDOW_MS) - 31.0).abs() < 1e-6);
    assert!((ds.agent_rolling_tps("codex", DEFAULT_TPS_WINDOW_MS) - 58.0).abs() < 1e-6);
    assert!((ds.agent_rolling_tps("pi", DEFAULT_TPS_WINDOW_MS) - 22.0).abs() < 1e-6);
    assert!((ds.agent_rolling_tps("zed", DEFAULT_TPS_WINDOW_MS) - 18.0).abs() < 1e-6);
    assert_eq!(ds.agent_rolling_tps("dsh", DEFAULT_TPS_WINDOW_MS), 0.0);

    assert_eq!(ds.agent_ttft_ms("opencode"), Some(38));
    assert_eq!(ds.agent_ttft_ms("claude"), Some(52));
    assert_eq!(ds.agent_ttft_ms("codex"), Some(29));
    assert_eq!(ds.agent_ttft_ms("pi"), Some(64));
    assert_eq!(ds.agent_ttft_ms("zed"), Some(47));
    assert_eq!(ds.agent_ttft_ms("dsh"), None);

    // 时间推进至窗口之后（全部追踪过期）时严格归零
    let future = now + DEFAULT_TPS_WINDOW_MS + 10_000;
    assert_eq!(
        compute_rolling_tps(&ds.traces, future, DEFAULT_TPS_WINDOW_MS),
        0.0
    );

    // 仅含 MCP 或失败无输出 token 的记录时返回 0.0
    let mcp_only = vec![RequestTrace {
        request_id: "req_mcp".into(),
        instance_id: "inst_local".into(),
        started_at_ms: now - 1_000,
        kind: "mcp".into(),
        status: 200,
        total_ms: 200,
        output_tokens: Some(500), // MCP 记录不应计入推理 TPS
        ..RequestTrace::default()
    }];
    assert_eq!(
        compute_rolling_tps(&mcp_only, now, DEFAULT_TPS_WINDOW_MS),
        0.0
    );

    // ttft_ms >= total_ms 时安全回退为 total_ms，不除零也不产生 NaN
    let edge_ttft = vec![RequestTrace {
        request_id: "req_edge".into(),
        instance_id: "inst_local".into(),
        started_at_ms: now - 5_000,
        kind: "inference".into(),
        status: 200,
        total_ms: 500,
        ttft_ms: Some(500),
        output_tokens: Some(50),
        ..RequestTrace::default()
    }];
    let tps = compute_rolling_tps(&edge_ttft, now, DEFAULT_TPS_WINDOW_MS);
    assert!(tps.is_finite());
    assert!((tps - 100.0).abs() < 1e-6);
}

#[test]
fn demo_mode_cycles_four_states_and_worst_case_populates_system_drawer() {
    assert_eq!(DemoMode::Normal.next(), DemoMode::WorstCase);
    assert_eq!(DemoMode::WorstCase.next(), DemoMode::Empty);
    assert_eq!(DemoMode::Empty.next(), DemoMode::Single);
    assert_eq!(DemoMode::Single.next(), DemoMode::Normal);

    assert_eq!(DemoDataset::for_mode(DemoMode::Empty).mode, DemoMode::Empty);
    assert_eq!(
        DemoDataset::for_mode(DemoMode::Single).mode,
        DemoMode::Single
    );

    let wc = DemoDataset::worst_case();
    assert!(wc.logs.len() >= 20, "极端模式应含 20+ 条运行日志");
    let storage = wc.storage.as_ref().expect("worst_case storage");
    let total_bytes =
        storage.source_bytes + storage.cache_bytes + storage.logs_bytes + storage.state_bytes;
    assert!(
        total_bytes >= 12 * 1024 * 1024 * 1024,
        "极端模式存储统计应 >= 12 GB"
    );
    assert!(
        wc.peers
            .iter()
            .any(|p| p.inference_url.contains("2001:db8")),
        "极端模式应包含 IPv6 远程节点地址"
    );
    assert!(
        wc.local_plugins
            .installed
            .iter()
            .any(|p| p.name.contains("مراقب")),
        "极端模式应包含 RTL 阿拉伯语插件样本"
    );
}
