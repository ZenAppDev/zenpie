//! Plugins that are not running yet: what the index offers, what each one needs, and getting it.

use zenpie_api::CapabilityDiff;
use zenpie_gui_model::i18n::{HostKey, host_t};
use zenpie_gui_model::plugins::{ApprovalDialogModel, InstalledPluginRow, PluginHost};
use zenpie_gui_model::session::Command;

use super::Live;
use super::needs::{Need, needs_of};

/// The plugin that takes any address.
pub(super) const ANY_ADDRESS: &str = "provider-custom";

/// The CLI command(s) and default desktop binary paths each agent can be detected with before its
/// plugin is installed. An installed plugin finds its agent by itself.
/// Kept in sync with all `agent` slot plugins in the official registry (`zenpie-plugins/agents`).
const PROGRAMS: [(&str, &[&str]); 21] = [
    ("agent-claude", &["claude"]),
    ("agent-codex", &["codex"]),
    ("agent-pi", &["pi"]),
    ("agent-omp", &["omp", "%LOCALAPPDATA%/omp/omp.exe"]),
    (
        "agent-opencode",
        &[
            "opencode",
            "~/.opencode/bin/opencode",
            "/Applications/OpenCode.app/Contents/MacOS/OpenCode",
            "~/Applications/OpenCode.app/Contents/MacOS/OpenCode",
            "/Applications/OpenCode Beta.app/Contents/MacOS/OpenCode Beta",
            "~/Applications/OpenCode Beta.app/Contents/MacOS/OpenCode Beta",
            "/Applications/OpenCode Dev.app/Contents/MacOS/OpenCode Dev",
            "~/Applications/OpenCode Dev.app/Contents/MacOS/OpenCode Dev",
            "/Applications/OpenCode (Rune).app/Contents/MacOS/opencode-desktop",
            "~/Applications/OpenCode (Rune).app/Contents/MacOS/opencode-desktop",
            "%LOCALAPPDATA%/Programs/ai.opencode.desktop/OpenCode.exe",
            "%LOCALAPPDATA%/Programs/OpenCode/OpenCode.exe",
            "%LOCALAPPDATA%/OpenCode/OpenCode.exe",
            "%ProgramFiles%/OpenCode/OpenCode.exe",
            "/opt/OpenCode/ai.opencode",
            "/usr/bin/opencode-rune",
        ],
    ),
    ("agent-dsh", &["dsh"]),
    ("agent-gemini-cli", &["gemini"]),
    ("agent-agy", &["agy"]),
    ("agent-copilot-cli", &["copilot"]),
    ("agent-qwen-cli", &["qwen"]),
    ("agent-kimi-cli", &["kimi"]),
    ("agent-kiro-crew", &["kiro-cli"]),
    ("agent-aider", &["aider"]),
    ("agent-goose", &["goose"]),
    ("agent-crush", &["crush"]),
    (
        "agent-freehand",
        &[
            "freehand",
            "/Applications/Freehand.app/Contents/MacOS/Freehand",
            "~/Applications/Freehand.app/Contents/MacOS/Freehand",
            "%LOCALAPPDATA%/Programs/Freehand/Freehand.exe",
            "%LOCALAPPDATA%/Programs/freehand-desktop/Freehand.exe",
            "%ProgramFiles%/Freehand/Freehand.exe",
            "/opt/Freehand/freehand-desktop",
        ],
    ),
    (
        "agent-cursor",
        &[
            "cursor",
            "/Applications/Cursor.app/Contents/MacOS/Cursor",
            "~/Applications/Cursor.app/Contents/MacOS/Cursor",
            "%LOCALAPPDATA%/Programs/cursor/Cursor.exe",
            "/opt/Cursor/cursor",
        ],
    ),
    (
        "agent-trae",
        &[
            "trae",
            "/Applications/Trae.app/Contents/MacOS/Trae",
            "~/Applications/Trae.app/Contents/MacOS/Trae",
            "%LOCALAPPDATA%/Programs/Trae/Trae.exe",
        ],
    ),
    (
        "agent-zed",
        &[
            "zed",
            "/Applications/Zed.app/Contents/MacOS/zed",
            "~/Applications/Zed.app/Contents/MacOS/zed",
            "/Applications/Zed Preview.app/Contents/MacOS/zed",
            "~/Applications/Zed Preview.app/Contents/MacOS/zed",
        ],
    ),
    ("agent-cline", &["cline"]),
    ("agent-roo", &["roo"]),
];

