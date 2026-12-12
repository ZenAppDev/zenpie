use std::collections::BTreeMap;
use std::path::PathBuf;

use zenpie_api::{
    AddMcpServerRequest, McpServerAuthHeaderInfo, SearchConfigDto, UpdateMcpServerRequest,
};

use super::*;
use crate::demo::DemoMode;
use crate::hub::{self, SearchSourceDraft};
use crate::session::Command;
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopModel, DesktopStore, IntakeTab};

#[test]
fn classify_intake_input_detects_all_four_formats_and_rejects_invalid() {
    // (a) mcpServers JSON
    let json = r#"{"mcpServers":{"notion":{"url":"https://mcp.notion.com/mcp","headers":{"Authorization":"Bearer tok_123"}}}}"#;
    let parsed = classify_intake_input(json).expect("mcpServers json");
    match parsed {
        DetectedIntake::McpJson(reqs) => {
            assert_eq!(reqs.len(), 1);
            assert_eq!(reqs[0].id.as_deref(), Some("notion"));
            assert_eq!(reqs[0].url, "https://mcp.notion.com/mcp");
            assert_eq!(reqs[0].auth_headers.len(), 1);
            assert!(reqs[0].auth_headers[0].bearer);
        }
        other => panic!("期望 McpJson，实际 {other:?}"),
    }

    // (b) Streamable HTTP MCP URL
    let url_case = classify_intake_input("https://mcp.linear.app/sse").expect("mcp url");
    match url_case {
        DetectedIntake::McpUrl { id, label, url } => {
            assert_eq!(id, "linear");
            assert_eq!(label, "Linear");
            assert_eq!(url, "https://mcp.linear.app/sse");
        }
        other => panic!("期望 McpUrl，实际 {other:?}"),
    }

    // (c-1) GitHub shorthand owner/repo
    let gh_short = classify_intake_input("ZenAppDev/zenpie-skills").expect("github shorthand");
    assert_eq!(
        gh_short,
        DetectedIntake::GitHubSkillRepo {
            repository: "ZenAppDev/zenpie-skills".into(),
        }
    );

    // (c-2) GitHub full URL with /tree/ subpath (must NOT be misclassified as MCP URL)
    let gh_url =
        classify_intake_input("https://github.com/ZenAppDev/zenpie-skills/tree/main/skills/audit")
            .expect("github url");
    assert_eq!(
        gh_url,
        DetectedIntake::GitHubSkillRepo {
            repository: "https://github.com/ZenAppDev/zenpie-skills/tree/main/skills/audit".into(),
        }
    );

    // (d-1) Local path with ~/
    let tilde = classify_intake_input("~/work/skills/my-audit").expect("local tilde path");
    match tilde {
        DetectedIntake::LocalSkillPath {
            raw_path,
            expanded_path,
        } => {
            assert_eq!(raw_path, "~/work/skills/my-audit");
            assert!(expanded_path.ends_with("work/skills/my-audit"));
        }
        other => panic!("期望 LocalSkillPath，实际 {other:?}"),
    }

    // (d-2) Local absolute path
    let abs = classify_intake_input("/tmp/local-skill").expect("local abs path");
    match abs {
        DetectedIntake::LocalSkillPath {
            raw_path,
            expanded_path,
        } => {
            assert_eq!(raw_path, "/tmp/local-skill");
            assert_eq!(expanded_path, PathBuf::from("/tmp/local-skill"));
        }
        other => panic!("期望 LocalSkillPath，实际 {other:?}"),
    }

    // Invalid inputs
    assert!(classify_intake_input("").is_err());
    assert!(classify_intake_input("{invalid").is_err());
    assert!(classify_intake_input("plain words without format").is_err());
    assert!(classify_intake_input("https://github.com/only-owner").is_err());
    assert!(classify_intake_input("https://bad host/mcp").is_err());
}

