use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

pub use zenpie_api::{SkillOriginKind, SkillOriginMeta};
use zenpie_decl::LoadMode;

pub fn friendly_tool_label(raw: &str) -> String {
    let resolved = crate::model::agent_labels::resolve_agent_label(raw);
    if resolved.is_empty() {
        raw.to_string()
    } else {
        resolved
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

pub fn cached_skill_meta(_plugin_id: &str, skill_id: &str) -> SkillOriginMeta {
    if let Ok(cache) = SKILL_META_CACHE.read()
        && let Some(found) = cache.get(skill_id)
    {
        return found.clone();
    }
    SkillOriginMeta {
        origin: SkillOriginKind::Local,
        display_path: format!("skills/local/{skill_id}"),
        summary: String::new(),
    }
}

pub fn load_mode_short_label(mode: LoadMode) -> &'static str {
    match mode {
        LoadMode::Dynamic => "按需",
        _ => "常驻",
    }
}
