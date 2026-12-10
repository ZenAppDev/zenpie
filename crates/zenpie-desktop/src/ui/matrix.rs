//! Plugin-backed `MCP 工具` & `技能库 Skills` workbench (Google Material 3 Master-Detail).
//!
//! Powered strictly by the active `Slot::Mcp` / `Slot::Skills` plugin (`live.mcp_settings`,
//! `live.mcp_servers`, `live.rows`), with top-bar search filter, primary `+ 添加` CTA,
//! 1-click Plugin Center install empty state when no hub plugin is active, per-tool interactive
//! assignment pills, connected `常驻加载` vs `按需加载` toggle, and Skills origin/path details.

use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName, WindowExt};
use zenpie_api::McpServerInfo;
use zenpie_decl::{ActionSpec, ActionStyle, Assignment, FieldKind, LoadMode, StatusTone, Targets};

use super::components::{
    c, dot, empty_state_card, hairline_h, mask_account, mono, scroll_column, section_divider,
    status_color, text, tonal_section, weight,
};
use super::hub_drawer::SelectExistingCallback;
use super::key_sheet::{
    open_add_key_sheet, open_edit_key_sheet, open_edit_mcp_server_sheet, open_search_source_sheet,
};
use super::motion::state_layer_hover;
use super::state::{LiveMatrix, row_key};
use super::*;
use crate::hub::{
    SEARCH_KIND_SPECS, SearchSourceDraft, apply_search_sources_to_settings,
    default_search_base_url, next_unique_search_source_id, search_kind_spec,
    search_sources_from_settings,
};
use crate::matrix::{Capability, MatrixRow};
use crate::session::Command;

/// Default skills plugin ID recorded in legacy `skills-lock.json` entries.
const DEFAULT_SKILLS_HUB_ID: &str = "skills-hub";

fn slot_for_plugin_in_live(
    capabilities: &[crate::shell::CapabilityPlugin],
    live: &LiveMatrix,
    plugin_id: &str,
) -> Option<Capability> {
    if let Some(entry) = capabilities.iter().find(|e| e.plugin_id == plugin_id) {
        return match entry.slot.as_str() {
            "mcp" => Some(Capability::Mcp),
            "skills" => Some(Capability::Skills),
            _ => None,
        };
    }
    if let Some(snap) = &live.local_plugins
        && let Some(row) = snap.installed.iter().find(|r| r.id == plugin_id)
    {
        if row.slots.iter().any(|s| s == "mcp") {
            return Some(Capability::Mcp);
        }
        if row.slots.iter().any(|s| s == "skills") {
            return Some(Capability::Skills);
        }
    }
    live.rows
        .iter()
        .find(|r| r.plugin_id == plugin_id)
        .map(|r| r.capability)
}
const WEBSEARCH_PRIMARY_ID: &str = "web_search";
const WEBSEARCH_FETCH_ID: &str = "fetch";
const LEFT_LIST_W: f32 = 260.0;

fn is_builtin_search_id(id: &str) -> bool {
    matches!(id, WEBSEARCH_PRIMARY_ID | WEBSEARCH_FETCH_ID)
}

fn friendly_tool_label(raw: &str) -> String {
    let key = raw.trim().strip_prefix("agent-").unwrap_or(raw.trim());
    match key.to_ascii_lowercase().as_str() {
        "claude" | "claude-code" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "zed" => "Zed".into(),
        "pi" => "Pi".into(),
        "dsh" => "DSH".into(),
        _ => raw.to_string(),
    }
}

// ------------------------------------------------------------------ Inline Search Filter Store

struct SearchInputSlot {
    input: Entity<InputState>,
    _sub: Subscription,
}

#[derive(Default)]
pub(super) struct MatrixSearchStore {
    mcp_query: String,
    skills_query: String,
    mcp_slot: Option<SearchInputSlot>,
    skills_slot: Option<SearchInputSlot>,
}

pub(super) struct ThirdPartyPendingAction {
    plugin_id: String,
    action: ActionSpec,
    text_inputs: BTreeMap<String, Entity<InputState>>,
    bool_inputs: BTreeMap<String, bool>,
    select_inputs: BTreeMap<String, String>,
}

fn build_third_party_pending_action(
    plugin_id: String,
    action: ActionSpec,
    window: &mut Window,
    cx: &mut App,
) -> ThirdPartyPendingAction {
    let mut text_inputs = BTreeMap::new();
    let mut bool_inputs = BTreeMap::new();
    let mut select_inputs = BTreeMap::new();
    for f in &action.inputs {
        match &f.kind {
            FieldKind::Bool => {
                let def = f
                    .default
                    .as_ref()
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                bool_inputs.insert(f.key.clone(), def);
            }
            FieldKind::Select { options } => {
                let def = f
                    .default
                    .as_ref()
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
                    .or_else(|| options.first().map(|o| o.value.clone()))
                    .unwrap_or_default();
                select_inputs.insert(f.key.clone(), def);
            }
            _ => {
                let def = match f.default.as_ref() {
                    Some(serde_json::Value::String(s)) => s.clone(),
                    Some(serde_json::Value::Number(n)) => n.to_string(),
                    _ => String::new(),
                };
                let ph = f.placeholder.clone().unwrap_or_default();
                let ent = cx.new(|cx| {
                    InputState::new(window, cx)
                        .default_value(def)
                        .placeholder(ph)
                });
                text_inputs.insert(f.key.clone(), ent);
            }
        }
    }
    ThirdPartyPendingAction {
        plugin_id,
        action,
        text_inputs,
        bool_inputs,
        select_inputs,
    }
}

impl ShellView {
    pub(in crate::ui) fn matrix_search_query(&self, cap: Capability) -> String {
        let store = self.matrix_search.borrow();
        match cap {
            Capability::Mcp => store.mcp_query.clone(),
            Capability::Skills => store.skills_query.clone(),
        }
    }

    fn active_matrix_search_input(&self, cap: Capability) -> Option<Entity<InputState>> {
        let store = self.matrix_search.borrow();
        let slot = match cap {
            Capability::Mcp => store.mcp_slot.as_ref(),
            Capability::Skills => store.skills_slot.as_ref(),
        };
        slot.map(|s| s.input.clone())
    }

    fn ensure_and_focus_matrix_search_input(
        &mut self,
        cap: Capability,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(input) = self.active_matrix_search_input(cap) {
            input.focus_handle(cx).focus(window, cx);
            cx.notify();
            return;
        }

        let placeholder = match cap {
            Capability::Mcp => "搜索 MCP 工具或地址…",
            Capability::Skills => "搜索技能名称、路径或来源…",
        };
        let initial = self.matrix_search_query(cap);
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(initial)
        });
        input.focus_handle(cx).focus(window, cx);

        let sub = cx.subscribe_in(
            &input,
            window,
            move |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let val = state.read(cx).value().to_string();
                    let mut store = this.matrix_search.borrow_mut();
                    match cap {
                        Capability::Mcp => store.mcp_query = val,
                        Capability::Skills => store.skills_query = val,
                    }
                    drop(store);
                    cx.notify();
                }
            },
        );

        let slot = SearchInputSlot { input, _sub: sub };
        let mut store = self.matrix_search.borrow_mut();
        match cap {
            Capability::Mcp => store.mcp_slot = Some(slot),
            Capability::Skills => store.skills_slot = Some(slot),
        }
        drop(store);
        cx.notify();
    }

    fn clear_matrix_search_query(
        &mut self,
        cap: Capability,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = {
            let mut store = self.matrix_search.borrow_mut();
            match cap {
                Capability::Mcp => {
                    store.mcp_query.clear();
                    store.mcp_slot.as_ref().map(|s| s.input.clone())
                }
                Capability::Skills => {
                    store.skills_query.clear();
                    store.skills_slot.as_ref().map(|s| s.input.clone())
                }
            }
        };
        if let Some(input) = input {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }
}

// ------------------------------------------------------------------ Skill Origin & Path Metadata

#[derive(Debug, Clone, PartialEq, Eq)]
enum SkillOriginKind {
    Remote {
        from_skills_sh: bool,
        repository: String,
        commit_short: String,
    },
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SkillOriginMeta {
    origin: SkillOriginKind,
    /// Normalized relative path displayed cleanly (e.g. `skills/local/my-skill` or `codebase-maintenance`).
    display_path: String,
    summary: String,
}

impl SkillOriginMeta {
    fn is_remote(&self) -> bool {
        matches!(self.origin, SkillOriginKind::Remote { .. })
    }

    fn short_origin_tag(&self) -> &'static str {
        if self.is_remote() {
            "公网 / Git"
        } else {
            "本地独有"
        }
    }
}

/// Format normalized POSIX relative path cleanly for UI display:
/// - local skills under `local/<name>` -> `skills/local/<name>`
/// - public/root skills `<name>` -> `<name>` (e.g. `codebase-maintenance`)
fn format_skill_display_path(raw_path: Option<&str>, id: &str, is_remote: bool) -> String {
    let cleaned = raw_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('\\', "/"))
        .map(|s| {
            s.trim_start_matches("./")
                .trim_start_matches('/')
                .to_string()
        });
    match cleaned {
        Some(p) if p.starts_with("skills/") => p,
        Some(p) if p.starts_with("local/") => format!("skills/{p}"),
        Some(p) => p,
        None if is_remote => id.to_string(),
        None => format!("skills/local/{id}"),
    }
}

#[derive(Default)]
struct SkillMetaCache {
    lock_mtime: Option<SystemTime>,
    settings_mtime: Option<SystemTime>,
    entries: BTreeMap<String, SkillOriginMeta>,
}

static SKILL_META_CACHE: LazyLock<Mutex<SkillMetaCache>> =
    LazyLock::new(|| Mutex::new(SkillMetaCache::default()));