#[test]
fn parse_auth_header_lines_handles_bearer_custom_and_existing_preservation() {
    let existing = vec![McpServerAuthHeaderInfo {
        name: "authorization".into(),
        pool: "context7".into(),
        bearer: true,
        keys: vec![],
    }];
    let parsed = parse_auth_header_lines(
        "Authorization: Bearer sk_live_999\nX-Tenant: acme-01\n",
        &existing,
    )
    .expect("parse headers");
    assert_eq!(parsed.len(), 2);
    assert!(parsed[0].bearer);
    assert_eq!(parsed[0].secret.as_deref(), Some("sk_live_999"));
    assert_eq!(parsed[0].pool.as_deref(), Some("context7"));
    assert!(!parsed[1].bearer);
    assert_eq!(parsed[1].name, "X-Tenant");
    assert_eq!(parsed[1].secret.as_deref(), Some("acme-01"));

    // Preserving existing header without re-entering secret
    let preserved = parse_auth_header_lines("Authorization:", &existing).expect("preserve");
    assert_eq!(preserved.len(), 1);
    assert_eq!(preserved[0].pool.as_deref(), Some("context7"));
    assert_eq!(preserved[0].secret, None);

    // Malformed header rejected
    assert!(parse_auth_header_lines("MissingColonLine", &[]).is_err());
    assert!(parse_auth_header_lines("NewHeader:", &[]).is_err());
}

#[test]
fn five_engine_search_draft_reorder_and_searxng_validation() {
    let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
    let mut drafts = build_five_engine_search_drafts(model.mcp_search());
    assert_eq!(drafts.len(), 5, "必须完整呈现 5 家内置搜索引擎");
    let kinds: Vec<&str> = drafts.iter().map(|d| d.source.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec!["anysearch", "tavily", "exa", "brave", "searxng"]
    );

    // Reorder priority up & down
    assert!(!reorder_search_engine(&mut drafts, 0, -1));
    assert!(reorder_search_engine(&mut drafts, 1, -1));
    assert_eq!(drafts[0].source.kind, "tavily");
    assert_eq!(drafts[1].source.kind, "anysearch");
    assert!(reorder_search_engine(&mut drafts, 0, 1));
    assert_eq!(drafts[0].source.kind, "anysearch");

    // Enabling SearXNG with blank URL must fail validation
    let searx_idx = drafts
        .iter()
        .position(|d| d.source.kind == "searxng")
        .expect("searxng");
    drafts[searx_idx].source.enabled = true;
    drafts[searx_idx].source.base_url.clear();
    assert!(validate_search_engine_drafts(&drafts, &BTreeMap::new()).is_err());

    // Filling valid SearXNG URL + inline Tavily API key succeeds
    drafts[searx_idx].source.base_url = "https://searx.internal.example.com".into();
    let mut keys = BTreeMap::new();
    keys.insert("tavily".into(), "tvly-secret-123456".into());
    let (sources, key_bindings) =
        validate_search_engine_drafts(&drafts, &keys).expect("valid search config");
    assert_eq!(sources.len(), 5);
    assert_eq!(key_bindings.len(), 1);
    assert_eq!(key_bindings[0].0, "tavily");
    assert_eq!(key_bindings[0].2, "tvly-secret-123456");
}

#[test]
fn remote_peer_attribution_uses_monochrome_server_icon_and_peer_name() {
    let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
    let peer_row = model
        .find_matrix_row_by_id("peer:hk-gpu")
        .expect("demo normal has peer:hk-gpu");
    let attr = remote_peer_attribution(peer_row, &model).expect("peer attribution");
    assert_eq!(attr.peer_id, "hk-gpu");
    assert_eq!(attr.display_name, "香港 GPU");
    assert_eq!(attr.icon_path, REMOTE_NODE_ICON_PATH);

    // 确认单色服务器图标可由 DesktopAssets 正常加载，零缺图风险
    use gpui_kit::AssetSource as _;
    let loaded = crate::icons::DesktopAssets
        .load(REMOTE_NODE_ICON_PATH)
        .expect("load remote node icon")
        .expect("remote node icon must exist");
    assert!(!loaded.is_empty());

    let local_mcp = model
        .find_matrix_row_by_id("context7")
        .expect("context7 row");
    assert!(remote_peer_attribution(local_mcp, &model).is_none());
}

