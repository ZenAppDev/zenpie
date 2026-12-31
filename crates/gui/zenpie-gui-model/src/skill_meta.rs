use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, RwLock};

pub use zenpie_api::{SkillOriginKind, SkillOriginMeta};
use zenpie_decl::LoadMode;

use crate::i18n::{HostKey, Locale, current_locale, host_text};

pub fn friendly_tool_label(raw: &str) -> String {
    let resolved = crate::agent_labels::resolve_agent_label(raw);
    if resolved.is_empty() {
        raw.to_string()
    } else {
        resolved
    }
}

static SKILL_META_CACHE: LazyLock<RwLock<HashMap<String, SkillOriginMeta>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

pub fn sync_from_api_map(entries: BTreeMap<String, SkillOriginMeta>) {
    let mut cache = SKILL_META_CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *cache = entries.into_iter().collect();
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

pub const fn load_mode_short_label_for(mode: LoadMode, locale: Locale) -> &'static str {
    let key = match mode {
        LoadMode::Dynamic => HostKey::SkillLoadDynamic,
        _ => HostKey::SkillLoadStatic,
    };
    host_text(locale, key)
}

pub fn load_mode_short_label(mode: LoadMode) -> &'static str {
    load_mode_short_label_for(mode, current_locale())
}
