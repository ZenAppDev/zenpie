//! Skills, MCP servers and the shared rules: who uses them, and the kits they are grouped in.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::json;
use zenpie_api::{
    AddMcpServerRequest, McpAuthHeaderInput, McpEnvInput, McpServerInfo, McpServerTestResult,
};
use zenpie_decl::{Assignment, LoadMode};
use zenpie_gui_model::hub::Request;
use zenpie_gui_model::i18n::{HostKey, host_t};
use zenpie_gui_model::matrix::paste::{ParsedMcpServerItem, looks_like_paste_shortcut};
use zenpie_gui_model::matrix::{
    Capability, DETACHED_PLUGIN_SUFFIX, MatrixRow, PEER_PREFIX, REMOVED_PEER_SUFFIX, TOOL_PREFIX,
    canonical_agent_id, is_agent_enabled_on_assignment, set_agent_on_assignment,
};
use zenpie_gui_model::session::{Command, LiveAgentRow};
use zenpie_gui_model::skill_meta::{SkillOriginKind, cached_skill_meta};

use super::{Live, NewPlugin, Removal, Target};
use crate::add::{UiFound, UiTool, bundle};
use crate::secrets::without_keys;

const RULES: &str = "AGENTS.md";
/// Where the kits are kept in the desktop preferences.
const KITS: &str = "kits";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Rules,
    Skill,
    Mcp,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Rules, Self::Skill, Self::Mcp];

    fn word(self) -> &'static str {
        match self {
            Self::Rules => "rules",
            Self::Skill => "skill",
            Self::Mcp => "mcp",
        }
    }

    fn capability(self) -> Option<Capability> {
        match self {
            Self::Rules => None,
            Self::Skill => Some(Capability::Skills),
            Self::Mcp => Some(Capability::Mcp),
        }
    }

    fn of(capability: Capability) -> Self {
        match capability {
            Capability::Skills => Self::Skill,
            Capability::Mcp => Self::Mcp,
        }
    }

    /// What a pasted link, command or configuration adds.
    pub fn of_text(text: &str) -> Self {
        let text = text.trim();
        let config =
            text.starts_with('{') || text.starts_with("claude ") || text.starts_with("curl ");
        if !config && looks_like_paste_shortcut(text, Capability::Skills) {
            Self::Skill
        } else {
            Self::Mcp
        }
    }
}

/// Written as `kind:id`, also in the kits on disk.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExtId {
    pub kind: Kind,
    pub id: String,
}

impl ExtId {
    pub fn parse(text: &str) -> Option<Self> {
        let (word, id) = text.split_once(':')?;
        let kind = Kind::ALL.into_iter().find(|k| k.word() == word)?;
        Some(Self {
            kind,
            id: id.into(),
        })
    }

    fn of(row: &MatrixRow) -> Self {
        Self {
            kind: Kind::of(row.capability),
            id: row.assignment.id.clone(),
        }
    }
}

impl std::fmt::Display for ExtId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.kind.word(), self.id)
    }
}

