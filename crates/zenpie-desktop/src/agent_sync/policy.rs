use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

const AGENT_POLICIES_FILE: &str = "agent-sync-policies.json";
const SKILL_MANIFEST_FILE: &str = ".zenpie-managed.json";

fn default_true() -> bool {
    true
}

pub(super) fn schema_v1() -> u32 {
    1
}

/// 单个 Agent 的接管模式（不接管 / 合并接管 / 完全接管）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentOwnershipMode {
    /// 不接管：不主动修改该 Agent 的任何配置；如之前同步过，可点击「预览解绑 Diff」干净移除 ZenPie 条目。
    Private,
    /// 合并接管（默认）：保留该 Agent 既有的私有 `AGENTS.md` / `MCP` / `Skills`，仅合并写入 ZenPie 受管条目与区块。
    #[default]
    Merge,
    /// 完全接管：由 ZenPie 接管已勾选维度的全部配置（替换私有规则正文、用 ZenPie 聚合入口覆盖私有 MCP 列表、清理非 ZenPie 技能；落盘前强制展示完整 Diff 并自动创建还原快照）。
    FullTakeover,
}

impl AgentOwnershipMode {
    /// 传给官方 `agent-*` 插件 `plan-sync` 的协议模式字符串。
    pub fn as_plan_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Merge => "merge",
            Self::FullTakeover => "full_takeover",
        }
    }

    /// 界面可读中文短标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::Private => "不接管",
            Self::Merge => "合并接管",
            Self::FullTakeover => "完全接管",
        }
    }
}

/// 单个 Agent 的持久化接管与分维度同步策略（`<config-dir>/agent-sync-policies.json`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSyncPolicy {
    /// 接管模式（默认 `Merge`）。
    #[serde(default)]
    pub mode: AgentOwnershipMode,
    /// 是否同步模型与路由入口（默认 `true`）。
    #[serde(default = "default_true")]
    pub sync_models: bool,
    /// 是否同步 MCP 聚合网关接入（默认 `true`）。
    #[serde(default = "default_true")]
    pub sync_mcp: bool,
    /// 是否同步静态 Skills（默认 `true`）。
    #[serde(default = "default_true")]
    pub sync_skills: bool,
    /// 是否同步全局 `AGENTS.md` 指令规则（默认 `true`）。
    #[serde(default = "default_true")]
    pub sync_rules: bool,
    /// 该 Agent 独立指定的默认模型（`None` 跟随网关 `router-core` 的 `default_route`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// 该 Agent 独立指定的备用模型（主模型限流或不可用时的首选回退模型）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_model: Option<String>,
    /// 该 Agent 独立指定的默认思考强度（`None` 跟随网关 `model_policy` 或模型默认）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

impl Default for AgentSyncPolicy {
    fn default() -> Self {
        Self {
            mode: AgentOwnershipMode::Merge,
            sync_models: true,
            sync_mcp: true,
            sync_skills: true,
            sync_rules: true,
            default_model: None,
            backup_model: None,
            reasoning_effort: None,
        }
    }
}

impl AgentSyncPolicy {
    /// 首次探测到尚未配置的本机 Agent 时采用的默认策略（`Private` / 不接管，遵守 `PRODUCT.md:24` 与 `DESIGN.md` Convention #9）。
    pub fn default_private() -> Self {
        Self {
            mode: AgentOwnershipMode::Private,
            ..Self::default()
        }
    }
}

/// 传给官方 `agent-*` 插件 `plan-sync` 的富模型元数据（`gateway.model_details`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentModelDetail {
    /// 路由模型 ID（如 `"claude-sonnet-4"` 或 `"copilot/claude-sonnet-4"`）。
    pub id: String,
    /// 带供应商来源标签的展示名（如 `"claude-sonnet-4 (Anthropic)"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// 主承接供应商 ID（如 `"anthropic"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// 供应商展示标签（多候选故障转移时形如 `"Anthropic → Copilot"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_label: Option<String>,
    /// 已应用 `effective_context_cap` 裁剪后的上下文窗口上限（绝不放大更小的模型）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// 单次最大输出 Token 上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// 该模型真实支持的思考强度档位列表（非推理模型为空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AgentSyncPoliciesFile {
    #[serde(default = "schema_v1")]
    schema_version: u32,
    #[serde(default)]
    policies: BTreeMap<String, AgentSyncPolicy>,
}

