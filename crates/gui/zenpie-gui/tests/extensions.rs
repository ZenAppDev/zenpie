//! Giving skills, MCP servers and rules to agents, and grouping them in kits.

use zenpie_decl::{Assignment, LoadMode, Targets};
use zenpie_gui::live::{ExtId, Kind, Kit, Live, Target, server_from_command};
use zenpie_gui::snapshot::UiSnapshot;
use zenpie_gui_model::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use zenpie_gui_model::matrix::{Capability, MatrixRow};
use zenpie_gui_model::session::{Command, LiveAgentRow, Update};
use zenpie_x::json::json;

const CLAUDE: &str = "agent-claude";
const PI: &str = "agent-pi";

fn agent(id: &str, policy: AgentSyncPolicy) -> LiveAgentRow {
    let mut row = LiveAgentRow {
        plugin_id: id.into(),
        name: id.into(),
        version: String::new(),
        active: true,
        detected: true,
        binary_path: None,
        last_snapshot: None,
        rules_support: Default::default(),
        private_state: Default::default(),
        policy: AgentSyncPolicy {
            mode: AgentOwnershipMode::Merge,
            ..policy
        },
        launch_status: None,
        capabilities: Default::default(),
    };
    row.capabilities.skills_dir = Some("~/skills".into());
    row
}

fn skill(id: &str, agents: &[&str]) -> MatrixRow {
    MatrixRow {
        capability: Capability::Skills,
        plugin_id: "skills-hub".into(),
        assignment: Assignment {
            id: id.into(),
            label: id.into(),
            enabled: true,
            targets: Targets::Specific {
                agents: agents.iter().map(|a| a.to_string()).collect(),
            },
            load_mode: LoadMode::Static,
        },
    }
}

fn at(text: &str) -> ExtId {
    ExtId::parse(text).expect("a known kind")
}

/// Two skills, both assigned to Claude Code.
fn live(claude: AgentSyncPolicy) -> Live {
    let mut live = Live::default();
    let rows = vec![skill("pdf", &["claude"]), skill("docx", &["claude"])];
    live.receive(Update::Agents(vec![
        agent(CLAUDE, claude),
        agent(PI, Default::default()),
    ]));
    live.receive(Update::Snapshot(Vec::new(), rows, Vec::new(), Vec::new()));
    live
}

fn users(live: &Live, key: &str) -> Vec<String> {
    let all = live.extensions();
    let found = all.into_iter().find(|e| e.at == at(key));
    found.expect("listed").used_by
}

#[test]
fn a_change_shows_at_once_and_a_refusal_takes_it_back() {
    let mut live = live(Default::default());
    let commands = live.give(&[at("skill:pdf")], PI, true);
    assert!(matches!(commands.as_slice(), [Command::SaveMatrixBatch(rows)] if rows.len() == 1));
    assert_eq!(users(&live, "skill:pdf"), [CLAUDE, PI]);
    assert_eq!(users(&live, "skill:docx"), [CLAUDE]);

    assert!(live.receive(Update::Error("no".into())).is_some());
    assert_eq!(users(&live, "skill:pdf"), [CLAUDE]);
}

#[test]
fn an_agent_that_took_no_skills_gets_only_the_chosen_one() {
    let mut live = live(AgentSyncPolicy {
        sync_skills: false,
        ..Default::default()
    });
    assert!(users(&live, "skill:docx").is_empty());

    let commands = live.give(&[at("skill:pdf")], CLAUDE, true);
    assert_eq!(users(&live, "skill:pdf"), [CLAUDE]);
    assert!(users(&live, "skill:docx").is_empty());
    let opened = commands.iter().position(
        |c| matches!(c, Command::SaveAgentSyncPolicy { policy, .. } if policy.sync_skills),
    );
    let cleared = commands
        .iter()
        .position(|c| matches!(c, Command::SaveMatrixBatch(rows) if rows.len() == 2));
    assert!(
        cleared < opened,
        "the others go before the agent takes skills"
    );
}

