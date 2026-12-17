//! 外部全局技能发现、共管纳管（移动/复制）与失效链接清理原语（ADR-0023 宿主本地能力）。
//!
//! 本模块仅内置两个全局非 Agent 根目录（`~/.agents/skills` 与 `<data>/skills/local`）；
//! 各 Agent 专属技能目录由 `LocalHost` 根据已安装 `Slot::Agent` 插件清单动态注入，
//! 并提供去重合并、悬空链接识别、静态安全扫描、受管入库、快照备份迁移与悬空链接安全清理。

mod adopt;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zenpie_decl::{Assignment, LoadMode, Targets};
use zenpie_host::{Manifest, Slot};

use crate::HostError;
use crate::skills_discovery::frontmatter::parse_frontmatter_lenient;
use crate::skills_discovery::{MAX_BYTES, MAX_FILES, portable_part};
use crate::skills_library::{LOCAL_SKILLS_SUBDIR, valid_skill_id};
use crate::sync::{
    DYNAMIC_SKILLS_ROUTER_NAME, SKILL_MANIFEST, is_dir_tree_empty, prune_empty_dir_tree,
};

/// 外部技能 `SKILL.md` 预览最大字节数（8 KiB）。
const PREVIEW_MAX_BYTES: usize = 8 * 1024;
/// 纳管返回的静态安全告警最大条数。
const MAX_RETURNED_WARNINGS: usize = 64;

/// 外部技能的单个磁盘来源位置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalSkillOrigin {
    /// 来源标签（如 `"全局 ~/.agents"`、`"本机目录"` 或已安装 Agent 插件的展示名称）。
    pub source_label: String,
    /// 对应的 Agent 插件 ID；全局共享目录或本机目录为 `None`。
    pub agent_id: Option<String>,
    /// 该来源在磁盘上的实际路径（若为符号链接/联接点则为链接自身路径）。
    pub path: PathBuf,
    /// 是否为符号链接或 Windows 目录联接点（junction）。
    pub is_symlink: bool,
    /// 符号链接或联接点指向的目标路径文本（若可读取）。
    pub link_target: Option<String>,
}

/// 外部技能扫描条目的状态分类。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExternalSkillStatus {
    /// 有效且尚未纳入 ZenPie 共管的外部技能。
    Unmanaged,
    /// 悬空符号链接或失效的目录联接点。
    BrokenLink {
        /// 失效原因。
        reason: String,
    },
    /// 目录存在但缺少 `SKILL.md` 或 frontmatter 损坏。
    InvalidSkill {
        /// 无效原因。
        reason: String,
    },
}

/// 扫描发现的一条外部全局技能记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalSkill {
    /// 规范化后的技能目录标识（slug / id）。
    pub id: String,
    /// 展示名称（优先取 frontmatter `name`，否则回退到 `id`）。
    pub name: String,
    /// 简介（取 frontmatter `description`，缺省为空字符串）。
    pub description: String,
    /// 主源路径（规范化后的真实目录或首个有效来源路径）。
    pub primary_path: PathBuf,
    /// 去重合并后的来源列表（同一规范目标在多个 Agent 目录出现时合并）。
    pub origins: Vec<ExternalSkillOrigin>,
    /// 当前状态。
    pub status: ExternalSkillStatus,
    /// 目录内普通文件数量。
    pub file_count: usize,
    /// 目录内普通文件总字节数。
    pub total_bytes: u64,
    /// 受管技能库中是否已存在同名 `id`（用于 UI 冲突提示）。
    pub already_in_library: bool,
    /// `SKILL.md` 的有界预览文本（最多 8 KiB）。
    pub skill_md_preview: Option<String>,
}

/// 外部技能纳管模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdoptMode {
    /// 推荐：复制到受管目录、登记分配、快照备份原件并清理未受管原目录，使 ZenPie 成为唯一真源。
    #[default]
    MoveIntoManaged,
    /// 仅复制到受管目录并登记分配，原目录保持不动。
    CopyOnly,
}

/// 纳管目标 ID 与现有技能库冲突时的处理策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdoptConflictPolicy {
    /// 同名时拒绝纳管（默认）。
    #[default]
    Reject,
    /// 同名时自动追加 `-2`、`-3` 等后缀。
    Rename,
    /// 仅允许覆盖已有的本地技能（`origin == "local"`），严禁覆盖远程锁定技能。
    OverwriteLocal,
}