/// What connecting to an MCP server gave.
#[derive(Debug, Clone, PartialEq)]
pub enum Tried {
    Asking,
    Tools(Vec<UiTool>),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtOAuth {
    pub signed_in: bool,
    pub issuer: Option<String>,
    pub dead: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Extension {
    pub at: ExtId,
    pub name: String,
    /// What a skill is for, or how an MCP server is reached.
    pub note: String,
    /// An MCP server that this machine runs.
    pub local: bool,
    /// The names of its keys, and whether each was given.
    pub keys: Vec<(String, bool)>,
    /// OAuth state for remote HTTP MCP servers that have OAuth enabled.
    pub oauth: Option<ExtOAuth>,
    /// The repository and commit it was downloaded from.
    pub source: Option<(String, String)>,
    /// Loaded only when it is needed. `None` when there is no choice.
    pub lazy: Option<bool>,
    pub removable: bool,
    /// The plugins of the agents that use it.
    pub used_by: Vec<String>,
    pub tried: Option<Tried>,
}

impl Extension {
    /// The found one was added before.
    pub fn is_the(&self, kind: Kind, found: &UiFound) -> bool {
        let endpoint = found.runs.as_ref().or(found.connects.as_ref());
        self.at.kind == kind
            && (self.at.id.eq_ignore_ascii_case(&found.name)
                || (kind == Kind::Skill && self.name.eq_ignore_ascii_case(&found.name))
                || endpoint.is_some_and(|e| with_short_home(e) == self.note))
    }
}

/// A list of extensions the operator made. It holds names only: removing a kit removes nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kit {
    pub id: String,
    pub name: String,
    pub items: Vec<String>,
}

impl Live {
    /// The plugin that looks after this kind, when it runs.
    pub fn hub(&self, kind: Kind) -> Option<&str> {
        let slot = kind.capability()?.slot();
        let mut hubs = self.running(slot);
        hubs.next().map(|p| p.id.as_str())
    }

    pub fn missing_hub(&self, kind: Kind) -> Option<NewPlugin> {
        let slot = kind.capability()?.slot();
        self.new_plugins(slot).into_iter().next()
    }

    pub fn rules_text(&self) -> &str {
        self.rules.as_ref().map_or("", |r| r.content.as_str())
    }

    pub fn takes(&self, agent: &LiveAgentRow, kind: Kind) -> bool {
        match kind {
            Kind::Rules => agent.rules_support.global_path.is_some(),
            Kind::Skill => {
                agent.capabilities.skills_dir.is_some() || agent.private_state.skills_dir.is_some()
            }
            Kind::Mcp => agent.capabilities.supports_mcp,
        }
    }

    fn gets(&self, agent: &LiveAgentRow, kind: Kind) -> bool {
        let policy = self.policy(agent);
        match kind {
            Kind::Rules => policy.sync_rules,
            Kind::Skill => policy.sync_skills,
            Kind::Mcp => policy.sync_mcp,
        }
    }

    fn assignment<'a>(&'a self, row: &'a MatrixRow) -> &'a Assignment {
        self.wanted_rows
            .get(&ExtId::of(row))
            .map_or(&row.assignment, |(wanted, _)| wanted)
    }

    fn used_by(&self, kind: Kind, uses: impl Fn(&LiveAgentRow) -> bool) -> Vec<String> {
        self.agents()
            .filter(|a| self.takes(a, kind) && self.gets(a, kind) && uses(a))
            .map(|a| a.plugin_id.clone())
            .collect()
    }

    pub fn extensions(&self) -> Vec<Extension> {
        let rules = Extension {
            at: ExtId {
                kind: Kind::Rules,
                id: RULES.into(),
            },
            name: RULES.into(),
            note: String::new(),
            local: false,
            keys: Vec::new(),
            oauth: None,
            source: None,
            lazy: None,
            removable: false,
            used_by: self.used_by(Kind::Rules, |_| true),
            tried: None,
        };
        let mut all = vec![rules];
        for capability in [Capability::Skills, Capability::Mcp] {
            let rows = self.rows.iter().filter(|r| r.capability == capability);
            all.extend(rows.map(|row| self.extension_of(row)));
        }
        all.retain(|e| !self.removing.contains_key(&Target::Extension(e.at.clone())));
        all
    }