#[gpui_kit::test]
fn live_store_dispatches_expected_commands_for_intake_search_and_mcp_update(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::AppContext as _;
    use tokio::sync::mpsc::unbounded_channel;

    let (cmd_tx, mut cmd_rx) = unbounded_channel();
    let (_upd_tx, upd_rx) = unbounded_channel();
    let store =
        cx.new(|cx| DesktopStore::from_live_channel(NavTab::Capabilities, cmd_tx, upd_rx, cx));

    // 1. Live 模式智能识别 GitHub 仓库 -> 发送 SkillsDiscover
    cx.update(|cx| {
        let detected = store
            .update(cx, |s, cx| {
                s.start_smart_intake("ZenAppDev/zenpie-skills", cx)
            })
            .expect("github repo");
        assert_eq!(detected.kind_label(), "GitHub 技能仓库");
    });
    match cmd_rx.try_recv().expect("SkillsDiscover command") {
        Command::HubRequest { request, .. } => {
            assert!(matches!(*request, hub::Request::SkillsDiscover { .. }));
        }
        other => panic!("期望 HubRequest(SkillsDiscover)，实际 {other:?}"),
    }

    // 2. Live 模式智能识别本地路径 -> 发送 SkillsInspectLocal
    cx.update(|cx| {
        store
            .update(cx, |s, cx| s.start_smart_intake("~/skills/local-audit", cx))
            .expect("local skill");
    });
    match cmd_rx.try_recv().expect("SkillsInspectLocal command") {
        Command::HubRequest { request, .. } => {
            assert!(matches!(*request, hub::Request::SkillsInspectLocal { .. }));
        }
        other => panic!("期望 HubRequest(SkillsInspectLocal)，实际 {other:?}"),
    }

    // 3. Live 模式编辑 MCP 服务 -> 发送 McpUpdateServer
    cx.update(|cx| {
        store
            .update(cx, |s, cx| {
                s.update_mcp_server(
                    "context7",
                    UpdateMcpServerRequest {
                        plugin_id: Some("mcp-hub".into()),
                        label: Some("Context7 Updated".into()),
                        url: Some("https://mcp.context7.com/v2".into()),
                        auth_headers: None,
                    },
                    cx,
                )
            })
            .expect("update mcp");
    });
    match cmd_rx.try_recv().expect("McpUpdateServer command") {
        Command::HubRequest { request, .. } => {
            assert!(matches!(*request, hub::Request::McpUpdateServer { .. }));
        }
        other => panic!("期望 HubRequest(McpUpdateServer)，实际 {other:?}"),
    }

    // 4. Live 模式保存 5 引擎搜索配置：无内联 Key 走 SaveMcpSearch，带内联 Key 走 SaveSearchSources
    let drafts = build_five_engine_search_drafts(&SearchConfigDto::default());
    let sources: Vec<SearchSourceDraft> = drafts.into_iter().map(|d| d.source).collect();
    cx.update(|cx| {
        store.update(cx, |s, cx| {
            s.save_search_sources_with_keys(sources.clone(), Vec::new(), cx);
        });
    });
    assert!(matches!(
        cmd_rx.try_recv().expect("SaveMcpSearch"),
        Command::SaveMcpSearch(_)
    ));

    cx.update(|cx| {
        store.update(cx, |s, cx| {
            s.save_search_sources_with_keys(
                sources,
                vec![(
                    "tavily".into(),
                    "Tavily API Key".into(),
                    "tvly-live-123".into(),
                )],
                cx,
            );
        });
    });
    match cmd_rx.try_recv().expect("SaveSearchSources") {
        Command::HubRequest { request, .. } => {
            assert!(matches!(
                *request,
                hub::Request::SaveSearchSources {
                    ref plugin_id,
                    initial_api_key: Some(_),
                    ..
                } if plugin_id == crate::matrix::WEB_SEARCH_PLUGIN_ID
            ));
        }
        other => panic!("期望 HubRequest(SaveSearchSources)，实际 {other:?}"),
    }

    // 5. Live 模式官方 MCP 目录检索与审阅 -> McpSearch / McpPreview / SkillsSearch
    cx.update(|cx| {
        store.update(cx, |s, cx| {
            s.search_mcp_registry("context7", false, cx);
            s.preview_mcp_listing("io.github.upstash/context7", "1.4.2", cx);
            s.search_skills_hub("rust", false, cx);
        });
    });
    assert!(matches!(
        cmd_rx.try_recv().expect("McpSearch"),
        Command::HubRequest { request, .. } if matches!(*request, hub::Request::McpSearch(_))
    ));
    assert!(matches!(
        cmd_rx.try_recv().expect("McpPreview"),
        Command::HubRequest { request, .. } if matches!(*request, hub::Request::McpPreview(_))
    ));
    assert!(matches!(
        cmd_rx.try_recv().expect("SkillsSearch"),
        Command::HubRequest { request, .. } if matches!(*request, hub::Request::SkillsSearch { .. })
    ));
}

