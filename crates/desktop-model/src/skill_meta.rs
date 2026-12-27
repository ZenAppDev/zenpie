use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

pub use zenpie_api::{SkillOriginKind, SkillOriginMeta};
use zenpie_decl::LoadMode;

pub fn friendly_tool_label(raw: &str) -> String {
    let resolved = crate::agent_labels::resolve_agent_label(raw);
    if resolved.is_empty() {
        raw.to_string()
    } else {
        resolved
    }
}

fn format_skill_display_path(raw_path: Option<&str>, id: &str, is_remote: bool) -> String {
    let cleaned = raw_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('\\', "/"))
        .map(|s| {
            let mut cur = s.as_str();
            while let Some(rest) = cur.strip_prefix("./") {
                cur = rest;
            }
            cur.trim_start_matches('/').to_string()
        });
    match cleaned {
        Some(p) if p.starts_with("skills/") => p,
        Some(p) if p.starts_with("local/") => format!("skills/{p}"),
        Some(p) => p,
        None if is_remote => id.to_string(),
        None => format!("skills/local/{id}"),
    }
}

static SKILL_META_CACHE: LazyLock<RwLock<BTreeMap<String, SkillOriginMeta>>> =
    LazyLock::new(|| RwLock::new(BTreeMap::new()));

pub fn sync_from_api_map(entries: BTreeMap<String, SkillOriginMeta>) {
    let mut cache = SKILL_META_CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *cache = entries;
}

pub fn refresh_remote_skill_meta_cache(resp: &zenpie_api::RemoteSkillsResponse) {
    let mut entries = BTreeMap::new();
    for skill in &resp.skills {
        let is_remote = skill.origin.eq_ignore_ascii_case("remote");
        let origin = if is_remote {
            SkillOriginKind::Remote {
                source_label: Some("远程服务器".into()),
                repository: String::new(),
                commit_sha: String::new(),
            }
        } else {
            SkillOriginKind::Local
        };
        entries.insert(
            skill.id.clone(),
            SkillOriginMeta {
                origin,
                display_path: format_skill_display_path(
                    Some(skill.path.as_str()),
                    &skill.id,
                    is_remote,
                ),
                summary: skill.summary.clone().unwrap_or_default().trim().to_string(),
            },
        );
    }
    sync_from_api_map(entries);
}

pub fn cached_skill_meta(_plugin_id: &str, skill_id: &str) -> SkillOriginMeta {
    if let Ok(cache) = SKILL_META_CACHE.read()
        && let Some(found) = cache.get(skill_id)
    {
        return found.clone();
    }
    SkillOriginMeta {
        origin: SkillOriginKind::Local,
        display_path: format_skill_display_path(None, skill_id, false),
        summary: String::new(),
    }
}

pub fn load_mode_short_label(mode: LoadMode) -> &'static str {
    match mode {
        LoadMode::Dynamic => "按需",
        _ => "常驻",
    }
}