    fn extension_of(&self, row: &MatrixRow) -> Extension {
        let at = ExtId::of(row);
        let now = self.assignment(row);
        let server = self.servers.iter().find(|s| s.id == at.id);
        let (note, source) = match at.kind {
            Kind::Skill => {
                let meta = cached_skill_meta(&row.plugin_id, &at.id);
                let source = match meta.origin {
                    SkillOriginKind::Remote {
                        repository,
                        commit_sha,
                        ..
                    } => Some((repository, commit_sha)),
                    SkillOriginKind::Local => None,
                };
                (meta.summary, source)
            }
            _ => (server.map(shown_endpoint).unwrap_or_default(), None),
        };
        let keys = server.into_iter().flat_map(|s| {
            let env = s.env.iter().map(|e| (&e.name, &e.keys));
            env.chain(s.auth_headers.iter().map(|h| (&h.name, &h.keys)))
        });
        let oauth = server.and_then(|s| {
            let info = s.oauth.as_ref().filter(|o| o.enabled)?;
            Some(ExtOAuth {
                signed_in: info.signed_in,
                issuer: info.issuer.clone(),
                dead: info.dead,
            })
        });
        Extension {
            name: now.label.clone(),
            note,
            local: server.is_some_and(|s| s.command.is_some()),
            keys: keys
                .map(|(name, keys)| (name.clone(), !keys.is_empty()))
                .collect(),
            oauth,
            source,
            lazy: Some(now.load_mode == LoadMode::Dynamic),
            removable: is_own(&at.id) || is_left_over(&now.label),
            used_by: self.used_by(at.kind, |a| {
                is_agent_enabled_on_assignment(now, &a.plugin_id)
            }),
            tried: self.tried.get(&at.id).filter(|_| server.is_some()).cloned(),
            at,
        }
    }

    fn save_rows(&mut self, changed: Vec<(MatrixRow, Assignment)>) -> Vec<Command> {
        let mut batches: HashMap<Capability, Vec<MatrixRow>> = HashMap::new();
        for (row, assignment) in changed {
            self.wanted_rows
                .insert(ExtId::of(&row), (assignment.clone(), Instant::now()));
            batches
                .entry(row.capability)
                .or_default()
                .push(MatrixRow { assignment, ..row });
        }
        let mut kinds: Vec<Capability> = batches.keys().copied().collect();
        zenpie_x::sort::sort_by(&mut kinds, |a, b| a.cmp(b));
        kinds
            .into_iter()
            .filter_map(|kind| batches.remove(&kind))
            .map(Command::SaveMatrixBatch)
            .collect()
    }

    /// An agent that takes no extensions of a kind shows none of them as used. Before it gets one,
    /// the others are taken off it, so that only the chosen one arrives.
    fn open(&mut self, kind: Kind, plugin_id: &str) -> Vec<Command> {
        let Some(agent) = self.agent(plugin_id).filter(|a| !self.gets(a, kind)) else {
            return Vec::new();
        };
        let id = agent.plugin_id.clone();
        let mut commands = self.set_rows(plugin_id, false, |at| at.kind == kind);
        if let Some(mut policy) = self.prepare_change(&id) {
            match kind {
                Kind::Rules => policy.sync_rules = true,
                Kind::Skill => policy.sync_skills = true,
                Kind::Mcp => policy.sync_mcp = true,
            }
            commands.extend(self.apply_policy(&id, policy));
        }
        commands
    }

    fn set_rows(
        &mut self,
        plugin_id: &str,
        on: bool,
        chosen: impl Fn(&ExtId) -> bool,
    ) -> Vec<Command> {
        let everyone: Vec<String> = self
            .agents()
            .map(|a| canonical_agent_id(&a.plugin_id))
            .collect();
        let changed = self
            .rows
            .iter()
            .filter(|row| chosen(&ExtId::of(row)))
            .filter_map(|row| {
                let now = self.assignment(row);
                let next = set_agent_on_assignment(now, plugin_id, &everyone, on);
                (next != *now).then(|| (row.clone(), next))
            })
            .collect();
        self.save_rows(changed)
    }