fn default_adopt_load_mode() -> LoadMode {
    LoadMode::Dynamic
}

/// 外部技能纳管请求参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptExternalSkillRequest {
    /// 待纳管外部技能的源目录路径。
    pub source_path: PathBuf,
    /// 外部技能标识（可选，缺省时从 `source_path` 目录名推导）。
    #[serde(default)]
    pub skill_id: Option<String>,
    /// 指定纳管后的目标受管 ID（可选，优先于 `skill_id`）。
    #[serde(default)]
    pub desired_id: Option<String>,
    /// `MoveIntoManaged` 模式下需要一并快照备份并清理的未受管来源路径；为空时默认迁移 `source_path`。
    #[serde(default)]
    pub origins_to_migrate: Vec<PathBuf>,
    /// 纳管模式（默认 `MoveIntoManaged`）。
    #[serde(default)]
    pub mode: AdoptMode,
    /// 冲突处理策略（默认 `Reject`）。
    #[serde(default)]
    pub conflict_policy: AdoptConflictPolicy,
    /// 目标 Agent 分配范围（复用 `zenpie_decl::Targets`）。
    #[serde(default)]
    pub targets: Targets,
    /// 加载模式（默认 `LoadMode::Dynamic`）。
    #[serde(default = "default_adopt_load_mode")]
    pub load_mode: LoadMode,
}

/// 外部技能纳管结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptExternalSkillResult {
    /// 最终登记的受管技能 ID。
    pub id: String,
    /// 受管目录相对 `<data>/skills/` 的 POSIX 路径（如 `"local/<id>"`）。
    pub managed_rel_path: String,
    /// 写入受管目录的文件总数。
    pub files_copied: usize,
    /// `MoveIntoManaged` 备份原件生成的快照 ID（未迁移或 `CopyOnly` 时为 `None`）。
    pub snapshot_id: Option<String>,
    /// 已备份并清理的原始路径列表。
    pub migrated_origins: Vec<PathBuf>,
    /// 静态安全审计告警或非致命提示。
    pub warnings: Vec<String>,
}

/// 动态注入的 Agent 外部技能根目录（由已安装 `Slot::Agent` 插件清单动态推导）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSkillRoot {
    /// 来源展示标签（优先取清单 `[ui].label`，否则回退到 `manifest.name` / `manifest.id`）。
    pub source_label: String,
    /// 对应的 Agent 插件 ID。
    pub agent_id: String,
    /// 展开后的磁盘技能根目录路径。
    pub dir: PathBuf,
}

#[derive(Debug, Clone)]
pub(crate) struct ExternalSkillRoot {
    source_label: String,
    agent_id: Option<String>,
    dir: PathBuf,
    is_local_pool: bool,
}