fn parse_skills_metadata_from_json(
    lock_json: Option<&serde_json::Value>,
    settings_json: Option<&serde_json::Value>,
    plugin_id: &str,
) -> BTreeMap<String, SkillOriginMeta> {
    let mut out = BTreeMap::new();

    if let Some(arr) = settings_json
        .and_then(|v| v.get(plugin_id))
        .and_then(|p| p.get("default"))
        .and_then(|m| m.get("skills"))
        .and_then(serde_json::Value::as_array)
    {
        for item in arr {
            let Some(id) = item
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let is_remote = item
                .get("origin")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|o| o.eq_ignore_ascii_case("remote"));
            let raw_path = item.get("path").and_then(serde_json::Value::as_str);
            let summary = item
                .get("summary")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let origin = if is_remote {
                let src = item.get("source");
                let from_skills_sh = src
                    .and_then(|s| s.get("kind"))
                    .and_then(serde_json::Value::as_str)
                    == Some("skills_sh");
                let repository = src
                    .and_then(|s| s.get("repository"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let commit_short = src
                    .and_then(|s| s.get("commit_sha"))
                    .and_then(serde_json::Value::as_str)
                    .map(|c| c.chars().take(7).collect())
                    .unwrap_or_default();
                SkillOriginKind::Remote {
                    from_skills_sh,
                    repository,
                    commit_short,
                }
            } else {
                SkillOriginKind::Local
            };
            out.insert(
                id.to_string(),
                SkillOriginMeta {
                    display_path: format_skill_display_path(raw_path, id, is_remote),
                    origin,
                    summary,
                },
            );
        }
    }

    if let Some(skills_map) = lock_json
        .and_then(|v| v.get("skills"))
        .and_then(serde_json::Value::as_object)
    {
        for (id, entry) in skills_map {
            let entry_plugin = entry
                .get("plugin")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(DEFAULT_SKILLS_HUB_ID);
            if entry_plugin != plugin_id && entry_plugin != DEFAULT_SKILLS_HUB_ID {
                continue;
            }
            let raw_path = entry.get("path").and_then(serde_json::Value::as_str);
            let from_skills_sh = entry
                .get("from_skills_sh")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let repository = entry
                .get("repository")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .trim_start_matches("https://github.com/")
                .to_string();
            let commit_short: String = entry
                .get("commit_sha")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .chars()
                .take(7)
                .collect();
            let summary = entry
                .get("summary")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            out.insert(
                id.clone(),
                SkillOriginMeta {
                    origin: SkillOriginKind::Remote {
                        from_skills_sh,
                        repository,
                        commit_short,
                    },
                    display_path: format_skill_display_path(raw_path, id, true),
                    summary,
                },
            );
        }
    }

    out
}

fn read_file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

fn cached_skill_meta(plugin_id: &str, skill_id: &str) -> SkillOriginMeta {
    let dirs = zenpie_x::dirs::Dirs::resolve(None).ok();
    if let Some(dirs) = dirs {
        let lock_path = dirs.data.join("skills-lock.json");
        let settings_path = dirs.data.join("agent-settings.json");
        let lock_mt = read_file_mtime(&lock_path);
        let settings_mt = read_file_mtime(&settings_path);

        let mut cache = SKILL_META_CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.lock_mtime != lock_mt || cache.settings_mtime != settings_mt {
            let lock_json = std::fs::read(&lock_path)
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
            let settings_json = std::fs::read(&settings_path)
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
            cache.entries = parse_skills_metadata_from_json(
                lock_json.as_ref(),
                settings_json.as_ref(),
                plugin_id,
            );
            cache.lock_mtime = lock_mt;
            cache.settings_mtime = settings_mt;
        }
        if let Some(found) = cache.entries.get(skill_id) {
            return found.clone();
        }
    }

    SkillOriginMeta {
        origin: SkillOriginKind::Local,
        display_path: format_skill_display_path(None, skill_id, false),
        summary: String::new(),
    }
}

// ------------------------------------------------------------------ Plugin MCP Helpers

fn effective_search_sources(live: &LiveMatrix) -> Vec<SearchSourceDraft> {
    search_sources_from_settings(&live.mcp_settings)
}

fn send_save_search_sources(
    live: &mut LiveMatrix,
    plugin_id: &str,
    sources: Vec<SearchSourceDraft>,
) {
    live.mcp_settings = apply_search_sources_to_settings(&live.mcp_settings, &sources);
    let _ = live.tx.send(Command::SaveMcpSearchSources {
        plugin_id: plugin_id.to_string(),
        sources,
    });
}

fn edit_matrix_row(
    live: &mut LiveMatrix,
    plugin: &str,
    id: &str,
    change: impl FnOnce(&mut MatrixRow),
) {
    let saved = live
        .rows
        .iter()
        .find(|r| r.plugin_id == plugin && r.assignment.id == id)
        .cloned();
    if let Some(saved) = saved {
        let draft = live.drafts.entry(row_key(&saved)).or_insert(saved);
        change(draft);
    }
}

fn edit_current_matrix_row(
    live: &mut LiveMatrix,
    plugin: &str,
    fallback_id: &str,
    change: impl FnOnce(&mut MatrixRow),
) {
    let target_id = live
        .selected
        .get(plugin)
        .cloned()
        .unwrap_or_else(|| fallback_id.to_string());
    if live
        .rows
        .iter()
        .any(|r| r.plugin_id == plugin && r.assignment.id == target_id)
    {
        edit_matrix_row(live, plugin, &target_id, change);
    } else if live.current(plugin).is_some() {
        live.edit(plugin, change);
    } else {
        edit_matrix_row(live, plugin, fallback_id, change);
    }
}

fn edit_websearch_group(
    live: &mut LiveMatrix,
    plugin: &str,
    mut change: impl FnMut(&mut MatrixRow),
) {
    for id in [WEBSEARCH_PRIMARY_ID, WEBSEARCH_FETCH_ID] {
        edit_matrix_row(live, plugin, id, |r| change(r));
    }
}

fn load_mode_label(mode: LoadMode) -> &'static str {
    match mode {
        LoadMode::Dynamic => "按需加载",
        _ => "常驻加载",
    }
}

fn websearch_group_summary(
    search: Option<&Assignment>,
    fetch: Option<&Assignment>,
    sources: &[SearchSourceDraft],
) -> String {
    let search_on = search.is_some_and(|a| a.enabled);
    let fetch_on = fetch.is_some_and(|a| a.enabled);
    if !search_on && !fetch_on {
        return "已停用".into();
    }
    let tools = match (search_on, fetch_on) {
        (true, true) => "搜索与抓取",
        (true, false) => "仅联网搜索",
        (false, true) => "仅网页抓取",
        (false, false) => unreachable!(),
    };
    let active_sources: Vec<&SearchSourceDraft> = sources.iter().filter(|s| s.enabled).collect();
    let source_part = match active_sources.as_slice() {
        [] => "待配置引擎".to_string(),
        [only] => only.id.clone(),
        many => format!("{} 等 {} 个引擎", many[0].id, many.len()),
    };
    let mode_part = match (search, fetch) {
        (Some(s), Some(f)) if s.load_mode != f.load_mode => "混合加载",
        (Some(a), _) | (_, Some(a)) => load_mode_label(a.load_mode),
        (None, None) => "常驻加载",
    };
    format!("{tools} · {source_part} · {mode_part}")
}

fn visible_matrix_entry_count(capability: Option<Capability>, rows: &[&MatrixRow]) -> usize {
    if capability != Some(Capability::Mcp) {
        return rows.len();
    }
    let search_count = rows
        .iter()
        .filter(|r| is_builtin_search_id(&r.assignment.id))
        .count();
    if search_count > 1 {
        rows.len() - (search_count - 1)
    } else {
        rows.len()
    }
}

fn assignment_summary(a: &Assignment) -> String {
    if !a.enabled {
        return "已停用".into();
    }
    let scope = match &a.targets {
        Targets::Global => "全部工具".to_string(),
        Targets::Specific { agents } if agents.is_empty() => "未选工具".to_string(),
        Targets::Specific { agents } => format!("{} 个工具", agents.len()),
        _ => "指定工具".to_string(),
    };
    format!("{scope} · {}", load_mode_label(a.load_mode))
}

fn matches_search_query(query: &str, fields: &[&str]) -> bool {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();
    if terms.is_empty() {
        return true;
    }
    let hay = fields.join(" ").to_lowercase();
    terms.iter().all(|t| hay.contains(t))
}

impl ShellView {
    /// Live `MCP 工具` / `技能库 Skills` workbench (and 3rd-party capability fallback).
    pub(super) fn live_matrix(
        &self,
        live: &LiveMatrix,
        plugin: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let capability =
            slot_for_plugin_in_live(&self.capabilities, live, plugin).or(match &self.page {
                PageId::Mcp => Some(Capability::Mcp),
                PageId::Skills => Some(Capability::Skills),
                _ => None,
            });

        // Third-party `zenpie-decl 1.1` community capability page
        if capability.is_none() && !live.rows.iter().any(|r| r.plugin_id == plugin) {
            return self.live_third_party_capability(live, plugin, cx);
        }

        let is_mcp = capability == Some(Capability::Mcp);
        let is_skills = capability == Some(Capability::Skills);
        let active_slot_plugin = capability.and_then(|cap| {
            let slot = cap.slot();
            self.capabilities
                .iter()
                .find(|entry| entry.slot == slot)
                .map(|entry| entry.plugin_id.as_str())
                .or_else(|| {
                    live.local_plugins.as_ref().and_then(|snap| {
                        snap.installed
                            .iter()
                            .find(|r| r.enabled && r.active && r.slots.iter().any(|s| s == slot))
                            .map(|r| r.id.as_str())
                    })
                })
        });
        let plugin = active_slot_plugin.unwrap_or(plugin);
        let hub_active = match capability {
            Some(Capability::Mcp) => live.mcp_enabled || active_slot_plugin.is_some(),
            Some(Capability::Skills) => live.skills_enabled || active_slot_plugin.is_some(),
            None => true,
        };
        let page_title = match capability {
            Some(Capability::Mcp) => "MCP 工具",
            Some(Capability::Skills) => "技能库 Skills",
            None => self
                .capabilities
                .iter()
                .find(|c| c.plugin_id == plugin)
                .map_or("扩展能力", |c| c.label.as_str()),
        };

        let plugin_rows: Vec<&MatrixRow> =
            live.rows.iter().filter(|r| r.plugin_id == plugin).collect();
        let mcp_servers: &[McpServerInfo] = &live.mcp_servers;

        let add_btn = |id: &'static str, compact: bool| {
            capability.map(|cap| {
                let pid = plugin.to_owned();
                let tx = live.tx.clone();
                let agents = live.agents.clone();
                let existing_mcp = if cap == Capability::Mcp {
                    mcp_servers.to_vec()
                } else {
                    Vec::new()
                };
                let shell = cx.entity().downgrade();
                let pid_sel = plugin.to_owned();
                let reduce_motion = self.reduce_motion();
                let on_select_existing: Option<SelectExistingCallback> = (cap == Capability::Mcp)
                    .then(|| {
                        Rc::new(
                            move |server_id: String, window: &mut Window, cx: &mut App| {
                                let _ = shell.update(cx, |this, cx| {
                                    if let Some(live) = &mut this.live {
                                        live.selected.insert(pid_sel.clone(), server_id);
                                    }
                                    this.persist_prefs();
                                    cx.notify();
                                });
                                window.close_sheet(cx);
                            },
                        ) as SelectExistingCallback
                    });
                let btn = Button::new(id)
                    .label("添加")
                    .icon(IconName::Plus)
                    .primary()
                    .on_click(move |_, window, cx| {
                        super::hub_drawer::open(
                            window,
                            cx,
                            super::hub_drawer::DrawerConfig {
                                capability: cap,
                                plugin: pid.clone(),
                                tx: tx.clone(),
                                agents: agents.clone(),
                                existing_mcp: existing_mcp.clone(),
                                on_select_existing: on_select_existing.clone(),
                                reduce_motion,
                            },
                        );
                    });
                if compact { btn.compact() } else { btn }
            })
        };