    /// Give extensions to one agent, or take them away.
    pub fn give(&mut self, all: &[ExtId], plugin_id: &str, on: bool) -> Vec<Command> {
        let Some(agent) = self.agent(plugin_id) else {
            return Vec::new();
        };
        let kinds: Vec<Kind> = Kind::ALL
            .into_iter()
            .filter(|k| self.takes(agent, *k) && all.iter().any(|at| at.kind == *k))
            .collect();
        let mut commands = Vec::new();
        for kind in kinds {
            if on {
                commands.extend(self.open(kind, plugin_id));
            } else if kind == Kind::Rules
                && let Some(mut policy) = self.prepare_change(plugin_id)
            {
                policy.sync_rules = false;
                commands.extend(self.apply_policy(plugin_id, policy));
            }
            commands.extend(self.set_rows(plugin_id, on, |at| at.kind == kind && all.contains(at)));
        }
        commands
    }

    pub fn load_when_needed(&mut self, at: &ExtId, lazy: bool) -> Vec<Command> {
        let changed = self
            .rows
            .iter()
            .filter(|row| ExtId::of(row) == *at)
            .map(|row| {
                let mut next = self.assignment(row).clone();
                next.load_mode = if lazy {
                    LoadMode::Dynamic
                } else {
                    LoadMode::Static
                };
                (row.clone(), next)
            })
            .collect();
        self.save_rows(changed)
    }

    /// The backend has these rows now.
    pub(super) fn saved_rows(&mut self, saved: Vec<MatrixRow>) {
        for row in saved {
            let at = ExtId::of(&row);
            if self
                .wanted_rows
                .get(&at)
                .is_some_and(|(w, _)| *w == row.assignment)
            {
                self.wanted_rows.remove(&at);
            }
            if let Some(old) = self.rows.iter_mut().find(|r| ExtId::of(r) == at) {
                *old = row;
            }
        }
    }

    pub(super) fn listed_rows(&mut self, rows: Vec<MatrixRow>) {
        self.rows = rows;
        let rows = &self.rows;
        let find = |at: &ExtId| rows.iter().find(|r| ExtId::of(r) == *at);
        self.wanted_rows.retain(|at, (wanted, since)| {
            since.elapsed() < super::PENDING_FOR
                && find(at).is_some_and(|r| r.assignment != *wanted)
        });
        self.removing.retain(|target, sent| match target {
            Target::Extension(at) => !*sent || find(at).is_some(),
            _ => true,
        });
    }

    pub(super) fn finish_extension(&self, at: &ExtId) -> Removal {
        let id = at.id.clone();
        match at.kind.capability() {
            Some(capability) if !is_own(&id) => Removal {
                commands: vec![Command::RemoveMatrixEntry {
                    capability,
                    entry_id: id,
                }],
                ..Default::default()
            },
            Some(Capability::Skills) => Removal {
                commands: vec![Command::DeleteRemoteSkill { id }],
                ..Default::default()
            },
            Some(Capability::Mcp) => {
                let dir_of = |s: &&McpServerInfo| bundle_of(s);
                let dir = self
                    .servers
                    .iter()
                    .find(|s| s.id == id)
                    .as_ref()
                    .and_then(dir_of);
                let mut others = self.servers.iter().filter(|s| s.id != id);
                Removal {
                    bundle: dir.filter(|d| others.all(|s| bundle_of(s).as_ref() != Some(d))),
                    request: Some(Request::McpDeleteServer { id }),
                    ..Default::default()
                }
            }
            None => Removal::default(),
        }
    }

    // --- MCP servers ---

    /// Connect to a server and list its tools.
    pub fn try_server(&mut self, id: &str) -> Vec<Command> {
        self.tried.insert(id.into(), Tried::Asking);
        vec![Command::TestMcpServer { id: id.into() }]
    }

    pub fn mcp_oauth_callback_port(&self, server_id: &str) -> Option<u16> {
        self.servers
            .iter()
            .find(|s| s.id == server_id)
            .and_then(|s| s.oauth.as_ref())
            .and_then(|o| o.callback_port)
    }