impl Default for AgentSyncPoliciesFile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            policies: BTreeMap::new(),
        }
    }
}

/// 读取 `<config-dir>/agent-sync-policies.json`（文件损坏时自动隔离备份并回退默认）。
pub fn load_agent_sync_policies(config_dir: &Path) -> BTreeMap<String, AgentSyncPolicy> {
    let path = config_dir.join(AGENT_POLICIES_FILE);
    let (file, _): (AgentSyncPoliciesFile, _) = zenpie_x::load_json_or_quarantine(&path);
    file.policies
}

/// 原子更新单个 Agent 的同步策略并返回全部策略表。
pub fn save_agent_sync_policy(
    config_dir: &Path,
    plugin_id: &str,
    policy: AgentSyncPolicy,
) -> Result<BTreeMap<String, AgentSyncPolicy>, String> {
    let path = config_dir.join(AGENT_POLICIES_FILE);
    let mut policies = load_agent_sync_policies(config_dir);
    policies.insert(plugin_id.to_string(), policy);
    let file = AgentSyncPoliciesFile {
        schema_version: 1,
        policies: policies.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&file)
        .map_err(|e| format!("序列化 {AGENT_POLICIES_FILE} 失败：{e}"))?;
    zenpie_x::atomic_write(&path, &bytes)
        .map_err(|e| format!("保存 {AGENT_POLICIES_FILE} 失败：{e}"))?;
    Ok(policies)
}

/// 探测单个本机 Agent 现有的私有与受管配置（纯只读，供 GUI 展示与全权接管预览）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentPrivateState {
    /// 目标全局规则文件是否存在。
    pub has_rules_file: bool,
    /// 规则文件中是否包含 ZenPie 受管区块之外的手写/私有正文。
    pub has_private_rules: bool,
    /// 规则文件中是否已写入本插件的 `<!-- zenpie:begin -->` 受管区块。
    pub has_managed_rules: bool,
    /// 在原生配置文件中检出的非 ZenPie 私有 MCP 服务名称列表。
    pub private_mcp_names: Vec<String>,
    /// 技能目录中非 ZenPie 管理的私有 Skill 目录名列表。
    pub private_skill_names: Vec<String>,
    /// 技能目录中由当前插件托管的 ZenPie Skill 目录名列表。
    pub managed_skill_names: Vec<String>,
    /// 全局技能根目录虚拟路径（如 `~/.config/opencode/skills`）。
    pub skills_dir: Option<String>,
}

impl AgentPrivateState {
    /// 是否检测到任何私有配置（手写规则、私有 MCP 或私有 Skills）。
    pub fn has_any_private(&self) -> bool {
        self.has_private_rules
            || !self.private_mcp_names.is_empty()
            || !self.private_skill_names.is_empty()
    }
}

pub(super) fn default_os_config_dir(home: &Path) -> PathBuf {
    if cfg!(windows) {
        if let Some(a) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(a);
        }
        return home.join("AppData/Roaming");
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map_or_else(|| home.join(".config"), PathBuf::from)
}

fn resolve_global_virtual_path(virt: &str, home: &Path, os_config_dir: &Path) -> Option<PathBuf> {
    let (base, rest) = if let Some(r) = virt.strip_prefix("~/") {
        (home, r)
    } else if let Some(r) = virt.strip_prefix("$HOME/") {
        (home, r)
    } else {
        let r = virt.strip_prefix("$CONFIG_DIR/")?;
        (os_config_dir, r)
    };
    if rest.contains('\\')
        || rest
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    Some(base.join(rest))
}

fn parse_manifest_agent_paths(plugins_dir: &Path, plugin_id: &str) -> Vec<String> {
    let manifest_path = plugins_dir.join(plugin_id).join("plugin.toml");
    let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
        return Vec::new();
    };
    let mut inside = false;
    let mut paths = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with("agent_paths") {
            inside = true;
        }
        if inside {
            for seg in t.split('"').skip(1).step_by(2) {
                if !seg.is_empty() {
                    paths.push(seg.to_string());
                }
            }
            if t.ends_with(']') {
                break;
            }
        }
    }
    paths
}