#[test]
fn open_search_and_intake_drawers_enforce_global_right_drawer_mutex() {
    use crate::ui::state::SystemSection;

    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
    model.open_system_drawer(SystemSection::Network);
    assert!(model.system_drawer.is_some());

    model.open_search_drawer();
    assert!(model.is_search_drawer_open());
    assert!(
        model.system_drawer.is_none(),
        "打开搜索源配置抽屉必须经 close_all_right_drawers 关闭系统抽屉"
    );

    model.open_system_drawer(SystemSection::Sync);
    assert!(model.system_drawer.is_some());
    assert!(!model.is_search_drawer_open());

    model.open_intake_drawer(IntakeTab::Smart);
    assert!(model.intake_drawer().is_some());
    assert!(
        model.system_drawer.is_none(),
        "打开智能接入抽屉必须经 close_all_right_drawers 关闭系统抽屉"
    );
}

#[gpui_kit::test]
fn dual_entry_preselection_boundary_respects_origin_agent_and_direct_zero_preselect(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::AppContext as _;

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));

    // 1. 直接入库（intake_origin_agent = None）：严格保持 0 预选，确认后高亮新增行
    cx.update(|cx| {
        store
            .update(cx, |s, cx| {
                s.start_smart_intake("https://mcp.direct.example.com/mcp", cx)
            })
            .expect("direct mcp url");
        {
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("intake drawer");
            assert!(draft.selected_agents.is_empty(), "直接入库必须保持 0 预选");
        }
        store
            .update(cx, |s, cx| {
                s.confirm_intake_mcp_manual(
                    AddMcpServerRequest {
                        plugin_id: Some("mcp-hub".into()),
                        id: Some("direct-mcp".into()),
                        label: "Direct MCP".into(),
                        url: "https://mcp.direct.example.com/mcp".into(),
                        auth_headers: Vec::new(),
                        agents: Vec::new(),
                    },
                    cx,
                )
            })
            .expect("confirm direct mcp");
        assert_eq!(
            store.read(cx).model().newly_added_highlight_id(),
            Some("direct-mcp")
        );
    });

    // 2. 工作台指定 Agent 跳入（intake_origin_agent = Some("claude")）：仅预选 claude，确认后写入待同步并清空 origin
    cx.update(|cx| {
        let pending_before = store.read(cx).model().pending_write_count();
        store.update(cx, |s, cx| {
            s.jump_to_intake_for_agent("claude", NavTab::Capabilities, cx);
        });
        store
            .update(cx, |s, cx| {
                s.start_smart_intake("ZenAppDev/zenpie-skills", cx)
            })
            .expect("origin github skill");
        {
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("skill review drawer");
            assert_eq!(draft.selected_agents.len(), 1);
            assert!(
                draft.selected_agents.contains("claude"),
                "来自 Claude Code 的入口应仅预选 claude"
            );
        }
        let installed = store
            .update(cx, |s, cx| s.confirm_skill_review(cx))
            .expect("confirm preselected skill");
        assert_eq!(installed, "security-audit");
        let model = store.read(cx).model();
        assert!(
            model.intake_origin_agent().is_none(),
            "确认导入后应清除 intake_origin_agent"
        );
        assert_eq!(model.selected_agent_id.as_deref(), Some("claude"));
        assert_eq!(model.newly_added_highlight_id(), Some("security-audit"));
        assert!(
            model.pending_write_count() > pending_before,
            "预选导入后应进入待写入变更状态"
        );
    });

    // 3. 不支持 Skills 的来源 Agent（zed）导入 Skill 时不得预选
    cx.update(|cx| {
        store.update(cx, |s, cx| {
            s.jump_to_intake_for_agent("zed", NavTab::Capabilities, cx);
        });
        store
            .update(cx, |s, cx| {
                s.start_smart_intake("ZenAppDev/zenpie-skills", cx)
            })
            .expect("zed github skill");
        let draft = store
            .read(cx)
            .model()
            .intake_drawer()
            .expect("skill review drawer");
        assert!(
            draft.selected_agents.is_empty(),
            "Zed 不支持 Skills，绝不可预选"
        );
    });
}