    pub(super) fn server_tried(&mut self, result: McpServerTestResult) {
        let tried = if result.ok {
            let tool = |t: zenpie_api::McpServerToolInfo| UiTool {
                name: t.name,
                note: t.description,
            };
            Tried::Tools(result.tools.into_iter().map(tool).collect())
        } else {
            Tried::Failed(
                result
                    .message
                    .unwrap_or_else(|| host_t(HostKey::ExtCannotConnect).into()),
            )
        };
        self.tried.insert(result.id, tried);
    }

    /// The backend reports a failed try a second time, as an error for the whole window.
    pub(super) fn is_failed_try(&mut self, message: &str) -> bool {
        if (message.starts_with("MCPs「") && message.contains("连接测试失败"))
            || (message.starts_with("MCP \"") && message.contains("connection test failed"))
        {
            return true;
        }
        if !message.starts_with("测试 MCPs「") && !message.starts_with("Failed to test MCP \"") {
            return false;
        }
        for tried in self.tried.values_mut().filter(|t| **t == Tried::Asking) {
            *tried = Tried::Failed(message.into());
        }
        true
    }

    // --- Kits ---

    pub fn kits(&self) -> Vec<Kit> {
        let mut kits = self.saved_kits();
        kits.retain(|k| !self.removing.contains_key(&Target::Kit(k.id.clone())));
        kits
    }

    fn saved_kits(&self) -> Vec<Kit> {
        self.prefs
            .extra
            .get(KITS)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }

    fn write_kits(&mut self, kits: &[Kit]) -> Vec<Command> {
        self.prefs.extra.insert(KITS.into(), json!(kits));
        vec![Command::SaveDesktopPrefs(self.prefs.clone())]
    }

    /// Change a kit, or make it.
    pub fn save_kit(&mut self, kit: Kit) -> Vec<Command> {
        let mut kits = self.saved_kits();
        match kits.iter_mut().find(|k| k.id == kit.id) {
            Some(old) => *old = kit,
            None => kits.push(kit),
        }
        self.write_kits(&kits)
    }

    pub(super) fn finish_kit(&mut self, id: &str) -> Removal {
        let mut kits = self.saved_kits();
        kits.retain(|k| k.id != id);
        Removal {
            commands: self.write_kits(&kits),
            ..Default::default()
        }
    }