pub(super) fn strip_jsonc_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == '/' && chars.peek() == Some(&'/') {
            chars.next();
            for next in chars.by_ref() {
                if next == '\n' {
                    out.push('\n');
                    break;
                }
            }
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(next) = chars.next() {
                if next == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn inspect_rules_text(doc: &str, plugin_id: &str) -> (bool, bool) {
    let owner_marker = format!("<!-- zenpie:begin owner=\"{plugin_id}\"");
    let mut has_managed = false;
    let mut in_managed_block = false;
    let mut outside = String::new();
    for line in doc.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("<!-- zenpie:begin") {
            if trimmed.starts_with(&owner_marker) {
                has_managed = true;
            }
            in_managed_block = true;
            continue;
        }
        if trimmed == "<!-- zenpie:end -->" {
            in_managed_block = false;
            continue;
        }
        if !in_managed_block {
            outside.push_str(line);
            outside.push('\n');
        }
    }
    let has_private = !outside.trim().is_empty();
    (has_private, has_managed)
}

fn inspect_private_mcp_from_jsonc(raw: &str, out: &mut BTreeSet<String>) {
    let clean = strip_jsonc_comments(raw);
    let Ok(val) = serde_json::from_str::<Value>(&clean) else {
        return;
    };
    let maps = [
        val.get("mcp")
            .and_then(|m| m.get("servers"))
            .and_then(Value::as_object),
        val.get("mcpServers").and_then(Value::as_object),
        val.get("context_servers").and_then(Value::as_object),
    ];
    for map in maps.into_iter().flatten() {
        for key in map.keys() {
            if !key.eq_ignore_ascii_case("zenpie") {
                out.insert(key.clone());
            }
        }
    }
}

fn inspect_private_mcp_from_toml(raw: &str, out: &mut BTreeSet<String>) {
    for line in raw.lines() {
        let t = line.trim();
        if let Some(rest) = t
            .strip_prefix("[mcp_servers.")
            .and_then(|s| s.strip_suffix(']'))
        {
            let name = rest
                .split('.')
                .next()
                .unwrap_or_default()
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            if !name.is_empty() && !name.eq_ignore_ascii_case("zenpie") {
                out.insert(name.to_string());
            }
        }
    }
}

/// 探测当前用户主目录下指定 Agent 的私有配置状态（规则、MCP、Skills）。
pub fn inspect_agent_private_state(plugins_dir: &Path, plugin_id: &str) -> AgentPrivateState {
    let Some(home) = zenpie_x::dirs::home_dir() else {
        return AgentPrivateState::default();
    };
    let os_config = default_os_config_dir(&home);
    inspect_agent_private_state_in_dirs(plugins_dir, plugin_id, &home, &os_config)
}

/// 在指定沙箱 `home` / `os_config_dir` 中只读探测 Agent 私有与受管配置（单测与 E2E 共用）。
pub fn inspect_agent_private_state_in_dirs(
    plugins_dir: &Path,
    plugin_id: &str,
    home: &Path,
    os_config_dir: &Path,
) -> AgentPrivateState {
    let paths = parse_manifest_agent_paths(plugins_dir, plugin_id);
    let mut state = AgentPrivateState::default();
    let mut private_mcps = BTreeSet::new();

    for virt in &paths {
        if virt.starts_with("$WORKSPACE/") {
            continue;
        }
        if let Some(dir_virt) = virt.strip_suffix("/**").or_else(|| virt.strip_suffix("/*")) {
            if state.skills_dir.is_none() {
                state.skills_dir = Some(dir_virt.to_string());
            }
            if let Some(real_dir) = resolve_global_virtual_path(dir_virt, home, os_config_dir)
                && real_dir.is_dir()
                && let Ok(entries) = std::fs::read_dir(&real_dir)
            {
                for entry in entries.flatten() {
                    if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                        continue;
                    }
                    let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                        continue;
                    };
                    if name.starts_with('.') {
                        continue;
                    }
                    let manifest = entry.path().join(SKILL_MANIFEST_FILE);
                    let owned_by_plugin = std::fs::read_to_string(&manifest)
                        .ok()
                        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                        .and_then(|v| {
                            v.get("owner")
                                .and_then(Value::as_str)
                                .map(|o| o == plugin_id)
                        })
                        .unwrap_or(false);
                    if owned_by_plugin {
                        state.managed_skill_names.push(name);
                    } else if std::fs::read_dir(entry.path())
                        .ok()
                        .and_then(|mut it| it.next())
                        .is_some()
                    {
                        state.private_skill_names.push(name);
                    }
                }
            }
            continue;
        }
        if virt.ends_with(".md") || virt.ends_with(".rules") {
            if let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
                && let Ok(doc) = std::fs::read_to_string(&real)
            {
                state.has_rules_file = true;
                let (has_priv, has_managed) = inspect_rules_text(&doc, plugin_id);
                state.has_private_rules |= has_priv;
                state.has_managed_rules |= has_managed;
            }
            continue;
        }
        if (virt.ends_with(".json") || virt.ends_with(".jsonc"))
            && let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
            && let Ok(raw) = std::fs::read_to_string(&real)
        {
            inspect_private_mcp_from_jsonc(&raw, &mut private_mcps);
        } else if virt.ends_with(".toml")
            && let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
            && let Ok(raw) = std::fs::read_to_string(&real)
        {
            inspect_private_mcp_from_toml(&raw, &mut private_mcps);
        }
    }

    state.private_mcp_names = private_mcps.into_iter().collect();
    state.private_skill_names.sort();
    state.managed_skill_names.sort();
    state
}

