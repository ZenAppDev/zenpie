//! 远程工作区切换、本地专属页面拦截与侧栏折叠行为单测。

use cpui::{Context, Offscreen, Theme};
use zenpie_api::{NetworkZone, Status as GatewayStatus};
use zenpie_decl::PageLayout;

use super::{LiveMatrix, PaletteAction};
use crate::session::{LiveOverview, Update, WorkspaceTarget};
use crate::shell::{CapabilityPlugin, NavGroupId, NavNode, PageId, SettingsSection};
use crate::tokens::ThemeMode;
use crate::ui::ShellView;

fn sample_overview(mcp_enabled: bool, skills_enabled: bool) -> LiveOverview {
    LiveOverview {
        status: GatewayStatus {
            version: "0.1.0".into(),
            instance_id: "inst_remote".into(),
            zone: NetworkZone::Intranet,
            federation_protocol_version: 1,
            inference_addr: "10.0.0.2:3625".into(),
            admin_addr: "10.0.0.2:3626".into(),
            uptime_secs: 60,
            safe_mode: false,
            revision: 1,
            mcp_enabled,
            skills_enabled,
            web_search_mode: zenpie_api::WebSearchMode::Off,
            active_requests: 0,
            idle_secs: 0,
        },
        agent_count: 0,
        pool_count: 0,
        key_count: 0,
        healthy_keys: 0,
    }
}

fn nav_contains_page(shell: &ShellView, target: &PageId) -> bool {
    shell.nav.nodes.iter().any(|node| match node {
        NavNode::Item(item) => &item.page == target,
        NavNode::Group(group) => group.children.iter().any(|child| &child.page == target),
    })
}

#[core::prelude::v1::test]
fn switching_to_remote_defaults_to_overview_and_blocks_local_only_pages() {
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

    // 1. Switching from Local -> Remote A always lands on Overview, collapses Settings,
    //    and clears local capability flags so local plugins never bleed into remote nav.
    shell.expanded_groups.insert(NavGroupId::Settings);
    shell.apply_session_update(Update::WorkspaceState {
        active: WorkspaceTarget::Remote("srv-a".into()),
        local_inference_url: "http://127.0.0.1:3625".into(),
        servers: Vec::new(),
    });
    assert_eq!(shell.current_page(), PageId::Overview);
    assert!(
        !shell.expanded_groups.contains(&NavGroupId::Settings),
        "switching to remote must collapse Settings group by default"
    );
    assert!(
        !nav_contains_page(&shell, &PageId::Skills),
        "switching to remote must clear local Skills menu before remote overview arrives"
    );
    assert!(
        !nav_contains_page(&shell, &PageId::Mcp),
        "switching to remote must clear local MCP menu before remote overview arrives"
    );

    // 1b. Remote server without skills plugin hides Skills in sidebar & palette and blocks navigation,
    //     while showing MCPs when remote has mcp_enabled = true.
    shell.apply_session_update(Update::Overview(sample_overview(true, false)));
    assert!(nav_contains_page(&shell, &PageId::Mcp));
    assert!(
        !nav_contains_page(&shell, &PageId::Skills),
        "remote server without skills plugin must hide Skills from sidebar"
    );
    shell.goto(PageId::Skills);
    assert_eq!(
        shell.current_page(),
        PageId::Overview,
        "remote server without skills plugin must reject navigating to Skills"
    );
    assert!(
        !shell
            .command_palette_items()
            .iter()
            .any(|item| matches!(&item.action, PaletteAction::Goto(PageId::Skills))),
        "remote server without skills plugin must omit Skills from command palette"
    );

    // 1c. Once remote server reports skills_enabled = true, Skills becomes reachable.
    shell.apply_session_update(Update::Overview(sample_overview(true, true)));
    assert!(nav_contains_page(&shell, &PageId::Skills));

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

    // 3. While managing a remote instance, local-only pages under AI 工具 / 全局规则 / local Settings cannot be entered,
    //    whereas remote-capable MCPs and Skills remain reachable.
    for blocked in [
        PageId::Agents,
        PageId::AgentDefaults,
        PageId::GlobalRules,
        PageId::Capability("translate-hub".into()),
        PageId::Settings(SettingsSection::Appearance),
        PageId::Settings(SettingsSection::General),
        PageId::Settings(SettingsSection::RemoteServers),
        PageId::Settings(SettingsSection::About),
    ] {
        shell.goto(blocked.clone());
        assert_eq!(
            shell.current_page(),
            PageId::Providers,
            "remote workspace must reject navigating to {blocked:?}"
        );
    }

    // Remote-compatible capability & settings sub-pages remain reachable.
    for allowed in [
        PageId::Mcp,
        PageId::Skills,
        PageId::Settings(SettingsSection::Network),
        PageId::Settings(SettingsSection::Sync),
        PageId::Logs,
    ] {
        shell.goto(allowed.clone());
        assert_eq!(
            shell.current_page(),
            allowed,
            "remote workspace must allow navigating to {allowed:?}"
        );
    }

    // 4. Command palette omits local-only pages and new remote pairing while offering remote MCPs/Skills.
    let remote_palette = shell.command_palette_items();
    assert!(
        remote_palette
            .iter()
            .any(|item| matches!(&item.action, PaletteAction::Goto(PageId::Mcp))),
        "remote command palette must keep MCPs accessible"
    );
    assert!(
        remote_palette
            .iter()
            .any(|item| matches!(&item.action, PaletteAction::Goto(PageId::Skills))),
        "remote command palette must keep Skills accessible"
    );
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
    shell.expanded_groups.insert(NavGroupId::Settings);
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