/// Lets an agent use a vendor that speaks another protocol. It asks for no permission.
const BRIDGE: &str = "protocol-bridge";

/// A plugin that must be installed, or switched on, before it can be used.
#[derive(Debug, Clone, PartialEq)]
pub struct NewPlugin {
    pub id: String,
    pub name: String,
    /// Installed already, only switched off.
    pub paused: bool,
    source: Option<String>,
    host: PluginHost,
}

/// An agent that can be added.
#[derive(Debug, Clone, PartialEq)]
pub struct NewAgent {
    pub plugin: NewPlugin,
    /// This machine has the program.
    pub found: bool,
}

/// The plugin being looked at, from the first question until it runs.
#[derive(Debug, Clone, Default)]
pub struct Getting {
    id: String,
    request: u64,
    /// `None` until the package was read.
    pub needs: Option<Vec<Need>>,
    pub sending: bool,
    pub problem: Option<String>,
    /// What gets installed with it.
    pub with: Option<String>,
    package: Option<ApprovalDialogModel>,
}

impl Getting {
    pub fn id(&self) -> &str {
        &self.id
    }
}

impl Live {
    /// Installed plugins of one kind that run.
    pub(super) fn running(&self, slot: &str) -> impl Iterator<Item = &InstalledPluginRow> {
        self.installed
            .iter()
            .filter(move |p| p.active && p.slots.iter().any(|s| s == slot))
    }

    fn paused(&self, id: &str) -> Option<&InstalledPluginRow> {
        self.installed.iter().find(|p| !p.active && p.id == id)
    }

    /// Plugins of one kind to install or switch on.
    pub(super) fn new_plugins(&self, slot: &str) -> Vec<NewPlugin> {
        let paused = self
            .installed
            .iter()
            .filter(|p| !p.active && p.slots.iter().any(|s| s == slot))
            .map(|p| NewPlugin {
                id: p.id.clone(),
                name: p.name.clone(),
                paused: true,
                source: None,
                host: p.host,
            });
        let new = self
            .offered
            .iter()
            .filter(|p| p.entry.slots.iter().any(|s| s.slot == slot))
            .filter(|p| !p.installed && p.incompatible.is_none())
            .filter(|p| self.installed.iter().all(|i| i.id != p.entry.id))
            .map(|p| NewPlugin {
                id: p.entry.id.clone(),
                name: p.entry.name.clone(),
                paused: false,
                source: Some(p.source_id.clone()),
                host: p.host,
            });
        paused.chain(new).collect()
    }

    pub fn new_plugin(&self, id: &str) -> Option<NewPlugin> {
        ["provider", "agent", "skills", "mcp", "router", "observer"]
            .into_iter()
            .flat_map(|slot| self.new_plugins(slot))
            .find(|p| p.id == id)
    }

    /// Agents to add, the ones this machine has first.
    pub fn new_agents(&self) -> Vec<NewAgent> {
        let mut all: Vec<NewAgent> = self
            .new_plugins("agent")
            .into_iter()
            .map(|plugin| NewAgent {
                found: self.found.contains(&plugin.id),
                plugin,
            })
            .collect();
        zenpie_x::sort::sort_by_key(&mut all, |a| !a.found);
        all
    }

    /// Look for agent programs with `find`, which gets their names/paths and returns those it found.
    pub fn look_for_agents(&mut self, find: impl FnOnce(&[&str]) -> Vec<String>) {
        let names: Vec<&str> = PROGRAMS
            .iter()
            .flat_map(|(_, probes)| probes.iter().copied())
            .collect();
        let there = find(&names);
        self.found = PROGRAMS
            .iter()
            .filter(|(_, probes)| probes.iter().any(|p| there.iter().any(|t| t == p)))
            .map(|(plugin, _)| plugin.to_string())
            .collect();
    }

    pub fn icon(&self, plugin: &str) -> Option<&str> {
        self.local_icons
            .get(plugin)
            .or_else(|| self.catalog_icons.get(plugin))
            .map(String::as_str)
    }

    pub fn vendor_icon(&self, plugin: &str) -> Option<&str> {
        if plugin == ANY_ADDRESS || self.address_plugin.as_deref() == Some(plugin) {
            return None;
        }
        self.icon(plugin)
    }