fn collect_skill_files_recursive(virt_prefix: &str, real_dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(real_dir) else {
        return;
    };
    let mut items: Vec<_> = entries.flatten().collect();
    items.sort_by_key(|e| e.file_name());
    for entry in items {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.contains('/') || name.contains('\\') {
            continue;
        }
        let next_virt = format!("{virt_prefix}/{name}");
        if ft.is_dir() {
            collect_skill_files_recursive(&next_virt, &entry.path(), out);
        } else if ft.is_file() {
            out.push(next_virt);
        }
    }
}

/// 收集全权接管模式下待清理的非 ZenPie 私有技能文件虚拟路径（跳过符号链接，确保 Plan-Only 可预览且可回滚）。
pub fn collect_private_skill_prune_files(
    plugins_dir: &Path,
    plugin_id: &str,
    home: &Path,
    os_config_dir: &Path,
    keep_skill_names: &BTreeSet<String>,
) -> Vec<String> {
    let private_state =
        inspect_agent_private_state_in_dirs(plugins_dir, plugin_id, home, os_config_dir);
    let Some(skills_virt) = private_state.skills_dir else {
        return Vec::new();
    };
    let Some(skills_real) = resolve_global_virtual_path(&skills_virt, home, os_config_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dir_name in private_state.private_skill_names {
        if keep_skill_names.contains(&dir_name) {
            continue;
        }
        let sub_virt = format!("{}/{dir_name}", skills_virt.trim_end_matches('/'));
        collect_skill_files_recursive(&sub_virt, &skills_real.join(&dir_name), &mut out);
    }
    out.sort();
    out.dedup();
    out
}

/// 单个 Agent 插件的规则文件落点信息（从已安装 `plugin.toml` 的 `agent_paths` 解析，无需拉起 Wasm）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentRulesSupport {
    /// 全局级受管 Markdown 路径（如 `~/.claude/CLAUDE.md`、`~/.config/opencode/AGENTS.md`）。
    pub global_path: Option<String>,
    /// 项目级受管规则路径（如 `$WORKSPACE/AGENTS.md`、`$WORKSPACE/.rules`）。
    pub workspace_path: Option<String>,
}

/// 从 `<data-dir>/plugins/<plugin-id>/plugin.toml` 解析该 Agent 的规则文件目标路径。
pub fn rules_support_from_manifest(plugins_dir: &Path, plugin_id: &str) -> AgentRulesSupport {
    let paths = parse_manifest_agent_paths(plugins_dir, plugin_id);
    let mut support = AgentRulesSupport::default();
    for path in paths {
        let is_rule_file = path.ends_with(".md") || path.ends_with(".rules");
        if !is_rule_file {
            continue;
        }
        if path.starts_with("$WORKSPACE/") {
            if support.workspace_path.is_none() {
                support.workspace_path = Some(path);
            }
        } else if support.global_path.is_none() {
            support.global_path = Some(path);
        }
    }
    support
}

/// 本地 Agent 同步选项（控制是否同步全局 `AGENTS.md` 受管规则区块）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentSyncOptions {
    /// 是否包含 `~/.zenpie/config/AGENTS.md` 全局受管规则（默认 `true`）。
    pub include_rules: bool,
}

impl Default for AgentSyncOptions {
    fn default() -> Self {
        Self {
            include_rules: true,
        }
    }
}
