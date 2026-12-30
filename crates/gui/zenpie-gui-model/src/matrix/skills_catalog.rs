use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use deser::Deserialize;
use zenpie_api::SearchHit;

pub fn review_text(text: &str) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let is_hidden = c.is_control()
            || matches!(
                c,
                '\u{00ad}'
                    | '\u{061c}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}'
                    | '\u{feff}'
            );
        if is_hidden && !matches!(c, '\n' | '\r' | '\t') {
            let _ = write!(out, "⟦U+{:04X}⟧", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

use super::catalog::{filter_code, has_all_tokens, non_empty_or, search_tokens};
use crate::i18n::{HostKey, Locale, current_locale, host_t, host_text};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SkillTopicMeta {
    pub code: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct SkillTopicRule {
    pub topic: String,
    #[deser(default)]
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct SkillTopicRules {
    #[deser(default)]
    pub default_topic: String,
    #[deser(default)]
    pub rules: Vec<SkillTopicRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct CuratedSkillMeta {
    pub repository: String,
    pub skill_id: String,
    pub name: String,
    #[deser(default)]
    pub topic: String,
    #[deser(default)]
    pub category: String,
    #[deser(default)]
    pub summary_zh: String,
    #[deser(default)]
    pub description: String,
    #[deser(default)]
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SkillsCuratedCatalogMeta {
    #[deser(default)]
    pub schema_version: u32,
    #[deser(default)]
    pub topics: Vec<SkillTopicMeta>,
    #[deser(default)]
    pub topic_rules: SkillTopicRules,
    #[deser(default = default_fallback_summary_template())]
    pub fallback_summary_template: String,
    #[deser(default)]
    pub entries: Vec<CuratedSkillMeta>,
}

fn default_fallback_summary_template() -> String {
    host_t(HostKey::MatrixPublicSkillDesc).into()
}

static NEUTRAL_SKILL_TOPICS_ZH: LazyLock<Vec<SkillTopicMeta>> = LazyLock::new(|| {
    vec![SkillTopicMeta {
        code: "all".into(),
        label: host_text(Locale::ZhCn, HostKey::MatrixAll).into(),
    }]
});
static NEUTRAL_SKILL_TOPICS_EN: LazyLock<Vec<SkillTopicMeta>> = LazyLock::new(|| {
    vec![SkillTopicMeta {
        code: "all".into(),
        label: host_text(Locale::EnUs, HostKey::MatrixAll).into(),
    }]
});

fn neutral_skill_topics() -> &'static [SkillTopicMeta] {
    match current_locale() {
        Locale::ZhCn => NEUTRAL_SKILL_TOPICS_ZH.as_slice(),
        Locale::EnUs => NEUTRAL_SKILL_TOPICS_EN.as_slice(),
    }
}

impl Default for SkillsCuratedCatalogMeta {
    fn default() -> Self {
        Self {
            schema_version: 1,
            topics: neutral_skill_topics().to_vec(),
            topic_rules: Default::default(),
            fallback_summary_template: default_fallback_summary_template(),
            entries: Vec::new(),
        }
    }
}

impl SkillsCuratedCatalogMeta {
    pub fn topics_or_default(&self) -> &[SkillTopicMeta] {
        if self.topics.is_empty() {
            neutral_skill_topics()
        } else {
            &self.topics
        }
    }
    pub fn has_topic(&self, code: &str) -> bool {
        self.topics_or_default()
            .iter()
            .any(|t| t.code.eq_ignore_ascii_case(code.trim()))
    }
    pub fn topic_label(&self, code: &str) -> String {
        let t = code.trim();
        if let Some(f) = self
            .topics_or_default()
            .iter()
            .find(|x| x.code.eq_ignore_ascii_case(t))
        {
            return f.label.clone();
        }
        if t.is_empty() || t.eq_ignore_ascii_case("all") {
            host_t(HostKey::MatrixGeneralSkill).into()
        } else {
            t.into()
        }
    }
}

pub fn default_curated_skill_hits(meta: &SkillsCuratedCatalogMeta) -> Vec<SearchHit> {
    meta.entries
        .iter()
        .map(|k| SearchHit {
            name: non_empty_or(&k.name, &k.skill_id).into(),
            repository: k.repository.clone(),
            skill_id: k.skill_id.clone(),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCatalogEntry {
    pub repository: String,
    pub skill_id: String,
    pub name: String,
    pub topic_code: String,
    pub topic_label: String,
    pub summary_zh: String,
    pub is_curated: bool,
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillDirectoryCard {
    Single(SkillCatalogEntry),
    RepoGroup {
        repository: String,
        skills: Vec<SkillCatalogEntry>,
    },
}

fn alnum_parts(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|p| !p.is_empty())
        .collect()
}

fn matches_kw(hay: &str, tokens: &[&str], kw: &str) -> bool {
    let needle = kw.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return false;
    }
    if !needle.is_ascii() {
        return hay.contains(&needle);
    }
    match alnum_parts(&needle).as_slice() {
        [] => false,
        [one] => tokens.contains(one),
        many => tokens.windows(many.len()).any(|w| w == many),
    }
}

fn infer_skill_topic(
    meta: &SkillsCuratedCatalogMeta,
    repo: &str,
    skill_id: &str,
    name: &str,
) -> String {
    let hay = format!(
        "{} {} {}",
        repo.to_lowercase(),
        skill_id.to_lowercase(),
        name.to_lowercase()
    );
    let tokens = alnum_parts(&hay);
    meta.topic_rules
        .rules
        .iter()
        .find(|r| r.keywords.iter().any(|k| matches_kw(&hay, &tokens, k)))
        .map(|r| r.topic.clone())
        .unwrap_or_else(|| non_empty_or(&meta.topic_rules.default_topic, "all").into())
}

pub fn enrich_skill_hit(
    meta: &SkillsCuratedCatalogMeta,
    hit: &SearchHit,
    explicit_topic: Option<&str>,
    explicit_summary: Option<&str>,
    installed_ids: &BTreeSet<String>,
) -> SkillCatalogEntry {
    let (repo, id) = (hit.repository.trim(), hit.skill_id.trim());
    let known = meta
        .entries
        .iter()
        .find(|k| k.repository.eq_ignore_ascii_case(repo) && k.skill_id.eq_ignore_ascii_case(id));
    let topic_code = explicit_topic
        .and_then(filter_code)
        .or_else(|| known.and_then(|k| filter_code(non_empty_or(&k.topic, &k.category))))
        .unwrap_or_else(|| infer_skill_topic(meta, repo, id, &hit.name));
    let summary_zh = explicit_summary
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| known.map(|k| k.summary_zh.trim()).filter(|s| !s.is_empty()))
        .map_or_else(
            || {
                non_empty_or(
                    &meta.fallback_summary_template,
                    host_t(HostKey::MatrixPublicSkillDesc),
                )
                .replace("{repository}", repo)
            },
            str::to_string,
        );
    SkillCatalogEntry {
        repository: repo.into(),
        skill_id: id.into(),
        name: review_text(hit.name.trim()),
        topic_label: meta.topic_label(&topic_code),
        topic_code,
        summary_zh,
        is_curated: known.is_some(),
        installed: installed_ids.contains(id)
            || installed_ids.iter().any(|e| e.eq_ignore_ascii_case(id)),
    }
}

pub fn filter_and_group_skills(
    entries: &[SkillCatalogEntry],
    topic_code: &str,
    query: &str,
) -> Vec<SkillDirectoryCard> {
    let (topic, tokens) = (filter_code(topic_code), search_tokens(query));
    let (mut order, mut by_repo): (Vec<String>, BTreeMap<String, Vec<SkillCatalogEntry>>) =
        (Vec::new(), BTreeMap::new());
    for e in entries {
        if topic
            .as_deref()
            .is_some_and(|t| !e.topic_code.eq_ignore_ascii_case(t))
        {
            continue;
        }
        if !tokens.is_empty() {
            let hay = format!(
                "{} {} {} {} {}",
                e.name.to_lowercase(),
                e.skill_id.to_lowercase(),
                e.repository.to_lowercase(),
                e.topic_label.to_lowercase(),
                e.summary_zh.to_lowercase()
            );
            if !has_all_tokens(&hay, &tokens) {
                continue;
            }
        }
        let key = e.repository.to_ascii_lowercase();
        by_repo
            .entry(key.clone())
            .or_insert_with(|| {
                order.push(key);
                Vec::new()
            })
            .push(e.clone());
    }
    order
        .into_iter()
        .filter_map(|k| {
            let mut list = by_repo.remove(&k)?;
            if list.len() == 1 {
                Some(SkillDirectoryCard::Single(list.remove(0)))
            } else {
                Some(SkillDirectoryCard::RepoGroup {
                    repository: list[0].repository.clone(),
                    skills: list,
                })
            }
        })
        .collect()
}