#[gpui_kit::test]
fn external_skills_scan_requires_explicit_trigger_and_adopts_selected(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::AppContext as _;
    use zenpie_agent::AdoptMode;

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));

    cx.update(|cx| {
        store.update(cx, |s, cx| s.open_external_skills_intake(cx));
        {
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("external skills drawer opened");
            assert_eq!(draft.tab, IntakeTab::LocalSkill);
            assert!(
                !draft.external_skills_scanned,
                "打开外部技能页签绝不可自动触发磁盘扫描"
            );
            assert!(draft.external_skills.is_empty());
            assert_eq!(draft.external_adopt_mode, AdoptMode::CopyOnly);
        }

        store.update(cx, |s, cx| s.scan_external_skills_flow(cx));
        let first_path = {
            let draft = store.read(cx).model().intake_drawer().expect("scanned");
            assert!(draft.external_skills_scanned);
            assert_eq!(draft.external_skills.len(), 2);
            assert_eq!(draft.selected_external_paths.len(), 2);
            draft.external_skills[0].primary_path.clone()
        };

        store.update(cx, |s, cx| {
            s.set_external_adopt_mode(AdoptMode::MoveIntoManaged, cx);
            s.toggle_external_skill_path(first_path, cx);
        });
        assert_eq!(
            store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("drawer")
                .selected_external_paths
                .len(),
            1
        );

        let adopted = store
            .update(cx, |s, cx| s.adopt_selected_external_skills_flow(cx))
            .expect("adopt selected external skill");
        assert_eq!(adopted, 1);

        let model = store.read(cx).model();
        assert!(model.intake_drawer().is_none());
        assert!(
            model.find_matrix_row_by_id("rust-perf-triage").is_some(),
            "收编后的外部技能应立即写入矩阵视图"
        );
    });
}

#[gpui_kit::test]
fn web_search_mode_switches_across_all_four_policies(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::AppContext as _;
    use zenpie_api::WebSearchMode;

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));

    cx.update(|cx| {
        for mode in [
            WebSearchMode::NativeOnly,
            WebSearchMode::Emulate,
            WebSearchMode::Off,
            WebSearchMode::Auto,
        ] {
            store.update(cx, |s, cx| s.set_web_search_mode_flow(mode, cx));
            let model = store.read(cx).model();
            assert_eq!(model.web_search_policy().mode, mode);
            assert_eq!(
                model.gateway_status().map(|g| g.web_search_mode),
                Some(mode)
            );
        }
    });
}