pub(super) fn canonical_or_self(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn expand_agent_skills_virtual_path(
    raw: &str,
    home_dir: &Path,
    config_dir: Option<&Path>,
) -> Option<PathBuf> {
    let trimmed = raw.trim();
    let without_glob = trimmed
        .strip_suffix("/**")
        .or_else(|| trimmed.strip_suffix("/*"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');

    let (base, rest) = if let Some(r) = without_glob.strip_prefix("~/") {
        (home_dir, r)
    } else if let Some(r) = without_glob.strip_prefix("$HOME/") {
        (home_dir, r)
    } else {
        // 仅展开全局目录：显式跳过 `$WORKSPACE/...`、`$ZENPIE_SKILLS/...` 与非虚拟路径。
        let r = without_glob.strip_prefix("$CONFIG_DIR/")?;
        (config_dir?, r)
    };

    if rest.is_empty() || rest.contains('\\') {
        return None;
    }
    let segments: Vec<&str> = rest.split('/').collect();
    if segments
        .iter()
        .any(|s| s.is_empty() || *s == "." || *s == ".." || s.contains(':'))
    {
        return None;
    }
    if segments.last().copied() != Some("skills") {
        return None;
    }

    let mut path = base.to_path_buf();
    for seg in segments {
        path.push(seg);
    }
    Some(path)
}

/// 从单个 `Slot::Agent` 插件清单的 `capabilities.agent_paths` 中动态提取全局技能根目录。
pub fn extract_agent_skill_roots(
    manifest: &Manifest,
    home_dir: &Path,
    config_dir: Option<&Path>,
) -> Vec<AgentSkillRoot> {
    if !manifest.modules.iter().any(|m| m.slot == Slot::Agent) {
        return Vec::new();
    }
    let label = manifest
        .ui
        .as_ref()
        .and_then(|ui| ui.label.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| manifest.name.trim());
    let source_label = if label.is_empty() {
        manifest.id.clone()
    } else {
        label.to_string()
    };

    let mut seen = BTreeSet::new();
    let mut roots = Vec::new();
    for raw in &manifest.capabilities.agent_paths {
        let Some(dir) = expand_agent_skills_virtual_path(raw, home_dir, config_dir) else {
            continue;
        };
        if seen.insert(canonical_or_self(&dir)) {
            roots.push(AgentSkillRoot {
                source_label: source_label.clone(),
                agent_id: manifest.id.clone(),
                dir,
            });
        }
    }
    roots
}

/// 构造外部技能扫描根目录：
/// - 仅内置两个全局非 Agent 根目录（`~/.agents/skills` 与 `<data>/skills/local`）；
/// - 合并调用方动态注入的 Agent 技能目录，按规范路径去重并保证确定性排序。
pub(crate) fn external_skill_roots(
    home_dir: &Path,
    data_dir: &Path,
    agent_roots: &[AgentSkillRoot],
) -> Vec<ExternalSkillRoot> {
    let global_agents_dir = home_dir.join(".agents").join("skills");
    let local_pool_dir = data_dir.join("skills").join(LOCAL_SKILLS_SUBDIR);

    let mut seen = BTreeSet::new();
    seen.insert(canonical_or_self(&global_agents_dir));
    let local_pool_key = canonical_or_self(&local_pool_dir);

    let mut roots = vec![ExternalSkillRoot {
        source_label: "全局 ~/.agents".to_string(),
        agent_id: None,
        dir: global_agents_dir,
        is_local_pool: false,
    }];

    let mut sorted_agents = agent_roots.to_vec();
    sorted_agents.sort_by(|a, b| {
        (
            a.agent_id.to_ascii_lowercase(),
            a.dir.as_os_str(),
            a.source_label.to_ascii_lowercase(),
        )
            .cmp(&(
                b.agent_id.to_ascii_lowercase(),
                b.dir.as_os_str(),
                b.source_label.to_ascii_lowercase(),
            ))
    });

    for agent_root in sorted_agents {
        let key = canonical_or_self(&agent_root.dir);
        if key == local_pool_key || !seen.insert(key) {
            continue;
        }
        roots.push(ExternalSkillRoot {
            source_label: agent_root.source_label,
            agent_id: Some(agent_root.agent_id),
            dir: agent_root.dir,
            is_local_pool: false,
        });
    }

    roots.push(ExternalSkillRoot {
        source_label: "本机目录".to_string(),
        agent_id: None,
        dir: local_pool_dir,
        is_local_pool: true,
    });
    roots
}

fn err(msg: impl Into<String>) -> HostError {
    HostError::Skill(msg.into())
}

fn io_err(e: impl std::fmt::Display) -> HostError {
    HostError::Io(e.to_string())
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// 将任意目录名规范化为合法的技能 ID（slug）。
fn normalize_skill_slug(raw: &str) -> Result<String, HostError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(err("技能标识不能为空"));
    }
    let mut out = String::with_capacity(trimmed.len());
    let mut last_dash = false;
    for ch in trimmed.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || matches!(lower, '_' | '.') {
            out.push(lower);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let cleaned = out.trim_matches(['-', '.']).to_string();
    if cleaned.len() > 64 || !valid_skill_id(&cleaned) || !portable_part(&cleaned) {
        return Err(err(format!("技能标识 `{raw}` 无法规范化为合法 ID")));
    }
    Ok(cleaned)
}

fn is_link_entry(path: &Path, lmeta: &fs::Metadata) -> (bool, Option<String>) {
    let link_target = fs::read_link(path).ok().map(|p| p.display().to_string());
    let is_symlink = lmeta.file_type().is_symlink() || link_target.is_some();
    (is_symlink, link_target)
}

fn count_regular_files_walk(
    dir: &Path,
    visited: &mut BTreeSet<PathBuf>,
    count: &mut usize,
    bytes: &mut u64,
) {
    if *count >= MAX_FILES || *bytes >= MAX_BYTES as u64 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".git" || name_str == SKILL_MANIFEST {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            let canon = canonical_or_self(&path);
            if visited.insert(canon.clone()) {
                count_regular_files_walk(&path, visited, count, bytes);
                visited.remove(&canon);
            }
        } else if meta.is_file() {
            *count = count.saturating_add(1);
            *bytes = bytes.saturating_add(meta.len());
        }
        if *count >= MAX_FILES || *bytes >= MAX_BYTES as u64 {
            return;
        }
    }
}

fn count_regular_files_bounded(dir: &Path) -> (usize, u64) {
    let mut count = 0usize;
    let mut bytes = 0u64;
    let mut visited = BTreeSet::new();
    if let Ok(canon) = fs::canonicalize(dir) {
        visited.insert(canon);
    }
    count_regular_files_walk(dir, &mut visited, &mut count, &mut bytes);
    (count, bytes)
}

fn prune_stale_adopt_staging_dirs(local_root: &Path) {
    let Ok(rd) = fs::read_dir(local_root) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with(".adopt-") {
            continue;
        }
        let path = entry.path();
        let Ok(lmeta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if lmeta.file_type().is_symlink() || !lmeta.is_dir() {
            continue;
        }
        let is_empty = fs::read_dir(&path)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        let is_stale = lmeta
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() >= 600);
        if is_empty || is_stale {
            let _ = zenpie_x::remove_dir_all_resilient(&path);
        }
    }
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>, HostError> {
    let mut buf = Vec::new();
    File::open(path)
        .map_err(|e| err(format!("无法读取 {}: {e}", path.display())))?
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| err(format!("读取 {} 失败: {e}", path.display())))?;
    if buf.len() > max_bytes {
        return Err(err(format!(
            "文件 {} 超过 {} 字节上限",
            path.display(),
            max_bytes
        )));
    }
    Ok(buf)
}

fn status_rank(status: &ExternalSkillStatus) -> u8 {
    match status {
        ExternalSkillStatus::Unmanaged => 0,
        ExternalSkillStatus::InvalidSkill { .. } => 1,
        ExternalSkillStatus::BrokenLink { .. } => 2,
    }
}

/// 扫描全局外部技能目录（`~/.agents/skills` 与 `<data>/skills/local`），返回去重且确定性排序后的外部技能清单。
pub fn scan_external_skills(
    home_dir: &Path,
    _config_dir: Option<&Path>,
    data_dir: &Path,
    registered_ids: &BTreeSet<String>,
) -> Result<Vec<ExternalSkill>, HostError> {
    scan_external_skills_with_roots(home_dir, data_dir, &[], registered_ids)
}

/// 扫描全局目录与动态注入的 Agent 技能目录，返回去重且确定性排序后的外部技能清单。
pub fn scan_external_skills_with_roots(
    home_dir: &Path,
    data_dir: &Path,
    agent_roots: &[AgentSkillRoot],
    registered_ids: &BTreeSet<String>,
) -> Result<Vec<ExternalSkill>, HostError> {
    let roots = external_skill_roots(home_dir, data_dir, agent_roots);
    let mut merged: BTreeMap<PathBuf, ExternalSkill> = BTreeMap::new();
    let mut broken: Vec<ExternalSkill> = Vec::new();

    for root in &roots {
        if root.is_local_pool {
            prune_stale_adopt_staging_dirs(&root.dir);
        }
        let Ok(rd) = fs::read_dir(&root.dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let raw_name = entry.file_name().to_string_lossy().into_owned();
            if raw_name.is_empty() || raw_name.starts_with('.') {
                continue;
            }
            let entry_path = entry.path();
            let Ok(lmeta) = fs::symlink_metadata(&entry_path) else {
                continue;
            };
            let (is_symlink, link_target) = is_link_entry(&entry_path, &lmeta);

            let origin = ExternalSkillOrigin {
                source_label: root.source_label.clone(),
                agent_id: root.agent_id.clone(),
                path: entry_path.clone(),
                is_symlink,
                link_target: link_target.clone(),
            };

            let id = normalize_skill_slug(&raw_name).unwrap_or_else(|_| raw_name.clone());
            if root.is_local_pool
                && (registered_ids.contains(&raw_name.to_ascii_lowercase())
                    || registered_ids.contains(&id.to_ascii_lowercase()))
            {
                continue;
            }

            // 1. 悬空符号链接 / 失效 Windows 目录联接点检测
            if is_symlink {
                let target_meta = fs::metadata(&entry_path);
                match target_meta {
                    Err(e) => {
                        let reason = match &link_target {
                            Some(t) => format!("目标不存在或无法访问（指向 {t}）：{e}"),
                            None => format!("悬空符号链接或失效联接点：{e}"),
                        };
                        broken.push(ExternalSkill {
                            id: id.clone(),
                            name: id.clone(),
                            description: String::new(),
                            primary_path: entry_path,
                            origins: vec![origin],
                            status: ExternalSkillStatus::BrokenLink { reason },
                            file_count: 0,
                            total_bytes: 0,
                            already_in_library: registered_ids.contains(&id.to_ascii_lowercase()),
                            skill_md_preview: None,
                        });
                        continue;
                    }
                    Ok(meta) if !meta.is_dir() => {
                        continue;
                    }
                    Ok(_) => {
                        if let Err(e) = fs::read_dir(&entry_path) {
                            let reason = match &link_target {
                                Some(t) => format!("链接目标无法读取（指向 {t}）：{e}"),
                                None => format!("链接目标无法读取：{e}"),
                            };
                            broken.push(ExternalSkill {
                                id: id.clone(),
                                name: id.clone(),
                                description: String::new(),
                                primary_path: entry_path,
                                origins: vec![origin],
                                status: ExternalSkillStatus::BrokenLink { reason },
                                file_count: 0,
                                total_bytes: 0,
                                already_in_library: registered_ids
                                    .contains(&id.to_ascii_lowercase()),
                                skill_md_preview: None,
                            });
                            continue;
                        }
                    }
                }
            } else if !lmeta.is_dir() {
                continue;
            }

            // 2. 跳过已受 ZenPie 管理的目录
            if entry_path.join(SKILL_MANIFEST).exists() {
                continue;
            }

            // 3. 跳过空目录（含仅剩空子目录的旧残留目录树）；若为 ZenPie 保留路由目录
            //    `zenpie-skills` 且无任何文件/链接残留，同时安全回收其空目录骨架。
            let empty_check_path = if is_symlink {
                canonical_or_self(&entry_path)
            } else {
                entry_path.clone()
            };
            if is_dir_tree_empty(&empty_check_path) {
                if !is_symlink && raw_name.eq_ignore_ascii_case(DYNAMIC_SKILLS_ROUTER_NAME) {
                    prune_empty_dir_tree(&entry_path);
                }
                continue;
            }
            // 3b. Agent 技能根目录下的 `zenpie-skills` 为 ZenPie 保留的按需技能路由目录，
            //     若缺少 `SKILL.md`（例如停用渐进加载后仅残留系统元数据文件如 `.DS_Store`），
            //     不作为不可纳管的「无效外部技能」误报给用户。
            if !root.is_local_pool
                && !is_symlink
                && raw_name.eq_ignore_ascii_case(DYNAMIC_SKILLS_ROUTER_NAME)
                && !entry_path.join("SKILL.md").exists()
            {
                continue;
            }

            let canonical = canonical_or_self(&entry_path);
            if let Some(existing) = merged.get_mut(&canonical) {
                if !existing.origins.iter().any(|o| o.path == origin.path) {
                    existing.origins.push(origin);
                }
                if !is_symlink
                    && existing
                        .origins
                        .first()
                        .is_some_and(|first| first.is_symlink)
                {
                    existing.primary_path = entry_path;
                }
                continue;
            }

            // 4. 检查 SKILL.md 与 frontmatter
            let (file_count, total_bytes) = count_regular_files_bounded(&entry_path);
            let skill_md_path = entry_path.join("SKILL.md");
            let skill_md_meta = fs::metadata(&skill_md_path);
            let (name, description, status, skill_md_preview) = match skill_md_meta {
                Ok(m) if m.is_file() => match read_bounded_file(&skill_md_path, MAX_BYTES) {
                    Ok(bytes) => match String::from_utf8(bytes) {
                        Ok(text) => {
                            if text.trim().is_empty() {
                                (
                                    id.clone(),
                                    String::new(),
                                    ExternalSkillStatus::InvalidSkill {
                                        reason: "SKILL.md 内容为空".into(),
                                    },
                                    None,
                                )
                            } else {
                                let preview = Some(truncate_utf8(&text, PREVIEW_MAX_BYTES));
                                match parse_frontmatter_lenient(&text) {
                                    Ok(Some(fm)) => (
                                        fm.name.unwrap_or_else(|| id.clone()),
                                        fm.description.unwrap_or_default(),
                                        ExternalSkillStatus::Unmanaged,
                                        preview,
                                    ),
                                    Ok(None) => (
                                        id.clone(),
                                        String::new(),
                                        ExternalSkillStatus::Unmanaged,
                                        preview,
                                    ),
                                    Err(e) => (
                                        id.clone(),
                                        String::new(),
                                        ExternalSkillStatus::InvalidSkill {
                                            reason: e.to_string(),
                                        },
                                        preview,
                                    ),
                                }
                            }
                        }
                        Err(_) => (
                            id.clone(),
                            String::new(),
                            ExternalSkillStatus::InvalidSkill {
                                reason: "SKILL.md 不是有效的 UTF-8 文本".into(),
                            },
                            None,
                        ),
                    },
                    Err(e) => (
                        id.clone(),
                        String::new(),
                        ExternalSkillStatus::InvalidSkill {
                            reason: e.to_string(),
                        },
                        None,
                    ),
                },
                _ => (
                    id.clone(),
                    String::new(),
                    ExternalSkillStatus::InvalidSkill {
                        reason: "缺少 SKILL.md".into(),
                    },
                    None,
                ),
            };

            let already_in_library = registered_ids.contains(&id.to_ascii_lowercase());
            merged.insert(
                canonical,
                ExternalSkill {
                    id,
                    name,
                    description,
                    primary_path: entry_path,
                    origins: vec![origin],
                    status,
                    file_count,
                    total_bytes,
                    already_in_library,
                    skill_md_preview,
                },
            );
        }
    }

    let mut out: Vec<ExternalSkill> = merged.into_values().collect();
    out.extend(broken);
    out.sort_by(|a, b| {
        (
            status_rank(&a.status),
            a.id.to_ascii_lowercase(),
            a.primary_path.as_os_str(),
        )
            .cmp(&(
                status_rank(&b.status),
                b.id.to_ascii_lowercase(),
                b.primary_path.as_os_str(),
            ))
    });
    Ok(out)
}

use self::adopt::is_direct_child_of_any_root;
pub(crate) use self::adopt::{ExternalSkillDirs, adopt_external_skill_with, sanitize_adopted_from};

/// 安全清理位于全局目录或动态注入 Agent 技能根目录下的悬空符号链接或失效目录联接点。
///
/// 严禁删除任何真实目录、有效链接或外部技能根目录以外的路径。
pub fn remove_broken_external_link_under_roots(
    home_dir: &Path,
    data_dir: &Path,
    agent_roots: &[AgentSkillRoot],
    path: &Path,
) -> Result<(), HostError> {
    let roots = external_skill_roots(home_dir, data_dir, agent_roots);
    if !is_direct_child_of_any_root(path, &roots) {
        return Err(err(format!(
            "路径 {} 不在已知外部技能根目录下，拒绝清理",
            path.display()
        )));
    }
    let lmeta = fs::symlink_metadata(path)
        .map_err(|e| err(format!("无法访问路径 {}: {e}", path.display())))?;
    let (is_symlink, _) = is_link_entry(path, &lmeta);
    if !is_symlink {
        return Err(err(format!(
            "路径 {} 不是符号链接或联接点，拒绝清理",
            path.display()
        )));
    }
    if let Ok(meta) = fs::metadata(path)
        && (!meta.is_dir() || fs::read_dir(path).is_ok())
    {
        return Err(err(format!(
            "路径 {} 指向有效目标，并非失效链接，拒绝清理",
            path.display()
        )));
    }
    fs::remove_dir(path)
        .or_else(|_| fs::remove_file(path))
        .map_err(|e| err(format!("清理失效链接 {} 失败: {e}", path.display())))
}

fn is_valid_skill_dir(dir: &Path) -> bool {
    let skill_md_path = dir.join("SKILL.md");
    let Ok(meta) = fs::metadata(&skill_md_path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(bytes) = read_bounded_file(&skill_md_path, MAX_BYTES) else {
        return false;
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return false;
    };
    if text.trim().is_empty() {
        return false;
    }
    parse_frontmatter_lenient(&text).is_ok()
}

/// 安全清理 `<data>/skills/local` 下未登记且缺少有效 `SKILL.md` 的孤立无效目录。
///
/// 严禁删除受管技能、包含有效 `SKILL.md` 的目录，或 `<data>/skills/local` 以外的任何路径。
pub fn remove_invalid_local_skill_under(
    data_dir: &Path,
    registered_ids: &BTreeSet<String>,
    path: &Path,
) -> Result<(), HostError> {
    let local_root = ExternalSkillRoot {
        source_label: "本机目录".to_string(),
        agent_id: None,
        dir: data_dir.join("skills").join(LOCAL_SKILLS_SUBDIR),
        is_local_pool: true,
    };
    if !is_direct_child_of_any_root(path, &[local_root]) {
        return Err(err(format!(
            "路径 {} 不在本机技能目录下，拒绝删除",
            path.display()
        )));
    }
    let raw_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| err("无效技能目录名"))?;
    if raw_name.is_empty() || raw_name.starts_with('.') {
        return Err(err(format!(
            "路径 {} 是隐藏或内部暂存目录，拒绝删除",
            path.display()
        )));
    }
    let id = normalize_skill_slug(raw_name).unwrap_or_else(|_| raw_name.to_string());
    if registered_ids.contains(&raw_name.to_ascii_lowercase())
        || registered_ids.contains(&id.to_ascii_lowercase())
        || path.join(SKILL_MANIFEST).exists()
    {
        return Err(err(format!(
            "目录 {} 属于已登记或受管技能，拒绝删除",
            path.display()
        )));
    }
    let lmeta = fs::symlink_metadata(path)
        .map_err(|e| err(format!("无法访问路径 {}: {e}", path.display())))?;
    let (is_symlink, _) = is_link_entry(path, &lmeta);
    if !is_symlink && !lmeta.is_dir() {
        return Err(err(format!("路径 {} 不是目录，拒绝删除", path.display())));
    }
    if is_valid_skill_dir(path) {
        return Err(err(format!(
            "目录 {} 包含有效 SKILL.md，不是无效目录，拒绝删除",
            path.display()
        )));
    }
    if is_symlink {
        fs::remove_dir(path)
            .or_else(|_| fs::remove_file(path))
            .map_err(|e| err(format!("清理无效本地技能链接 {} 失败: {e}", path.display())))
    } else {
        zenpie_x::remove_dir_all_resilient(path)
            .map_err(|e| err(format!("删除无效本地技能目录 {} 失败: {e}", path.display())))
    }
}

/// 安全删除已知外部技能根目录下的未纳管技能目录或链接（支持一次清理合并来源中的软链与原目录）。
///
/// 安全约束：
/// - 仅允许删除已知外部技能根目录（`~/.agents/skills`、`<data>/skills/local` 及已安装 `Slot::Agent` 清单目录）的直接子项；
/// - 严禁删除隐藏/暂存目录、动态技能路由目录（`zenpie-skills`）、含 `.zenpie-managed.json` 的受管同步目录，
///   以及 `<data>/skills/local` 下已在技能库中登记的受管技能；
/// - 符号链接/联接点仅移除链接本身，不跟随删除外部目标（除非目标本身也在合法来源列表中）。
pub fn remove_external_skill_under_roots(
    home_dir: &Path,
    data_dir: &Path,
    agent_roots: &[AgentSkillRoot],
    registered_ids: &BTreeSet<String>,
    paths: &[PathBuf],
) -> Result<usize, HostError> {
    if paths.is_empty() {
        return Err(err("未指定要删除的外部技能路径"));
    }
    let roots = external_skill_roots(home_dir, data_dir, agent_roots);
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut validated: Vec<(PathBuf, bool)> = Vec::new();

    for path in paths {
        if !seen.insert(path.clone()) {
            continue;
        }
        let matching_root = roots
            .iter()
            .find(|root| is_direct_child_of_any_root(path, std::slice::from_ref(root)));
        let Some(root) = matching_root else {
            return Err(err(format!(
                "路径 {} 不在已知外部技能根目录下，拒绝删除",
                path.display()
            )));
        };
        let raw_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| err("无效技能目录名"))?;
        if raw_name.is_empty()
            || raw_name.starts_with('.')
            || raw_name.eq_ignore_ascii_case(DYNAMIC_SKILLS_ROUTER_NAME)
        {
            return Err(err(format!(
                "路径 {} 是隐藏或受保护目录，拒绝删除",
                path.display()
            )));
        }
        let lmeta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(err(format!("无法访问路径 {}: {e}", path.display()))),
        };
        let (is_symlink, _) = is_link_entry(path, &lmeta);
        if !is_symlink && !lmeta.is_dir() {
            return Err(err(format!("路径 {} 不是目录，拒绝删除", path.display())));
        }
        if !is_symlink && path.join(SKILL_MANIFEST).exists() {
            return Err(err(format!(
                "目录 {} 属于 ZenPie 受管同步目录，拒绝删除",
                path.display()
            )));
        }
        if root.is_local_pool {
            let id = normalize_skill_slug(raw_name).unwrap_or_else(|_| raw_name.to_string());
            if registered_ids.contains(&raw_name.to_ascii_lowercase())
                || registered_ids.contains(&id.to_ascii_lowercase())
            {
                return Err(err(format!(
                    "目录 {} 属于已登记的受管技能，请在技能库详情中删除",
                    path.display()
                )));
            }
        }
        validated.push((path.clone(), is_symlink));
    }

    if validated.is_empty() {
        return Err(err("未找到可删除的外部技能目录"));
    }

    // 先清理软链/联接点，再删除真实目录，避免中途失败留下悬空链接。
    validated.sort_by_key(|(_, is_symlink)| !*is_symlink);
    let mut removed = 0usize;
    for (path, is_symlink) in validated {
        if is_symlink {
            fs::remove_dir(&path)
                .or_else(|_| fs::remove_file(&path))
                .map_err(|e| err(format!("删除外部技能链接 {} 失败: {e}", path.display())))?;
        } else {
            zenpie_x::remove_dir_all_resilient(&path)
                .map_err(|e| err(format!("删除外部技能目录 {} 失败: {e}", path.display())))?;
        }
        removed += 1;
    }
    Ok(removed)
}