    pub fn agent_icon(&self, id_or_canonical: &str) -> Option<&str> {
        if let Some(svg) = self.icon(id_or_canonical) {
            return Some(svg);
        }
        let target = zenpie_gui_model::matrix::canonical_agent_id(id_or_canonical);
        if target.is_empty() {
            return None;
        }
        let is_agent = |id: &str| {
            id.starts_with("agent-")
                || self
                    .installed
                    .iter()
                    .any(|p| p.id == id && p.slots.iter().any(|s| s == "agent"))
                || self
                    .offered
                    .iter()
                    .any(|p| p.entry.id == id && p.entry.slots.iter().any(|s| s.slot == "agent"))
        };
        for map in [&self.local_icons, &self.catalog_icons] {
            let mut ids: Vec<&String> = map.keys().collect();
            zenpie_x::sort::sort_by(&mut ids, |a, b| a.cmp(b));
            for id in ids {
                if is_agent(id)
                    && zenpie_gui_model::matrix::canonical_agent_id(id) == target
                    && let Some(svg) = map.get(id)
                {
                    return Some(svg.as_str());
                }
            }
        }
        None
    }

    pub fn provider_icon(&self, provider_or_plugin: &str) -> Option<&str> {
        if let Some(svg) = self.vendor_icon(provider_or_plugin) {
            return Some(svg);
        }
        let needle = provider_or_plugin.trim().to_lowercase();
        if needle.is_empty() {
            return None;
        }
        if let Some(d) = self.descriptors.iter().find(|d| {
            d.plugin_id != ANY_ADDRESS
                && self.address_plugin.as_deref() != Some(d.plugin_id.as_str())
                && (d.provider_id.eq_ignore_ascii_case(&needle)
                    || d.name.to_lowercase() == needle
                    || d.plugin_name.to_lowercase() == needle)
        }) {
            return self.vendor_icon(&d.plugin_id);
        }
        if let Some(p) = self.installed.iter().find(|p| {
            p.slots.iter().any(|s| s == "provider") && p.name.trim().to_lowercase() == needle
        }) {
            return self.vendor_icon(&p.id);
        }
        self.vendor_icon(&format!("provider-{needle}"))
    }

    /// The first agent brings the official core WASM protocol plugin along.
    fn bridge_for(&self, id: &str) -> Option<String> {
        let is_agent = self.new_plugins("agent").iter().any(|p| p.id == id);
        let missing = self
            .installed
            .iter()
            .all(|p| !p.slots.iter().any(|s| s == "protocol"));
        let entry = self
            .offered
            .iter()
            .find(|p| p.entry.id == BRIDGE && p.source_id == "official")?;
        let kind_ok = entry.entry.kind.is_empty() || entry.entry.kind.eq_ignore_ascii_case("wasm");
        (is_agent && missing && entry.incompatible.is_none() && kind_ok).then(|| BRIDGE.to_string())
    }

    /// Nothing is known about which vendors exist.
    pub fn index_missing(&self) -> bool {
        self.offered.is_empty()
    }

    /// Find out what a plugin needs, before anything is installed.
    pub fn look_into(&mut self, plugin: &NewPlugin) -> Vec<Command> {
        self.last_request += 1;
        let paused = self.paused(&plugin.id);
        let asked =
            paused.map(|p| zenpie_x::json::from_value::<CapabilityDiff>(p.capabilities.clone()));
        let unreadable = matches!(asked, Some(Err(_)));
        let paused = asked.is_some();
        self.getting = Some(Getting {
            id: plugin.id.clone(),
            request: self.last_request,
            needs: asked.and_then(Result::ok).map(|a| needs_of(&plugin.id, &a)),
            problem: unreadable.then(|| host_t(HostKey::PluginUnreadablePermissions).into()),
            with: self.bridge_for(&plugin.id),
            ..Default::default()
        });
        if paused {
            return Vec::new();
        }
        vec![Command::PreviewInstall {
            request_id: self.last_request,
            id: plugin.id.clone(),
            source: plugin.source.clone(),
            host: plugin.host,
        }]
    }

    pub(super) fn previewed(&mut self, request: u64, answer: Result<ApprovalDialogModel, String>) {
        let Some(getting) = self.getting.as_mut().filter(|g| g.request == request) else {
            return;
        };
        match answer {
            Ok(package) => {
                getting.needs = Some(needs_of(&package.plugin_id, &package.added));
                getting.package = Some(package);
            }
            Err(err) => getting.problem = Some(preview_error_text(&err)),
        }
    }