#[test]
fn a_failed_deletion_brings_the_skill_back() {
    let mut live = live(Default::default());
    let target = Target::Extension(at("skill:pdf"));
    live.hide(target.clone());
    assert_eq!(live.extensions().len(), 2, "rules and one skill are left");
    let removal = live.finish_removal(&target);
    assert!(
        matches!(removal.commands.as_slice(), [Command::DeleteRemoteSkill { id }] if id == "pdf")
    );
    live.receive(Update::Error("in use".into()));
    assert_eq!(users(&live, "skill:pdf"), [CLAUDE]);
}

#[test]
fn kits_stay_beside_the_other_preferences() {
    let mut live = live(Default::default());
    let mut prefs = zenpie_gui_model::prefs::DesktopPrefs::default();
    prefs.extra.insert("other".into(), json!(1));
    live.receive(Update::DesktopPrefs(prefs));
    let kit = Kit {
        id: "k".into(),
        name: "写文档".into(),
        items: vec!["skill:pdf".into()],
    };
    let commands = live.save_kit(kit.clone());
    let [Command::SaveDesktopPrefs(saved)] = commands.as_slice() else {
        panic!("a kit is saved in the preferences");
    };
    assert_eq!(saved.extra["other"], json!(1));

    let mut again = self::live(Default::default());
    again.receive(Update::DesktopPrefs(saved.clone()));
    assert_eq!(again.kits(), [kit]);
}

#[test]
fn a_pasted_text_is_recognised() {
    for (text, kind) in [
        ("https://github.com/anthropics/skills", Kind::Skill),
        ("anthropics/skills", Kind::Skill),
        ("https://mcp.context7.com/mcp", Kind::Mcp),
        ("npx -y @upstash/context7-mcp", Kind::Mcp),
        (
            r#"{"mcpServers": {"a": {"url": "https://github.com/x"}}}"#,
            Kind::Mcp,
        ),
    ] {
        assert_eq!(Kind::of_text(text), kind, "{text}");
    }
    let server = server_from_command("npx -y @upstash/context7-mcp@latest").expect("a command");
    assert_eq!(server.label, "context7-mcp");
    assert_eq!(server.args, ["-y", "@upstash/context7-mcp@latest"]);
    let server =
        server_from_command(r#"python3 "/a b/server.py" --name 'x y'"#).expect("a command");
    assert_eq!(server.args, ["/a b/server.py", "--name", "x y"]);
}

#[test]
fn snapshot_exposes_private_and_managed_rules_flags() {
    let mut row = agent(CLAUDE, Default::default());
    row.private_state.has_private_rules = true;
    row.private_state.has_managed_rules = true;
    let mut live = Live::default();
    live.receive(Update::Agents(vec![row]));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    let claude = snap
        .agents
        .iter()
        .find(|a| a.id == CLAUDE)
        .expect("claude agent");
    assert!(claude.has_private_rules);
    assert!(claude.has_managed_rules);
}

#[test]
fn snapshot_projects_mcp_oauth_state_when_enabled() {
    let mut live = Live::default();
    let row = MatrixRow {
        capability: Capability::Mcp,
        plugin_id: "mcp-hub".into(),
        assignment: Assignment {
            id: "linear".into(),
            label: "Linear".into(),
            enabled: true,
            targets: Targets::default(),
            load_mode: LoadMode::Dynamic,
        },
    };
    live.receive(Update::Snapshot(
        Vec::new(),
        vec![row],
        Vec::new(),
        Vec::new(),
    ));
    live.receive(Update::McpServers(vec![zenpie_api::McpServerInfo {
        plugin_id: "mcp-hub".into(),
        id: "linear".into(),
        label: "Linear".into(),
        url: "https://mcp.linear.app/mcp".into(),
        oauth: Some(zenpie_api::McpServerOAuthInfo {
            enabled: true,
            signed_in: true,
            issuer: Some("https://linear.app".into()),
            callback_port: Some(1456),
            ..Default::default()
        }),
        ..Default::default()
    }]));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    let ext = snap
        .extensions
        .iter()
        .find(|e| e.id == "linear")
        .expect("linear mcp");
    let oauth = ext.oauth.as_ref().expect("oauth projected");
    assert!(oauth.signed_in);
    assert_eq!(oauth.issuer.as_deref(), Some("https://linear.app"));
    assert_eq!(live.mcp_oauth_callback_port("linear"), Some(1456));
}