/// 更新 `agent-settings.json` 中 `skills` 与 `assignments` 数组，登记刚纳管的本地技能。
pub(crate) fn upsert_adopted_skill_settings(
    mut settings: Value,
    id: &str,
    name: &str,
    description: &str,
    managed_rel_path: &str,
    adopted_from_logical: &str,
    assignment: &Assignment,
) -> Result<Value, HostError> {
    if !settings.is_object() {
        settings = json!({});
    }
    let obj = settings
        .as_object_mut()
        .ok_or_else(|| err("技能设置不是 JSON 对象"))?;

    let skills = obj
        .entry("skills".to_string())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| err("设置字段 skills 不是数组"))?;
    skills.retain(|item| {
        !item
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|old| old.eq_ignore_ascii_case(id))
    });
    skills.push(json!({
        "id": id,
        "name": name,
        "summary": description,
        "origin": "local",
        "path": managed_rel_path,
        "source": {
            "kind": "local",
            "adopted_from": adopted_from_logical,
        },
    }));

    let assignments = obj
        .entry("assignments".to_string())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| err("设置字段 assignments 不是数组"))?;
    assignments.retain(|item| {
        !item
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|old| old.eq_ignore_ascii_case(id))
    });
    assignments.push(serde_json::to_value(assignment).map_err(io_err)?);

    Ok(settings)
}