    /// The operator has seen what it needs, and agrees.
    pub fn get_plugin(&mut self) -> Vec<Command> {
        let Some(getting) = self.getting.as_mut().filter(|g| !g.sending) else {
            return Vec::new();
        };
        let paused = self
            .installed
            .iter()
            .find(|p| !p.active && p.id == getting.id);
        let mut commands = if let Some(row) = paused {
            let mut commands = Vec::new();
            if let Some(sha) = row
                .sha256
                .clone()
                .filter(|_| !row.pending_reasons.is_empty())
            {
                commands.push(Command::ConfirmPlugin {
                    id: row.id.clone(),
                    host: row.host,
                    expected_sha256: sha,
                });
            }
            commands.push(Command::SetPluginEnabled {
                id: row.id.clone(),
                host: row.host,
                enabled: true,
            });
            commands
        } else if let Some(package) = &getting.package {
            vec![Command::ConfirmApply {
                confirmed_sha256: package.new_combined_sha256.clone(),
                dialog: package.clone(),
                enable_after_install: true,
            }]
        } else {
            return Vec::new();
        };
        getting.sending = true;
        getting.problem = None;
        commands.extend(
            getting
                .with
                .clone()
                .filter(|id| id == BRIDGE)
                .map(|id| Command::InstallRecommendedPlugins { ids: vec![id] }),
        );
        commands
    }

    /// Marks for vendors: the words that name one, and its SVG.
    /// Local installed plugin icons always take precedence over remote catalog icons.
    pub fn marks(&self) -> Vec<(Vec<String>, &str)> {
        let mut out = Vec::new();
        let is_provider = |id: &str| {
            id != ANY_ADDRESS
                && self.address_plugin.as_deref() != Some(id)
                && (id.starts_with("provider-")
                    || self
                        .installed
                        .iter()
                        .any(|p| p.id == id && p.slots.iter().any(|s| s == "provider"))
                    || self.descriptors.iter().any(|d| d.plugin_id == id)
                    || self.offered.iter().any(|p| {
                        p.entry.id == id && p.entry.slots.iter().any(|s| s.slot == "provider")
                    }))
        };
        let push_word = |words: &mut Vec<String>, raw: &str| {
            let trimmed = raw.trim().to_lowercase();
            if !trimmed.is_empty() && !words.contains(&trimmed) {
                words.push(trimmed);
            }
        };
        let collect_words = |id: &str| -> Option<Vec<String>> {
            if !is_provider(id) {
                return None;
            }
            let mut words = Vec::new();
            push_word(&mut words, id);
            if let Some(word) = id.strip_prefix("provider-") {
                push_word(&mut words, word);
            }
            if let Some(p) = self.installed.iter().find(|p| p.id == id) {
                push_word(&mut words, &p.name);
            }
            if let Some(entry) = self.offered.iter().find(|p| p.entry.id == id) {
                push_word(&mut words, &entry.entry.name);
            }
            for d in self.descriptors.iter().filter(|d| d.plugin_id == id) {
                push_word(&mut words, &d.provider_id);
                push_word(&mut words, &d.name);
                push_word(&mut words, &d.plugin_name);
            }
            (!words.is_empty()).then_some(words)
        };
        let mut local_ids: Vec<&String> = self.local_icons.keys().collect();
        zenpie_x::sort::sort_by(&mut local_ids, |a, b| a.cmp(b));
        for id in local_ids {
            if let Some(words) = collect_words(id)
                && let Some(svg) = self.local_icons.get(id)
            {
                out.push((words, svg.as_str()));
            }
        }
        let mut catalog_ids: Vec<&String> = self.catalog_icons.keys().collect();
        zenpie_x::sort::sort_by(&mut catalog_ids, |a, b| a.cmp(b));
        for id in catalog_ids {
            if !self.local_icons.contains_key(id)
                && let Some(words) = collect_words(id)
                && let Some(svg) = self.catalog_icons.get(id)
            {
                out.push((words, svg.as_str()));
            }
        }
        out
    }
}

fn preview_error_text(err: &str) -> String {
    let lower = err.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&["timed out", "timeout", "超时"]) {
        host_t(HostKey::PluginPreviewTimeout)
    } else if has(&["429", "rate limit", "限流"]) {
        host_t(HostKey::PluginPreviewRateLimit)
    } else if has(&["sha256", "checksum", "校验"]) {
        host_t(HostKey::PluginPreviewChecksum)
    } else if has(&["502", "503", "504", "bad gateway", "service unavailable"]) {
        host_t(HostKey::PluginPreviewUnavailable)
    } else if has(&[
        "connect", "dns", "tls", "ssl", "reset", "eof", "network", "连接", "网络",
    ]) {
        host_t(HostKey::PluginPreviewConnectFailed)
    } else {
        host_t(HostKey::PluginPreviewDownloadFailed)
    }
    .into()
}