    /// Let agents take a kind of extension before one is added for them.
    pub fn open_for(&mut self, kind: Kind, plugins: &[String]) -> Vec<Command> {
        plugins.iter().flat_map(|p| self.open(kind, p)).collect()
    }
}

/// The command or address of a server as the page shows it: no keys, and nothing after the start of
/// a bundle, because what was typed into its form follows there.
fn shown_endpoint(server: &McpServerInfo) -> String {
    let Some(dir) = bundle_of(server) else {
        return with_short_home(&without_keys(&server.endpoint()));
    };
    let words: Vec<&String> = server.command.iter().chain(&server.args).collect();
    let last = words.iter().rposition(|w| Path::new(w).starts_with(&dir));
    let shown = words[..=last.unwrap_or(0)].iter().map(|w| {
        let inside = Path::new(w).strip_prefix(&dir).ok();
        inside.map_or_else(|| w.to_string(), |p| p.display().to_string())
    });
    shown.collect::<Vec<_>>().join(" ").trim().into()
}

fn bundle_of(server: &McpServerInfo) -> Option<PathBuf> {
    bundle::dir_in(server.command.iter().chain(&server.args))
}

fn with_short_home(text: &str) -> String {
    match zenpie_x::dirs::home_dir() {
        Some(home) => text.replace(&format!("{}/", home.display()), "~/"),
        None => text.into(),
    }
}

/// Added here, not offered by a plugin or another device.
fn is_own(id: &str) -> bool {
    !id.starts_with(TOOL_PREFIX) && !id.starts_with(PEER_PREFIX)
}

/// The plugin or device that offered it is gone.
fn is_left_over(label: &str) -> bool {
    label.ends_with(DETACHED_PLUGIN_SUFFIX) || label.ends_with(REMOVED_PEER_SUFFIX)
}

/// A bare command such as `npx -y some-server`, which the MCP plugin does not read.
pub fn server_from_command(text: &str) -> Option<ParsedMcpServerItem> {
    if looks_like_paste_shortcut(text, Capability::Mcp) {
        return None;
    }
    let mut words = words_of(text).into_iter();
    let command = words.next()?;
    let args: Vec<String> = words.collect();
    let named = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .unwrap_or(&command);
    let label = named.rsplit('/').next().unwrap_or(named);
    let label = label
        .split('@')
        .next()
        .filter(|l| !l.is_empty())
        .unwrap_or(label);
    Some(ParsedMcpServerItem {
        id: String::new(),
        label: label.into(),
        transport: "stdio".into(),
        url: String::new(),
        command,
        args,
        secrets: Vec::new(),
    })
}

/// The words of a command. Quotes keep a word with spaces together.
fn words_of(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

pub fn add_server(item: &ParsedMcpServerItem, plugin: &str, agents: Vec<String>) -> Request {
    let named = |name: &str| (!name.is_empty()).then(|| name.to_string());
    let (env, headers): (Vec<_>, Vec<_>) = item.secrets.iter().partition(|s| s.kind == "env");
    Request::McpAddManual(AddMcpServerRequest {
        plugin_id: Some(plugin.into()),
        id: item.id_opt().map(Into::into),
        label: item.label.clone(),
        url: item.url.clone(),
        command: item.command_opt().map(Into::into),
        args: item.args.clone(),
        env: env
            .into_iter()
            .map(|s| McpEnvInput {
                name: s.name.clone(),
                secret: named(&s.value),
                ..Default::default()
            })
            .collect(),
        auth_headers: headers
            .into_iter()
            .map(|s| McpAuthHeaderInput {
                name: s.name.clone(),
                bearer: s.bearer,
                secret: named(&s.value),
                ..Default::default()
            })
            .collect(),
        agents,
        oauth: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::{effort_text_for, phase_text_for};
    use zenpie_api::{InFlightRequest, RequestPhase};
    use zenpie_gui_model::i18n::{HostKey, Locale, host_fmt, host_text};

    #[test]
    fn failed_try_matches_both_zh_cn_and_en_us_host_templates() {
        let mut live = Live::default();
        for locale in [Locale::ZhCn, Locale::EnUs] {
            let failed = host_fmt(
                locale,
                HostKey::OpsMcpTestFailed,
                &[("id", "github"), ("detail", "timeout")],
            );
            assert!(live.is_failed_try(&failed), "failed to match {failed}");

            live.tried.insert("github".into(), Tried::Asking);
            let err = host_fmt(
                locale,
                HostKey::OpsMcpTestError,
                &[("id", "github"), ("detail", "offline")],
            );
            assert!(live.is_failed_try(&err), "failed to match {err}");
            assert!(matches!(live.tried.get("github"), Some(Tried::Failed(_))));
        }
    }

    #[test]
    fn phase_and_effort_labels_localize_both_locales() {
        let thinking = InFlightRequest {
            phase: RequestPhase::Thinking,
            ..Default::default()
        };
        let tool = InFlightRequest {
            phase: RequestPhase::ToolCalling,
            ..Default::default()
        };
        assert_eq!(phase_text_for(&thinking, Locale::ZhCn), "思考中");
        assert_eq!(phase_text_for(&thinking, Locale::EnUs), "Thinking");
        assert_eq!(
            phase_text_for(&tool, Locale::EnUs),
            host_text(Locale::EnUs, HostKey::PhaseToolCalling)
        );
        assert_eq!(effort_text_for("high", Locale::ZhCn), "高");
        assert_eq!(effort_text_for("high", Locale::EnUs), "High");
        assert_eq!(effort_text_for("none", Locale::EnUs), "Off");
    }
}