        // ------------------------------------------------------------ Clean Top Header Bar
        let search_query = capability
            .map(|cap| self.matrix_search_query(cap))
            .unwrap_or_default();
        let search_box = capability.map(|cap| {
            let hover_bg = state_layer_hover(p, false);
            if let Some(input_entity) = self.active_matrix_search_input(cap) {
                div()
                    .debug_selector(|| "matrix-search-active".to_string())
                    .w(px(236.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(div().flex_1().child(Input::new(&input_entity)))
                    .when(!search_query.is_empty(), |d| {
                        d.child(
                            Button::new("matrix-search-clear")
                                .icon(IconName::Close)
                                .ghost()
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.clear_matrix_search_query(cap, window, cx);
                                })),
                        )
                    })
                    .into_any_element()
            } else {
                let placeholder = match cap {
                    Capability::Mcp => "搜索 MCP 工具…",
                    Capability::Skills => "搜索技能…",
                };
                div()
                    .debug_selector(|| "matrix-search-trigger".to_string())
                    .id("matrix-search-trigger")
                    .w(px(236.))
                    .h(px(32.))
                    .px(px(12.))
                    .rounded_full()
                    .bg(c(p.surface_container_high()))
                    .hover(move |d| d.bg(hover_bg))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(13.))
                            .text_color(c(p.text_secondary)),
                    )
                    .child(
                        text(type_scale::SUB, p.text_secondary, placeholder)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.ensure_and_focus_matrix_search_input(cap, window, cx);
                    }))
                    .into_any_element()
            }
        });

        let top_header = div()
            .w_full()
            .flex_shrink_0()
            .px(px(24.))
            .py(px(16.))
            .border_b_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(text(type_scale::H1, p.text_primary, page_title))
                            .when(hub_active, |d| {
                                d.child(text(
                                    type_scale::SUB,
                                    p.text_tertiary(),
                                    format!(
                                        "{} 项",
                                        visible_matrix_entry_count(capability, &plugin_rows)
                                    ),
                                ))
                            }),
                    )
                    .when(hub_active, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .when_some(search_box, |d, sb| d.child(sb))
                                .children(add_btn("add-hub-entry", true)),
                        )
                    }),
            );

        // When neither an external exclusive plugin nor built-in fallback is active, guide the user
        // straight to Plugin Center Catalog to install `mcp-hub` / `skills-hub` in 1 click.
        if !hub_active && let Some(cap) = capability {
            let install_cta = Button::new(match cap {
                Capability::Mcp => "install-mcp-hub-cta",
                Capability::Skills => "install-skills-hub-cta",
            })
            .label("前往插件中心安装")
            .icon(IconName::Plus)
            .primary()
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(live) = &mut this.live {
                    live.selected_plugin_tab = PluginTab::Catalog;
                    let _ = live.tx.send(Command::SyncPlugins {
                        force: false,
                        mark_seen: false,
                    });
                }
                this.goto(PageId::Plugins);
                cx.notify();
            }));
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(top_header)
                .child(
                    self.padded().child(empty_state_card(
                        p,
                        if is_skills {
                            IconName::BookOpen
                        } else {
                            IconName::Network
                        },
                        if is_skills {
                            "尚未安装 Skills 插件"
                        } else {
                            "尚未安装 MCP 插件"
                        },
                        if is_skills {
                            "在插件中心一键安装官方「Skills Hub」或兼容的 skills 插件后，即可管理本地与远端技能库并按需同步给各 AI 工具。"
                        } else {
                            "在插件中心一键安装官方「MCP Hub」或兼容的 mcp 插件后，即可接入远程 MCP 服务与联网搜索工具。"
                        },
                        Some(install_cta.into_any_element()),
                    )),
                )
                .into_any_element();
        }

        // Empty state when zero entries exist
        let saved_opt = live
            .selected
            .get(plugin)
            .and_then(|id| plugin_rows.iter().copied().find(|r| &r.assignment.id == id))
            .or_else(|| plugin_rows.first().copied());

        let Some(saved) = saved_opt else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(top_header)
                .child(
                    self.padded().child(empty_state_card(
                        p,
                        if is_skills {
                            IconName::BookOpen
                        } else {
                            IconName::Network
                        },
                        if is_skills {
                            "还没有添加任何技能"
                        } else {
                            "还没有添加任何 MCP 工具"
                        },
                        if is_skills {
                            "可以从 skills.sh 或 GitHub 导入公开技能，也可以直接在本地技能目录创建私有技能。"
                        } else {
                            "可以从在线目录搜索或手动添加远程 MCP 服务，并按需分配给各个 AI 工具。"
                        },
                        add_btn("add-hub-entry-empty", false).map(IntoElement::into_any_element),
                    )),
                )
                .into_any_element();
        };

        let current = live.drafts.get(&row_key(saved)).unwrap_or(saved);
        let saved_search = is_mcp
            .then(|| {
                plugin_rows
                    .iter()
                    .copied()
                    .find(|r| r.assignment.id == WEBSEARCH_PRIMARY_ID)
            })
            .flatten();
        let saved_fetch = is_mcp
            .then(|| {
                plugin_rows
                    .iter()
                    .copied()
                    .find(|r| r.assignment.id == WEBSEARCH_FETCH_ID)
            })
            .flatten();
        let eff_search = saved_search.map(|r| live.drafts.get(&row_key(r)).unwrap_or(r));
        let eff_fetch = saved_fetch.map(|r| live.drafts.get(&row_key(r)).unwrap_or(r));
        let is_websearch_group = is_mcp && is_builtin_search_id(&current.assignment.id);
        let active_row = if is_websearch_group {
            eff_search.or(eff_fetch).unwrap_or(current)
        } else {
            current
        };
        let a = &active_row.assignment;
        let dirty = if is_websearch_group {
            saved_search.is_some_and(|r| live.is_dirty(r))
                || saved_fetch.is_some_and(|r| live.is_dirty(r))
        } else {
            live.is_dirty(saved)
        };
        let search_sources = if is_mcp {
            effective_search_sources(live)
        } else {
            Vec::new()
        };

        // ------------------------------------------------------------ Left List (260px tonal)
        let left_bg = c(p.surface_container()).opacity(if p.is_translucent() { 0.72 } else { 1.0 });
        let mut list = div()
            .w(px(LEFT_LIST_W))
            .flex_none()
            .h_full()
            .bg(left_bg)
            .border_r_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .flex_col();

        // Skills bulk bar (everyday Chinese, zero jargon)
        if is_skills && !plugin_rows.is_empty() {
            let all_ids: Vec<String> = plugin_rows
                .iter()
                .map(|r| r.assignment.id.clone())
                .collect();
            let selected_count = all_ids
                .iter()
                .filter(|id| live.skills_checked.contains(*id))
                .count();
            let all_checked = selected_count == all_ids.len() && !all_ids.is_empty();
            let toggle_ids = all_ids.clone();
            let pid_default = plugin.to_owned();
            let pid_dynamic = plugin.to_owned();

            let bulk_bar = div()
                .px(px(12.))
                .py(px(10.))
                .border_b_1()
                .border_color(c(p.outline_variant()))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            Checkbox::new("skills-select-all")
                                .label(if selected_count > 0 {
                                    format!("已选 {selected_count}/{}", all_ids.len())
                                } else {
                                    format!("全选 ({})", all_ids.len())
                                })
                                .checked(all_checked)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        if *checked {
                                            for id in &toggle_ids {
                                                live.skills_checked.insert(id.clone());
                                            }
                                        } else {
                                            live.skills_checked.clear();
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.text_tertiary(),
                            if selected_count > 0 {
                                "已选"
                            } else {
                                "全部"
                            },
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            Button::new("skills-apply-default")
                                .label("一键常驻启用")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let targets: Vec<MatrixRow> = live
                                            .rows
                                            .iter()
                                            .filter(|r| {
                                                r.plugin_id == pid_default
                                                    && (live.skills_checked.is_empty()
                                                        || live
                                                            .skills_checked
                                                            .contains(&r.assignment.id))
                                            })
                                            .cloned()
                                            .map(|mut r| {
                                                r.assignment.enabled = true;
                                                r.assignment.targets = Targets::Global;
                                                r.assignment.load_mode = LoadMode::Static;
                                                r
                                            })
                                            .collect();
                                        if !targets.is_empty() {
                                            let _ = live.tx.send(Command::SaveMatrixBatch(targets));
                                            live.message =
                                                Some("正在批量设为全部工具常驻加载…".into());
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("skills-apply-dynamic")
                                .label("按需加载")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let targets: Vec<MatrixRow> = live
                                            .rows
                                            .iter()
                                            .filter(|r| {
                                                r.plugin_id == pid_dynamic
                                                    && (live.skills_checked.is_empty()
                                                        || live
                                                            .skills_checked
                                                            .contains(&r.assignment.id))
                                            })
                                            .cloned()
                                            .map(|mut r| {
                                                r.assignment.enabled = true;
                                                r.assignment.targets = Targets::Global;
                                                r.assignment.load_mode = LoadMode::Dynamic;
                                                r
                                            })
                                            .collect();
                                        if !targets.is_empty() {
                                            let _ = live.tx.send(Command::SaveMatrixBatch(targets));
                                            live.message = Some("正在批量设为按需加载…".into());
                                        }
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            list = list.child(bulk_bar);
        }

        let mut entries = scroll_column("hub-matrix-list").py(px(8.)).gap(px(2.));
        let mut rendered_websearch = false;
        let mut visible_rendered = 0usize;

        for row in &plugin_rows {
            let (pid, id) = row_key(row);
            if is_mcp && is_builtin_search_id(&id) {
                if rendered_websearch {
                    continue;
                }
                rendered_websearch = true;
                let summary = websearch_group_summary(
                    eff_search.map(|r| &r.assignment),
                    eff_fetch.map(|r| &r.assignment),
                    &search_sources,
                );
                if !matches_search_query(
                    &search_query,
                    &[
                        "联网搜索与网页抓取",
                        "web_search",
                        "fetch",
                        "web search",
                        &summary,
                    ],
                ) {
                    continue;
                }
                visible_rendered += 1;
                let group_enabled = eff_search.is_some_and(|r| r.assignment.enabled)
                    || eff_fetch.is_some_and(|r| r.assignment.enabled);
                let row_status = if group_enabled {
                    Status::Ok
                } else {
                    Status::Idle
                };
                let select_id = saved_search
                    .or(saved_fetch)
                    .map(|r| r.assignment.id.clone())
                    .unwrap_or_else(|| WEBSEARCH_PRIMARY_ID.to_string());
                let selected = is_websearch_group;
                let hover_bg = state_layer_hover(p, selected);

                entries = entries.child(
                    div()
                        .id("entry-websearch-group")
                        .mx(px(8.))
                        .h(px(54.))
                        .px(px(12.))
                        .rounded(px(10.))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(c(p.primary_container())))
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .child(
                                    text(
                                        type_scale::BODY,
                                        if selected {
                                            p.on_primary_container()
                                        } else {
                                            p.text_primary
                                        },
                                        "联网搜索与网页抓取",
                                    )
                                    .font_weight(weight(if selected { 600 } else { 500 }))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                                )
                                .child(
                                    text(
                                        type_scale::SUB,
                                        if selected {
                                            p.on_primary_container()
                                        } else {
                                            p.text_secondary
                                        },
                                        summary,
                                    )
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                                ),
                        )
                        .child(dot(p, row_status))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.selected.insert(pid.clone(), select_id.clone());
                            }
                            this.persist_prefs();
                            cx.notify();
                        })),
                );
                continue;
            }

            let effective = live.drafts.get(&(pid.clone(), id.clone())).unwrap_or(row);
            let label = if effective.assignment.label.is_empty() {
                id.clone()
            } else {
                effective.assignment.label.clone()
            };
            let skill_meta = is_skills.then(|| cached_skill_meta(plugin, &id));
            let srv_url = if is_mcp {
                mcp_servers
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| s.url.as_str())
                    .unwrap_or("")
            } else {
                ""
            };
            let summary = if let Some(meta) = &skill_meta {
                format!(
                    "{} · {}",
                    meta.short_origin_tag(),
                    assignment_summary(&effective.assignment)
                )
            } else {
                assignment_summary(&effective.assignment)
            };

            let path_field = skill_meta
                .as_ref()
                .map(|m| m.display_path.as_str())
                .unwrap_or("");
            let desc_field = skill_meta
                .as_ref()
                .map(|m| m.summary.as_str())
                .unwrap_or("");
            if !matches_search_query(
                &search_query,
                &[&id, &label, &summary, srv_url, path_field, desc_field],
            ) {
                continue;
            }
            visible_rendered += 1;

            let selected = !is_websearch_group && id == a.id;
            let row_status = if effective.assignment.enabled {
                Status::Ok
            } else {
                Status::Idle
            };
            let check_id = id.clone();
            let is_checked = live.skills_checked.contains(&id);
            let hover_bg = state_layer_hover(p, selected);

            entries = entries.child(
                div()
                    .id(SharedString::from(format!("entry-{id}")))
                    .mx(px(8.))
                    .h(px(54.))
                    .px(px(10.))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(c(p.primary_container())))
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(is_skills, |d| {
                        d.child(
                            div().flex_none().child(
                                Checkbox::new(SharedString::from(format!("skill-chk-{check_id}")))
                                    .checked(is_checked)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            if *checked {
                                                live.skills_checked.insert(check_id.clone());
                                            } else {
                                                live.skills_checked.remove(&check_id);
                                            }
                                        }
                                        cx.notify();
                                    })),
                            ),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                text(
                                    type_scale::BODY,
                                    if selected {
                                        p.on_primary_container()
                                    } else {
                                        p.text_primary
                                    },
                                    label,
                                )
                                .font_weight(weight(if selected { 600 } else { 500 }))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                            )
                            .child(
                                text(
                                    type_scale::SUB,
                                    if selected {
                                        p.on_primary_container()
                                    } else {
                                        p.text_secondary
                                    },
                                    summary,
                                )
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                            ),
                    )
                    .child(dot(p, row_status))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(live) = &mut this.live {
                            live.selected.insert(pid.clone(), id.clone());
                        }
                        this.persist_prefs();
                        cx.notify();
                    })),
            );
        }

        if visible_rendered == 0 {
            entries = entries.child(div().px(px(16.)).py(px(20.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "没有找到匹配项，可尝试更换搜索词。",
            )));
        }

        list = list.child(entries);

        // ------------------------------------------------------------ Right Detail Workbench
        let search_enabled = eff_search.is_some_and(|r| r.assignment.enabled);
        let fetch_enabled = eff_fetch.is_some_and(|r| r.assignment.enabled);
        let group_enabled = search_enabled || fetch_enabled;
        let header_enabled = if is_websearch_group {
            group_enabled
        } else {
            a.enabled
        };
        let entry_title = if is_websearch_group {
            "联网搜索与网页抓取".to_string()
        } else if a.label.is_empty() {
            a.id.clone()
        } else {
            a.label.clone()
        };
        let header_summary = if is_websearch_group {
            websearch_group_summary(
                eff_search.map(|r| &r.assignment),
                eff_fetch.map(|r| &r.assignment),
                &search_sources,
            )
        } else {
            assignment_summary(a)
        };
        let pid_enable = plugin.to_owned();
        let entry_id_enable = a.id.clone();
        let entry_switch_id = SharedString::from(format!(
            "matrix-entry-enabled-{plugin}-{}",
            if is_websearch_group {
                "websearch"
            } else {
                a.id.as_str()
            }
        ));

        let detail_header = div()
            .flex_shrink_0()
            .px(px(28.))
            .py(px(18.))
            .border_b_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(text(type_scale::H1, p.text_primary, entry_title))
                            .child(dot(
                                p,
                                if header_enabled {
                                    Status::Ok
                                } else {
                                    Status::Idle
                                },
                            ))
                            .child(text(
                                type_scale::SUB,
                                if header_enabled {
                                    p.ok
                                } else {
                                    p.text_secondary
                                },
                                if header_enabled {
                                    "已启用"
                                } else {
                                    "已停用"
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(10.))
                            .child(mono(
                                p.text_tertiary(),
                                if is_websearch_group {
                                    "web_search · fetch".to_string()
                                } else {
                                    a.id.clone()
                                },
                                cx,
                            ))
                            .child(text(type_scale::SUB, p.text_secondary, header_summary)),
                    ),
            )
            .child(
                div().flex_none().child(
                    Switch::new(entry_switch_id)
                        .cursor_pointer()
                        .label("启用")
                        .checked(header_enabled)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(live) = &mut this.live {
                                if is_websearch_group {
                                    edit_websearch_group(live, &pid_enable, |r| {
                                        r.assignment.enabled = *checked;
                                    });
                                } else {
                                    edit_current_matrix_row(
                                        live,
                                        &pid_enable,
                                        &entry_id_enable,
                                        |r| r.assignment.enabled = *checked,
                                    );
                                }
                            }
                            cx.notify();
                        })),
                ),
            );

        let specific = matches!(a.targets, Targets::Specific { .. });
        let pid_scope = plugin.to_owned();
        let entry_id_scope = a.id.clone();
        let mut detail_scroll = scroll_column("hub-matrix-detail")
            .px(px(28.))
            .pt(px(20.))
            .gap(px(16.));

        let mut form_inner = div()
            .w_full()
            .max_w(px(780.))
            .flex()
            .flex_col()
            .gap(px(14.));

        // MCP-specific sections (WebSearch engines / remote server auth headers)
        if is_mcp {
            if is_websearch_group {
                form_inner = form_inner
                    .child(self.mcp_websearch_tools_section(
                        plugin,
                        saved_search.is_some(),
                        search_enabled,
                        saved_fetch.is_some(),
                        fetch_enabled,
                        cx,
                    ))
                    .child(section_divider(p))
                    .child(self.mcp_search_sources_section(live, plugin, fetch_enabled, cx))
                    .child(section_divider(p));
            } else if let Some(server) = mcp_servers.iter().find(|s| s.id == a.id) {
                form_inner = form_inner
                    .child(self.mcp_server_auth_section(live, server, cx))
                    .child(section_divider(p));
            }
        }

        // Skills-specific origin & normalized relative path section
        if is_skills {
            let meta = cached_skill_meta(plugin, &a.id);
            form_inner = form_inner
                .child(self.skill_origin_section(&meta, cx))
                .child(section_divider(p));
        }

        // Section: Per-tool assignment pills
        let mut target_section = tonal_section(p).p(px(18.)).gap(px(12.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(text(type_scale::GROUP, p.text_primary, "适用 AI 工具"))
                .child(self.segmented(
                    "scope",
                    &["全部 AI 工具".into(), "指定 AI 工具".into()],
                    usize::from(specific),
                    move |this, i, _, _| {
                        if let Some(live) = &mut this.live {
                            let apply_scope = |r: &mut MatrixRow| match (i, &r.assignment.targets) {
                                (0, _) => r.assignment.targets = Targets::Global,
                                (_, Targets::Global) => {
                                    r.assignment.targets = Targets::Specific { agents: vec![] }
                                }
                                _ => (),
                            };
                            if is_websearch_group {
                                edit_websearch_group(live, &pid_scope, apply_scope);
                            } else {
                                edit_current_matrix_row(
                                    live,
                                    &pid_scope,
                                    &entry_id_scope,
                                    apply_scope,
                                );
                            }
                        }
                    },
                    cx,
                )),
        );

        if let Targets::Specific { agents } = &a.targets {
            let mut available = live.agents.clone();
            available.extend(agents.iter().cloned());
            available.sort();
            available.dedup();
            let all_agents = available.clone();
            let pid_all = plugin.to_owned();
            let pid_none = plugin.to_owned();
            let entry_id_all = a.id.clone();
            let entry_id_none = a.id.clone();

            let mut pills = div().flex().flex_wrap().items_center().gap(px(8.));
            for name in available {
                let is_on = agents.contains(&name);
                let pid_pill = plugin.to_owned();
                let entry_id_pill = a.id.clone();
                let hover_bg = state_layer_hover(p, is_on);
                let display = friendly_tool_label(&name);

                pills = pills.child(
                    div()
                        .id(SharedString::from(format!("target-pill-{name}")))
                        .h(px(32.))
                        .px(px(13.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(if is_on {
                            c(p.primary_container())
                        } else {
                            c(p.surface_container_high())
                        })
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .when(is_on, |d| {
                            d.child(
                                Icon::new(IconName::Check)
                                    .size(px(13.))
                                    .text_color(c(p.on_primary_container())),
                            )
                        })
                        .child(
                            text(
                                type_scale::SUB,
                                if is_on {
                                    p.on_primary_container()
                                } else {
                                    p.text_primary
                                },
                                display,
                            )
                            .font_weight(weight(if is_on { 600 } else { 500 }))
                            .whitespace_nowrap(),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(live) = &mut this.live {
                                let next_checked = !is_on;
                                let apply_agent = |r: &mut MatrixRow| {
                                    if let Targets::Specific { agents } = &mut r.assignment.targets
                                    {
                                        agents.retain(|x| x != &name);
                                        if next_checked {
                                            agents.push(name.clone());
                                        }
                                    }
                                };
                                if is_websearch_group {
                                    edit_websearch_group(live, &pid_pill, apply_agent);
                                } else {
                                    edit_current_matrix_row(
                                        live,
                                        &pid_pill,
                                        &entry_id_pill,
                                        apply_agent,
                                    );
                                }
                            }
                            cx.notify();
                        })),
                );
            }

            target_section = target_section
                .child(hairline_h(p))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("点击切换生效工具（已选 {} 个）", agents.len()),
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(
                                    Button::new("target-select-all")
                                        .label("全选")
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(live) = &mut this.live {
                                                let apply_all = |r: &mut MatrixRow| {
                                                    r.assignment.targets = Targets::Specific {
                                                        agents: all_agents.clone(),
                                                    };
                                                };
                                                if is_websearch_group {
                                                    edit_websearch_group(live, &pid_all, apply_all);
                                                } else {
                                                    edit_current_matrix_row(
                                                        live,
                                                        &pid_all,
                                                        &entry_id_all,
                                                        apply_all,
                                                    );
                                                }
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("target-clear-all")
                                        .label("清空")
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(live) = &mut this.live {
                                                let apply_clear = |r: &mut MatrixRow| {
                                                    r.assignment.targets =
                                                        Targets::Specific { agents: vec![] };
                                                };
                                                if is_websearch_group {
                                                    edit_websearch_group(
                                                        live,
                                                        &pid_none,
                                                        apply_clear,
                                                    );
                                                } else {
                                                    edit_current_matrix_row(
                                                        live,
                                                        &pid_none,
                                                        &entry_id_none,
                                                        apply_clear,
                                                    );
                                                }
                                            }
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(pills);
        } else {
            target_section = target_section.child(text(
                type_scale::SUB,
                p.text_secondary,
                "自动提供给所有已接入的 AI 工具使用。",
            ));
        }

        // Section: Connected segmented toggle for 常驻加载 vs 按需加载
        let pid_mode = plugin.to_owned();
        let entry_id_mode = a.id.clone();
        let mode_hint = match (
            capability,
            is_websearch_group,
            a.load_mode == LoadMode::Dynamic,
        ) {
            (Some(Capability::Skills), _, true) => {
                "按需加载：先只告诉 AI 工具这条技能的简短标题，匹配到任务时再读取完整内容，更省上下文空间。"
            }
            (Some(Capability::Skills), _, false) => {
                "常驻加载：直接写入 AI 工具的技能目录，适合每天高频使用的核心技能。"
            }
            (_, true, true) => {
                "按需加载：仅在需要联网查资料或读网页时自动展开工具说明，平时不占上下文空间。"
            }
            (_, true, false) => {
                "常驻加载：始终将联网搜索与网页抓取工具直接提供给 AI 工具，开箱即可调用。"
            }
            (_, false, true) => {
                "按需加载：仅在任务匹配到相关能力时自动查找并展开工具，显著节省上下文空间。"
            }
            (_, false, false) => "常驻加载：始终将该服务的全部工具直接提供给 AI 工具使用。",
        };

        let mode_section = tonal_section(p)
            .p(px(18.))
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(type_scale::GROUP, p.text_primary, "加载方式"))
                    .child(self.segmented(
                        "load-mode",
                        &["常驻加载".into(), "按需加载".into()],
                        usize::from(a.load_mode == LoadMode::Dynamic),
                        move |this, i, _, _| {
                            if let Some(live) = &mut this.live {
                                let next_mode = if i == 0 {
                                    LoadMode::Static
                                } else {
                                    LoadMode::Dynamic
                                };
                                if is_websearch_group {
                                    edit_websearch_group(live, &pid_mode, |r| {
                                        r.assignment.load_mode = next_mode;
                                    });
                                } else {
                                    edit_current_matrix_row(live, &pid_mode, &entry_id_mode, |r| {
                                        r.assignment.load_mode = next_mode
                                    });
                                }
                            }
                        },
                        cx,
                    )),
            )
            .child(text(type_scale::SUB, p.text_secondary, mode_hint));

        form_inner = form_inner
            .child(target_section)
            .child(section_divider(p))
            .child(mode_section);
        detail_scroll = detail_scroll.child(form_inner);

        // Sticky save footer
        let id_cancel = row_key(saved);
        let pid_cancel_ws = plugin.to_owned();
        let save_row = active_row.clone();
        let save_ws_batch: Vec<MatrixRow> = if is_websearch_group {
            [eff_search, eff_fetch]
                .into_iter()
                .flatten()
                .cloned()
                .map(|mut r| {
                    r.assignment.targets = a.targets.clone();
                    r.assignment.load_mode = a.load_mode;
                    r
                })
                .collect()
        } else {
            Vec::new()
        };
        let pid_apply_all = plugin.to_owned();
        let template_assignment = a.clone();

        let footer = div()
            .h(px(size::STICKY_BAR_H + 4.))
            .flex_none()
            .px(px(28.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(text(
                type_scale::SUB,
                if dirty { p.warn } else { p.text_secondary },
                if dirty {
                    "有未保存的改动"
                } else {
                    "已保存并生效"
                },
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(is_skills, |d| {
                        d.child(
                            Button::new("apply-current-to-all-skills")
                                .label("应用到全部技能")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let batch: Vec<MatrixRow> = live
                                            .rows
                                            .iter()
                                            .filter(|r| r.plugin_id == pid_apply_all)
                                            .cloned()
                                            .map(|mut r| {
                                                r.assignment.enabled = template_assignment.enabled;
                                                r.assignment.targets =
                                                    template_assignment.targets.clone();
                                                r.assignment.load_mode =
                                                    template_assignment.load_mode;
                                                r
                                            })
                                            .collect();
                                        if !batch.is_empty() {
                                            let _ = live.tx.send(Command::SaveMatrixBatch(batch));
                                            live.message =
                                                Some("正在将当前设置应用到全部技能…".into());
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("cancel")
                            .label("取消")
                            .ghost()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    if is_websearch_group {
                                        live.drafts.remove(&(
                                            pid_cancel_ws.clone(),
                                            WEBSEARCH_PRIMARY_ID.to_string(),
                                        ));
                                        live.drafts.remove(&(
                                            pid_cancel_ws.clone(),
                                            WEBSEARCH_FETCH_ID.to_string(),
                                        ));
                                    } else {
                                        live.drafts.remove(&id_cancel);
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("save")
                            .label("保存改动")
                            .primary()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let sent = if is_websearch_group && !save_ws_batch.is_empty() {
                                        live.tx
                                            .send(Command::SaveMatrixBatch(save_ws_batch.clone()))
                                            .is_ok()
                                    } else {
                                        live.tx.send(Command::SaveMatrix(save_row.clone())).is_ok()
                                    };
                                    live.message = Some(
                                        if sent {
                                            "正在保存…"
                                        } else {
                                            "本地服务连接已断开，改动尚未保存"
                                        }
                                        .into(),
                                    );
                                }
                                cx.notify();
                            })),
                    ),
            );

        let detail_pane = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .flex()
            .flex_col()
            .child(detail_header)
            .child(detail_scroll)
            .child(footer);

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(top_header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .child(list)
                    .child(detail_pane),
            )
            .into_any_element()
    }

    /// Clean tonal section displaying a Skill's origin (`公网 / Git 可更新` vs `本地独有 · 受保护`)
    /// and normalized relative path (`skills/local/my-skill` or `codebase-maintenance`).
    fn skill_origin_section(&self, meta: &SkillOriginMeta, cx: &App) -> Div {
        let p = self.palette();
        let (status, origin_title, origin_detail) = match &meta.origin {
            SkillOriginKind::Remote {
                from_skills_sh,
                repository,
                commit_short,
            } => {
                let channel = if *from_skills_sh {
                    "skills.sh"
                } else {
                    "GitHub"
                };
                let mut detail = format!("来源：{channel}");
                if !repository.is_empty() {
                    detail.push_str(&format!(" · {repository}"));
                }
                if !commit_short.is_empty() {
                    detail.push_str(&format!(" ({commit_short})"));
                }
                (Status::Ok, "公网 / Git · 可更新", detail)
            }
            SkillOriginKind::Local => (
                Status::Idle,
                "本地独有 · 受保护",
                "仅保存在本机技能目录，不会被外部更新覆盖或删除".to_string(),
            ),
        };

        let mut section = tonal_section(p)
            .p(px(18.))
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(type_scale::GROUP, p.text_primary, "来源与路径"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(dot(p, status))
                            .child(
                                text(type_scale::SUB, status_color(p, status), origin_title)
                                    .font_weight(weight(500)),
                            ),
                    ),
            )
            .child(text(type_scale::SUB, p.text_secondary, origin_detail))
            .child(hairline_h(p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(type_scale::SUB, p.text_secondary, "相对路径"))
                    .child(mono(p.text_primary, meta.display_path.clone(), cx)),
            );

        if !meta.summary.is_empty() {
            section = section.child(hairline_h(p)).child(text(
                type_scale::SUB,
                p.text_secondary,
                meta.summary.clone(),
            ));
        }
        section
    }

    /// Clean tonal section for a remote MCP server's connection URL, test button, and auth headers/keys.
    fn mcp_server_auth_section(
        &self,
        live: &LiveMatrix,
        server: &McpServerInfo,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hide_accounts = self.hide_accounts();
        let tx_edit = live.tx.clone();
        let server_edit = server.clone();
        let test_id = server.id.clone();
        let del_id = server.id.clone();
        let del_id_confirm = server.id.clone();
        let confirming_delete = live.pending_delete_mcp.as_deref() == Some(server.id.as_str());

        let source_desc = match server
            .source
            .as_ref()
            .and_then(|s| s.get("kind"))
            .and_then(serde_json::Value::as_str)
        {
            Some("registry") => "来自公开 MCP 目录",
            _ => "手动添加的远程服务",
        };

        let mut actions = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                Button::new(SharedString::from(format!("mcp-srv-test-{}", server.id)))
                    .label("测试连接")
                    .icon(IconName::RefreshCw)
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::TestMcpServer {
                                id: test_id.clone(),
                            });
                            live.message = Some("正在测试 MCP 服务连接…".into());
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("mcp-srv-edit-{}", server.id)))
                    .label("编辑连接")
                    .outline()
                    .compact()
                    .on_click(move |_, window, cx| {
                        open_edit_mcp_server_sheet(
                            window,
                            cx,
                            tx_edit.clone(),
                            server_edit.clone(),
                        );
                    }),
            );

        if confirming_delete {
            actions = actions
                .child(
                    Button::new(SharedString::from(format!("mcp-srv-del-ok-{}", server.id)))
                        .label("确认删除")
                        .danger()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.pending_delete_mcp = None;
                                let _ = live.tx.send(Command::DeleteMcpServer {
                                    id: del_id_confirm.clone(),
                                });
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!(
                        "mcp-srv-del-cancel-{}",
                        server.id
                    )))
                    .label("取消")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            live.pending_delete_mcp = None;
                        }
                        cx.notify();
                    })),
                );
        } else {
            actions = actions.child(
                Button::new(SharedString::from(format!("mcp-srv-del-{}", server.id)))
                    .label("删除")
                    .danger()
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            live.pending_delete_mcp = Some(del_id.clone());
                        }
                        cx.notify();
                    })),
            );
        }

        let mut section = tonal_section(p)
            .p(px(18.))
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::GROUP, p.text_primary, "连接与访问密钥"))
                            .child(text(type_scale::SUB, p.text_secondary, source_desc)),
                    )
                    .child(actions),
            )
            .child(mono(p.text_primary, server.url.clone(), cx));

        if let Some(res) = live.mcp_test_results.get(&server.id) {
            let banner_text = if res.ok {
                match res.tool_count {
                    Some(n) => format!("连接正常 · 发现 {n} 个工具 · {} ms", res.latency_ms),
                    None => format!("连接正常 · {} ms", res.latency_ms),
                }
            } else {
                format!(
                    "连接失败（{} ms）：{}",
                    res.latency_ms,
                    res.message.as_deref().unwrap_or("请检查网络或访问密钥")
                )
            };
            let st = if res.ok { Status::Ok } else { Status::Error };
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(p, st))
                    .child(text(type_scale::SUB, status_color(p, st), banner_text)),
            );
        }

        if server.auth_headers.is_empty() {
            let tx_add_auth = live.tx.clone();
            let srv_add_auth = server.clone();
            section = section.child(hairline_h(p)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "当前无需密钥（匿名访问）。如果该服务需要 API 密钥，可在此添加。",
                    ))
                    .child(
                        Button::new(SharedString::from(format!(
                            "mcp-srv-add-auth-{}",
                            server.id
                        )))
                        .label("添加密钥")
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_edit_mcp_server_sheet(
                                window,
                                cx,
                                tx_add_auth.clone(),
                                srv_add_auth.clone(),
                            );
                        }),
                    ),
            );
            return section;
        }

        for hdr in &server.auth_headers {
            let tx_add = live.tx.clone();
            let pl = server.plugin_id.clone();
            let pool_name = hdr.pool.clone();
            let add_title = format!("添加访问密钥 · {} ({})", server.label, hdr.name);
            let header_title = if hdr.bearer {
                format!("{} (Bearer)", hdr.name)
            } else {
                hdr.name.clone()
            };

            let mut hdr_block = div().flex().flex_col().gap(px(8.)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(text(type_scale::BODY, p.text_primary, header_title))
                            .when(hdr.keys.is_empty(), |d| {
                                d.child(text(type_scale::SUB, p.warn, "尚未填写密钥"))
                            }),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "mcp-hdr-add-{}-{}",
                            server.id, hdr.pool
                        )))
                        .label(if hdr.keys.is_empty() {
                            "立即填写密钥"
                        } else {
                            "添加密钥"
                        })
                        .when(hdr.keys.is_empty(), |b| b.primary())
                        .when(!hdr.keys.is_empty(), |b| b.outline())
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_add_key_sheet(
                                window,
                                cx,
                                tx_add.clone(),
                                pl.clone(),
                                pool_name.clone(),
                                add_title.clone(),
                            );
                        }),
                    ),
            );

            for k in &hdr.keys {
                let st = match k.health.as_str() {
                    "healthy" => Status::Ok,
                    "cooldown" | "half_open" => Status::Warn,
                    _ => Status::Error,
                };
                let health_label = match (k.health.as_str(), k.cooldown_secs) {
                    ("healthy", _) => "正常".to_string(),
                    ("cooldown", Some(sec)) => format!("冷却 {sec}s"),
                    ("cooldown", None) => "冷却中".to_string(),
                    ("half_open", _) => "恢复检查中".to_string(),
                    _ => "密钥无效".to_string(),
                };
                let tx_ek = live.tx.clone();
                let pl_e = server.plugin_id.clone();
                let po_e = hdr.pool.clone();
                let key_clone = k.clone();
                let pl_r = server.plugin_id.clone();
                let po_r = hdr.pool.clone();
                let kid = k.id;
                hdr_block = hdr_block.child(
                    div()
                        .py(px(6.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(dot(p, st))
                                .child(text(
                                    type_scale::SUB,
                                    p.text_primary,
                                    mask_account(&k.label, hide_accounts),
                                ))
                                .child(mono(p.text_secondary, k.masked.clone(), cx))
                                .child(text(type_scale::SUB, status_color(p, st), health_label)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "mcp-key-edit-{}-{}-{kid}",
                                        server.id, hdr.pool
                                    )))
                                    .label("修改")
                                    .outline()
                                    .compact()
                                    .on_click(
                                        move |_, window, cx| {
                                            open_edit_key_sheet(
                                                window,
                                                cx,
                                                tx_ek.clone(),
                                                pl_e.clone(),
                                                po_e.clone(),
                                                key_clone.clone(),
                                            );
                                        },
                                    ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "mcp-key-del-{}-{}-{kid}",
                                        server.id, hdr.pool
                                    )))
                                    .label("删除")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::RemovePoolKey {
                                                plugin: pl_r.clone(),
                                                pool: po_r.clone(),
                                                key_id: kid,
                                            });
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
            }

            section = section.child(hairline_h(p)).child(hdr_block);
        }

        section
    }

    /// Built-in Web Search & Fetch toggle section (no nested card borders).
    fn mcp_websearch_tools_section(
        &self,
        plugin_id: &str,
        has_search: bool,
        search_enabled: bool,
        has_fetch: bool,
        fetch_enabled: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let enabled_cnt =
            usize::from(has_search && search_enabled) + usize::from(has_fetch && fetch_enabled);
        let total_cnt = usize::from(has_search) + usize::from(has_fetch);

        let mut section = tonal_section(p).p(px(18.)).gap(px(12.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(text(type_scale::GROUP, p.text_primary, "内置联网工具"))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("已启用 {enabled_cnt}/{total_cnt}"),
                )),
        );

        if has_search {
            let pid = plugin_id.to_string();
            section = section.child(hairline_h(p)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(text(type_scale::BODY, p.text_primary, "联网搜索"))
                                    .child(mono(p.text_tertiary(), WEBSEARCH_PRIMARY_ID, cx)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "查询实时网页与最新资料，按下方搜索引擎顺序自动切换",
                            )),
                    )
                    .child(
                        Switch::new("ws-toggle-web-search")
                            .cursor_pointer()
                            .checked(search_enabled)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    edit_matrix_row(live, &pid, WEBSEARCH_PRIMARY_ID, |r| {
                                        r.assignment.enabled = *checked
                                    });
                                }
                                cx.notify();
                            })),
                    ),
            );
        }

        if has_fetch {
            let pid = plugin_id.to_string();
            section = section.child(hairline_h(p)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(text(type_scale::BODY, p.text_primary, "网页抓取"))
                                    .child(mono(p.text_tertiary(), WEBSEARCH_FETCH_ID, cx)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "读取指定网页的正文内容（需启用 AnySearch、Tavily 或 Exa）",
                            )),
                    )
                    .child(
                        Switch::new("ws-toggle-fetch")
                            .cursor_pointer()
                            .checked(fetch_enabled)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    edit_matrix_row(live, &pid, WEBSEARCH_FETCH_ID, |r| {
                                        r.assignment.enabled = *checked
                                    });
                                }
                                cx.notify();
                            })),
                    ),
            );
        }

        section
    }

    /// WebSearch engine configuration persisted via plugin settings (`Command::SaveMcpSearchSources`).
    fn mcp_search_sources_section(
        &self,
        live: &LiveMatrix,
        plugin_id: &str,
        fetch_enabled: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hide_accounts = self.hide_accounts();
        let sources = effective_search_sources(live);
        let enabled_count = sources.iter().filter(|s| s.enabled).count();
        let extract_count = sources
            .iter()
            .filter(|s| s.enabled && s.supports_extract())
            .count();

        let tx_add_src = live.tx.clone();
        let pid_add = plugin_id.to_string();
        let existing_add = sources.clone();

        let mut section = tonal_section(p).p(px(18.)).gap(px(12.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(text(
                    type_scale::GROUP,
                    p.text_primary,
                    format!("搜索引擎与密钥（{} 个）", sources.len()),
                ))
                .child(
                    Button::new("mcp-search-add-src")
                        .label("添加引擎")
                        .icon(IconName::Plus)
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_search_source_sheet(
                                window,
                                cx,
                                tx_add_src.clone(),
                                pid_add.clone(),
                                existing_add.clone(),
                                None,
                                None,
                            );
                        }),
                ),
        );

        if enabled_count == 0 {
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(p, Status::Warn))
                    .child(text(
                        type_scale::SUB,
                        p.warn,
                        "还没有启用任何搜索引擎，可在下方一键启用 AnySearch、Tavily、Exa、Brave 或自建 SearXNG。",
                    )),
            );
        } else if fetch_enabled && extract_count == 0 {
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(p, Status::Warn))
                    .child(text(
                        type_scale::SUB,
                        p.warn,
                        "网页抓取需要启用 AnySearch、Tavily 或 Exa 中的任意一个引擎。",
                    )),
            );
        }

        for (idx, src) in sources.iter().enumerate() {
            let src_key = src.id.clone();
            let pid_toggle = plugin_id.to_string();
            let mut toggled_on = sources.clone();
            toggled_on[idx].enabled = true;
            let mut toggled_off = sources.clone();
            toggled_off[idx].enabled = false;

            let tx_edit = live.tx.clone();
            let pid_edit = plugin_id.to_string();
            let existing_edit = sources.clone();

            let pid_del = plugin_id.to_string();
            let mut after_del = sources.clone();
            after_del.remove(idx);

            let mut row_actions = div().flex_none().flex().items_center().gap(px(6.));
            if idx > 0 {
                let pid_up = plugin_id.to_string();
                let mut moved = sources.clone();
                moved.swap(idx - 1, idx);
                row_actions = row_actions.child(
                    Button::new(SharedString::from(format!("src-up-{src_key}")))
                        .label("优先")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                send_save_search_sources(live, &pid_up, moved.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            row_actions = row_actions
                .child(
                    Switch::new(SharedString::from(format!("src-en-{src_key}")))
                        .cursor_pointer()
                        .checked(src.enabled)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(live) = &mut this.live {
                                send_save_search_sources(
                                    live,
                                    &pid_toggle,
                                    if *checked {
                                        toggled_on.clone()
                                    } else {
                                        toggled_off.clone()
                                    },
                                );
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("src-edit-{src_key}")))
                        .label("编辑")
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_search_source_sheet(
                                window,
                                cx,
                                tx_edit.clone(),
                                pid_edit.clone(),
                                existing_edit.clone(),
                                Some(idx),
                                None,
                            );
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("src-del-{src_key}")))
                        .label("移除")
                        .danger()
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                send_save_search_sources(live, &pid_del, after_del.clone());
                            }
                            cx.notify();
                        })),
                );

            let display_name = search_kind_spec(&src.kind)
                .map(|s| s.display_name)
                .unwrap_or(src.kind.as_str());
            let subtitle = if src.supports_extract() {
                format!("{display_name} · 支持网页抓取 · {}", src.base_url)
            } else {
                format!("{display_name} · {}", src.base_url)
            };

            let mut src_block = div().flex().flex_col().gap(px(8.)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                text(type_scale::BODY, p.text_primary, src.id.clone())
                                    .font_weight(weight(500)),
                            )
                            .child(
                                text(type_scale::SUB, p.text_secondary, subtitle)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                    )
                    .child(row_actions),
            );

            if let Some(pool_name) = src.required_or_effective_pool() {
                let keys = live
                    .keypools
                    .iter()
                    .find(|kp| kp.plugin == plugin_id && kp.pool == pool_name)
                    .map(|kp| kp.keys.as_slice())
                    .unwrap_or(&[]);
                let tx_add_k = live.tx.clone();
                let pl_k = plugin_id.to_string();
                let po_k = pool_name.to_string();
                let title_k = format!("添加搜索引擎密钥 · {}", src.id);

                src_block = src_block.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(text(
                            type_scale::SUB,
                            if keys.is_empty() && !src.allows_anonymous() {
                                p.warn
                            } else {
                                p.text_secondary
                            },
                            if keys.is_empty() {
                                if src.allows_anonymous() {
                                    "当前可免密钥使用，绑定 API 密钥可提升额度".to_string()
                                } else {
                                    "尚未填写 API 密钥".to_string()
                                }
                            } else {
                                format!("已配置 {} 把 API 密钥", keys.len())
                            },
                        ))
                        .child(
                            Button::new(SharedString::from(format!("src-add-key-{src_key}")))
                                .label("添加密钥")
                                .outline()
                                .compact()
                                .on_click(move |_, window, cx| {
                                    open_add_key_sheet(
                                        window,
                                        cx,
                                        tx_add_k.clone(),
                                        pl_k.clone(),
                                        po_k.clone(),
                                        title_k.clone(),
                                    );
                                }),
                        ),
                );

                for k in keys {
                    let st = match k.health.as_str() {
                        "healthy" => Status::Ok,
                        "cooldown" | "half_open" => Status::Warn,
                        _ => Status::Error,
                    };
                    let tx_ek = live.tx.clone();
                    let pl_e = plugin_id.to_string();
                    let po_e = pool_name.to_string();
                    let key_clone = k.clone();
                    let pl_r = plugin_id.to_string();
                    let po_r = pool_name.to_string();
                    let kid = k.id;
                    src_block =
                        src_block.child(
                            div()
                                .pl(px(12.))
                                .py(px(4.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(dot(p, st))
                                        .child(text(
                                            type_scale::SUB,
                                            p.text_primary,
                                            mask_account(&k.label, hide_accounts),
                                        ))
                                        .child(mono(p.text_secondary, k.masked.clone(), cx)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(6.))
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "src-key-edit-{src_key}-{kid}"
                                            )))
                                            .label("修改")
                                            .outline()
                                            .compact()
                                            .on_click(move |_, window, cx| {
                                                open_edit_key_sheet(
                                                    window,
                                                    cx,
                                                    tx_ek.clone(),
                                                    pl_e.clone(),
                                                    po_e.clone(),
                                                    key_clone.clone(),
                                                );
                                            }),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "src-key-del-{src_key}-{kid}"
                                            )))
                                            .label("删除")
                                            .danger()
                                            .ghost()
                                            .compact()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(live) = &mut this.live {
                                                    let _ = live.tx.send(Command::RemovePoolKey {
                                                        plugin: pl_r.clone(),
                                                        pool: po_r.clone(),
                                                        key_id: kid,
                                                    });
                                                }
                                                cx.notify();
                                            })),
                                        ),
                                ),
                        );
                }
            } else {
                src_block =
                    src_block.child(text(type_scale::SUB, p.text_tertiary(), "免密钥匿名访问"));
            }

            section = section.child(hairline_h(p)).child(src_block);
        }

        // Quick-add remaining built-in search engines (reuses authoritative SEARCH_KIND_SPECS)
        let missing_builtins: Vec<_> = SEARCH_KIND_SPECS
            .iter()
            .filter(|spec| {
                !sources.iter().any(|s| {
                    s.kind.eq_ignore_ascii_case(spec.kind) || s.id.eq_ignore_ascii_case(spec.kind)
                })
            })
            .copied()
            .collect();

        if !missing_builtins.is_empty() {
            let mut catalog_box = div().flex().flex_col().gap(px(8.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "更多内置搜索引擎",
            ));
            for spec in missing_builtins {
                let kind = spec.kind;
                let display = if kind == "searxng" {
                    "SearXNG（自建）"
                } else {
                    spec.display_name
                };
                let supports_extract = spec.supports_extract;
                let allows_anon = spec.allows_anonymous;
                let existing_key_count = live
                    .keypools
                    .iter()
                    .find(|kp| kp.plugin == plugin_id && kp.pool == kind)
                    .map_or(0, |kp| kp.keys.len());
                let mut row_btns = div().flex_none().flex().items_center().gap(px(6.));
                if kind == "searxng" {
                    let tx_s = live.tx.clone();
                    let pid_s = plugin_id.to_string();
                    let existing_s = sources.clone();
                    row_btns = row_btns.child(
                        Button::new("builtin-src-add-searxng")
                            .label("填写地址")
                            .outline()
                            .compact()
                            .on_click(move |_, window, cx| {
                                open_search_source_sheet(
                                    window,
                                    cx,
                                    tx_s.clone(),
                                    pid_s.clone(),
                                    existing_s.clone(),
                                    None,
                                    Some("searxng"),
                                );
                            }),
                    );
                } else {
                    let new_id = next_unique_search_source_id(&sources, kind);
                    let mut with_new = sources.clone();
                    with_new.push(SearchSourceDraft {
                        id: new_id.clone(),
                        kind: kind.to_string(),
                        base_url: default_search_base_url(kind).to_string(),
                        pool: Some(new_id.clone()),
                        enabled: true,
                    });
                    let pid_add_only = plugin_id.to_string();
                    let sources_add_only = with_new.clone();
                    let tx_key = live.tx.clone();
                    let pid_key = plugin_id.to_string();
                    let pool_key = new_id;
                    let sources_with_key = with_new;
                    let key_title = format!("绑定搜索引擎密钥 · {display}");

                    if allows_anon || existing_key_count > 0 {
                        row_btns = row_btns.child(
                            Button::new(SharedString::from(format!("builtin-src-enable-{kind}")))
                                .label("一键启用")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        send_save_search_sources(
                                            live,
                                            &pid_add_only,
                                            sources_add_only.clone(),
                                        );
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    row_btns = row_btns.child(
                        Button::new(SharedString::from(format!("builtin-src-key-{kind}")))
                            .label(if existing_key_count > 0 {
                                "添加密钥"
                            } else {
                                "启用并填密钥"
                            })
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(live) = &mut this.live {
                                    send_save_search_sources(
                                        live,
                                        &pid_key,
                                        sources_with_key.clone(),
                                    );
                                }
                                open_add_key_sheet(
                                    window,
                                    cx,
                                    tx_key.clone(),
                                    pid_key.clone(),
                                    pool_key.clone(),
                                    key_title.clone(),
                                );
                                cx.notify();
                            })),
                    );
                }

                let mut note_parts = Vec::new();
                if supports_extract {
                    note_parts.push("支持网页抓取".to_string());
                }
                if allows_anon {
                    note_parts.push("免密钥可用".to_string());
                }
                if existing_key_count > 0 {
                    note_parts.push(format!("已有 {existing_key_count} 把密钥"));
                }

                catalog_box = catalog_box.child(
                    div()
                        .py(px(6.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(
                                    text(type_scale::BODY, p.text_primary, display)
                                        .font_weight(weight(500)),
                                )
                                .when(!note_parts.is_empty(), |d| {
                                    d.child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        note_parts.join(" · "),
                                    ))
                                }),
                        )
                        .child(row_btns),
                );
            }
            section = section.child(hairline_h(p)).child(catalog_box);
        }

        section
    }

    /// Clean generic view for third-party community capability plugins (`zenpie-decl 1.1`).
    fn live_third_party_capability(
        &self,
        live: &LiveMatrix,
        plugin: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let title = self
            .capabilities
            .iter()
            .find(|c| c.plugin_id == plugin)
            .map(|c| c.label.clone())
            .unwrap_or_else(|| plugin.to_string());

        let describe = live.plugin_ui_cache.get(plugin);
        let status_view = live
            .plugin_status_views
            .get(plugin)
            .or_else(|| describe.and_then(|d| d.status.as_ref()));
        let loading = live.plugin_ui_loading.contains(plugin);
        let err = live.plugin_ui_errors.get(plugin);

        let pid_refresh = plugin.to_string();
        let mut body = scroll_column("third-party-cap-scroll").gap(px(16.));

        if loading {
            body = body.child(tonal_section(p).p(px(20.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "正在加载扩展界面…",
            )));
        } else if let Some(err_msg) = err {
            body = body.child(
                tonal_section(p)
                    .p(px(20.))
                    .gap(px(8.))
                    .child(text(type_scale::GROUP, p.error, "无法加载扩展信息"))
                    .child(text(type_scale::SUB, p.text_secondary, err_msg.clone())),
            );
        } else if let Some(view) = status_view {
            let overall = match view.tone {
                StatusTone::Ok => Status::Ok,
                StatusTone::Warn => Status::Warn,
                StatusTone::Error => Status::Error,
                _ => Status::Idle,
            };
            let mut card = tonal_section(p).p(px(20.)).gap(px(12.));
            if let Some(summary) = view.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(dot(p, overall))
                        .child(
                            text(type_scale::BODY, p.text_primary, summary.to_string())
                                .font_weight(weight(600)),
                        ),
                );
            }
            for (idx, item) in view.items.iter().enumerate() {
                let st = match item.tone {
                    StatusTone::Ok => Status::Ok,
                    StatusTone::Warn => Status::Warn,
                    StatusTone::Error => Status::Error,
                    _ => Status::Idle,
                };
                let show_dot = !matches!(item.tone, StatusTone::Neutral | StatusTone::Unknown);
                let val_text = mask_account(&item.value, self.hide_accounts);
                let val_color = if show_dot {
                    status_color(p, st)
                } else {
                    p.text_primary
                };
                if idx > 0 || view.summary.is_some() {
                    card = card.child(hairline_h(p));
                }
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(text(type_scale::SUB, p.text_secondary, item.label.clone()))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when(show_dot, |d| d.child(dot(p, st)))
                                .child(if item.mono {
                                    mono(val_color, val_text, cx)
                                } else {
                                    text(type_scale::BODY, val_color, val_text)
                                }),
                        ),
                );
            }
            for notice in &view.notices {
                if !notice.trim().is_empty() {
                    card = card.child(text(type_scale::SUB, p.warn, notice.clone()));
                }
            }
            body = body.child(card);
        } else {
            body = body.child(empty_state_card(
                p,
                IconName::Frame,
                "暂无扩展内容",
                "点击右上角刷新以读取该扩展的最新状态。",
                None,
            ));
        }

        let mut all_actions: Vec<ActionSpec> = Vec::new();
        if let Some(desc) = describe {
            all_actions.extend(desc.actions.iter().cloned());
            if let Some(schema) = &desc.config_schema {
                for act in &schema.actions {
                    if !all_actions.iter().any(|a| a.id == act.id) {
                        all_actions.push(act.clone());
                    }
                }
            }
        }

        if !all_actions.is_empty() {
            let mut action_row = div().flex().flex_wrap().gap(px(8.));
            for act in all_actions {
                let pid_act = plugin.to_string();
                let act_clone = act.clone();
                let label = if act.label.trim().is_empty() {
                    act.id.clone()
                } else {
                    act.label.clone()
                };
                let btn = Button::new(SharedString::from(format!("cap-act-{plugin}-{}", act.id)))
                    .label(label)
                    .compact();
                let styled = match act.style {
                    ActionStyle::Primary => btn.primary(),
                    ActionStyle::Danger => btn.danger().outline(),
                    ActionStyle::Default | ActionStyle::Unknown | _ => btn.outline(),
                };
                action_row =
                    action_row.child(styled.on_click(cx.listener(move |this, _, window, cx| {
                        if act_clone.confirm.is_some() || !act_clone.inputs.is_empty() {
                            let pending = build_third_party_pending_action(
                                pid_act.clone(),
                                act_clone.clone(),
                                window,
                                cx,
                            );
                            *this.third_party_action.borrow_mut() = Some(pending);
                        } else {
                            *this.third_party_action.borrow_mut() = None;
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::InvokePluginAction {
                                    plugin_id: pid_act.clone(),
                                    action_id: act_clone.id.clone(),
                                    payload: serde_json::json!({}),
                                });
                            }
                        }
                        cx.notify();
                    })));
            }

            let mut actions_box = tonal_section(p)
                .p(px(18.))
                .gap(px(10.))
                .child(text(type_scale::GROUP, p.text_primary, "可用操作"))
                .child(action_row);

            if let Some(pending) = self
                .third_party_action
                .borrow()
                .as_ref()
                .filter(|pa| pa.plugin_id == plugin)
            {
                let confirm_msg = pending
                    .action
                    .confirm
                    .clone()
                    .unwrap_or_else(|| format!("确认执行「{}」？", pending.action.label));
                let mut confirm_panel = div()
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(c(p.surface_container_high()))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(text(type_scale::BODY, p.text_primary, confirm_msg));

                for field in &pending.action.inputs {
                    let flabel = if field.label.trim().is_empty() {
                        field.key.clone()
                    } else {
                        field.label.clone()
                    };
                    if let Some(ent) = pending.text_inputs.get(&field.key) {
                        confirm_panel = confirm_panel.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(text(type_scale::SUB, p.text_secondary, flabel))
                                .child(Input::new(ent)),
                        );
                    } else if let Some(&checked) = pending.bool_inputs.get(&field.key) {
                        let k = field.key.clone();
                        confirm_panel = confirm_panel.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(text(type_scale::SUB, p.text_secondary, flabel))
                                .child(
                                    Switch::new(SharedString::from(format!(
                                        "cap-act-bool-{plugin}-{k}"
                                    )))
                                    .checked(checked)
                                    .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                        if let Some(pa) =
                                            this.third_party_action.borrow_mut().as_mut()
                                        {
                                            pa.bool_inputs.insert(k.clone(), *v);
                                        }
                                        cx.notify();
                                    })),
                                ),
                        );
                    } else if let (FieldKind::Select { options }, Some(cur_val)) =
                        (&field.kind, pending.select_inputs.get(&field.key))
                    {
                        let hover_bg = state_layer_hover(p, false);
                        let mut pills = div().flex().flex_wrap().gap(px(6.));
                        for opt in options {
                            let active = cur_val == &opt.value;
                            let k = field.key.clone();
                            let val = opt.value.clone();
                            let opt_label = if opt.label.trim().is_empty() {
                                opt.value.clone()
                            } else {
                                opt.label.clone()
                            };
                            pills = pills.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "cap-act-sel-{plugin}-{}-{}",
                                        field.key, opt.value
                                    )))
                                    .h(px(28.))
                                    .px(px(10.))
                                    .rounded_full()
                                    .cursor_pointer()
                                    .bg(if active {
                                        c(p.primary_container())
                                    } else {
                                        c(p.surface_container_high())
                                    })
                                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                                    .flex()
                                    .items_center()
                                    .child(
                                        text(
                                            type_scale::SUB,
                                            if active {
                                                p.on_primary_container()
                                            } else {
                                                p.text_primary
                                            },
                                            opt_label,
                                        )
                                        .font_weight(weight(if active { 600 } else { 400 })),
                                    )
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        if let Some(pa) =
                                            this.third_party_action.borrow_mut().as_mut()
                                        {
                                            pa.select_inputs.insert(k.clone(), val.clone());
                                        }
                                        cx.notify();
                                    })),
                            );
                        }
                        confirm_panel = confirm_panel.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(text(type_scale::SUB, p.text_secondary, flabel))
                                .child(pills),
                        );
                    }
                }

                confirm_panel = confirm_panel.child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            Button::new("cap-act-cancel")
                                .label("取消")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    *this.third_party_action.borrow_mut() = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("cap-act-confirm")
                                .label("确认执行")
                                .primary()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let Some(pa) = this.third_party_action.borrow_mut().take()
                                    else {
                                        return;
                                    };
                                    let mut map = serde_json::Map::new();
                                    for (k, ent) in &pa.text_inputs {
                                        map.insert(
                                            k.clone(),
                                            serde_json::Value::String(
                                                ent.read(cx).value().trim().to_string(),
                                            ),
                                        );
                                    }
                                    for (k, &b) in &pa.bool_inputs {
                                        map.insert(k.clone(), serde_json::Value::Bool(b));
                                    }
                                    for (k, s) in &pa.select_inputs {
                                        map.insert(k.clone(), serde_json::Value::String(s.clone()));
                                    }
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::InvokePluginAction {
                                            plugin_id: pa.plugin_id,
                                            action_id: pa.action.id,
                                            payload: serde_json::Value::Object(map),
                                        });
                                    }
                                    cx.notify();
                                })),
                        ),
                );
                actions_box = actions_box.child(confirm_panel);
            }

            body = body.child(section_divider(p)).child(actions_box);
        }

        self.padded()
            .gap(px(16.))
            .child(super::components::page_header_bar(
                p,
                title,
                None,
                Some(
                    Button::new("cap-refresh")
                        .label("刷新")
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::LoadPluginUi(pid_refresh.clone()));
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            ))
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use zenpie_decl::Assignment;

    use super::*;

    fn test_live_matrix() -> (LiveMatrix, tokio::sync::mpsc::UnboundedReceiver<Command>) {
        LiveMatrix::new_for_test()
    }

    #[core::prelude::v1::test]
    fn edit_websearch_group_drafts_both_plugin_search_and_fetch_rows() {
        let (mut live, _rx) = test_live_matrix();
        live.rows = vec![
            row(WEBSEARCH_PRIMARY_ID, false, LoadMode::Static),
            row(WEBSEARCH_FETCH_ID, false, LoadMode::Static),
        ];

        edit_websearch_group(&mut live, "mcp-hub", |r| {
            r.assignment.enabled = true;
        });
        assert!(
            live.drafts
                .get(&("mcp-hub".into(), WEBSEARCH_PRIMARY_ID.into()))
                .is_some_and(|r| r.assignment.enabled)
        );
        assert!(
            live.drafts
                .get(&("mcp-hub".into(), WEBSEARCH_FETCH_ID.into()))
                .is_some_and(|r| r.assignment.enabled)
        );
    }

    #[core::prelude::v1::test]
    fn effective_search_sources_honors_empty_list_after_deleting_last_source() {
        let (mut live, mut rx) = test_live_matrix();
        live.mcp_settings = serde_json::json!({
            "search": { "sources": [{ "id": "anysearch", "kind": "anysearch", "enabled": true }] }
        });

        assert_eq!(effective_search_sources(&live).len(), 1);

        // Removing the last source optimistically clears plugin settings and dispatches SaveMcpSearchSources.
        send_save_search_sources(&mut live, "mcp-hub", vec![]);
        assert!(effective_search_sources(&live).is_empty());
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::SaveMcpSearchSources { plugin_id, sources })
                if plugin_id == "mcp-hub" && sources.is_empty()
        ));
    }

    fn row(id: &str, enabled: bool, load_mode: LoadMode) -> MatrixRow {
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: id.into(),
                label: id.into(),
                enabled,
                targets: Targets::Global,
                load_mode,
            },
        }
    }

    #[core::prelude::v1::test]
    fn websearch_and_fetch_collapse_into_one_visible_mcp_entry() {
        let r1 = row("context7", true, LoadMode::Static);
        let r2 = row("web_search", true, LoadMode::Dynamic);
        let r3 = row("fetch", false, LoadMode::Dynamic);
        let refs = vec![&r1, &r2, &r3];
        assert_eq!(visible_matrix_entry_count(Some(Capability::Mcp), &refs), 2);
        assert_eq!(
            visible_matrix_entry_count(Some(Capability::Skills), &refs),
            3
        );
    }

    #[core::prelude::v1::test]
    fn websearch_group_summary_uses_everyday_chinese_load_modes() {
        let s_off = row("web_search", false, LoadMode::Static).assignment;
        let f_off = row("fetch", false, LoadMode::Static).assignment;
        assert_eq!(
            websearch_group_summary(Some(&s_off), Some(&f_off), &[]),
            "已停用"
        );

        let s_on = row("web_search", true, LoadMode::Dynamic).assignment;
        let f_on = row("fetch", true, LoadMode::Dynamic).assignment;
        let sources = vec![SearchSourceDraft {
            id: "anysearch".into(),
            kind: "anysearch".into(),
            base_url: "https://api.anysearch.com".into(),
            pool: Some("anysearch".into()),
            enabled: true,
        }];
        assert_eq!(
            websearch_group_summary(Some(&s_on), Some(&f_on), &sources),
            "搜索与抓取 · anysearch · 按需加载"
        );
        assert_eq!(
            websearch_group_summary(Some(&s_on), Some(&f_off), &[]),
            "仅联网搜索 · 待配置引擎 · 混合加载"
        );
    }

    #[core::prelude::v1::test]
    fn skill_metadata_distinguishes_remote_git_and_local_protected_paths() {
        let lock = serde_json::json!({
            "schema_version": 1,
            "skills": {
                "codebase-maintenance": {
                    "plugin": "skills-hub",
                    "path": "codebase-maintenance",
                    "repository": "https://github.com/example/skills",
                    "commit_sha": "abcdef123456",
                    "from_skills_sh": true,
                    "summary": "Clean dead code"
                }
            }
        });
        let settings = serde_json::json!({
            "skills-hub": {
                "default": {
                    "skills": [
                        {
                            "id": "my-skill",
                            "origin": "local",
                            "path": "local/my-skill",
                            "summary": "Personal workflow"
                        }
                    ]
                }
            }
        });
        let parsed = parse_skills_metadata_from_json(Some(&lock), Some(&settings), "skills-hub");
        let remote = parsed.get("codebase-maintenance").expect("remote skill");
        assert!(remote.is_remote());
        assert_eq!(remote.display_path, "codebase-maintenance");

        let local = parsed.get("my-skill").expect("local skill");
        assert!(!local.is_remote());
        assert_eq!(local.display_path, "skills/local/my-skill");
    }
}
