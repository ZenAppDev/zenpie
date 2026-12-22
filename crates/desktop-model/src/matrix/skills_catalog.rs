use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use serde::Deserialize;
use zenpie_agent::skills_discovery as skills;

const DEFAULT_FALLBACK_SUMMARY_TEMPLATE: &str =
    "来自 {repository} 的公开技能（审阅 SKILL.md 通过后可按需同步给各 AI 工具）";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SkillTopicMeta {
    pub code: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct SkillTopicRule {
    pub topic: String,
    #[serde(default)]
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct SkillTopicRules {
    #[serde(default)]
    pub default_topic: String,
    #[serde(default)]
    pub rules: Vec<SkillTopicRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct CuratedSkillMeta {
    pub repository: String,
    pub skill_id: String,
    pub name: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub summary_zh: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SkillsCuratedCatalogMeta {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub topics: Vec<SkillTopicMeta>,
    #[serde(default)]
    pub topic_rules: SkillTopicRules,
    #[serde(default = "default_fallback_summary_template")]
    pub fallback_summary_template: String,
    #[serde(default)]
    pub entries: Vec<CuratedSkillMeta>,
}

fn default_fallback_summary_template() -> String {
    DEFAULT_FALLBACK_SUMMARY_TEMPLATE.to_string()
}

static NEUTRAL_SKILL_TOPICS: LazyLock<Vec<SkillTopicMeta>> = LazyLock::new(|| {
    vec![SkillTopicMeta {
        code: "all".to_string(),
        label: "全部".to_string(),
    }]
});

impl Default for SkillsCuratedCatalogMeta {
    fn default() -> Self {
        Self {
            schema_version: 1,
            topics: NEUTRAL_SKILL_TOPICS.clone(),
            topic_rules: SkillTopicRules::default(),
            fallback_summary_template: default_fallback_summary_template(),
            entries: Vec::new(),
        }
    }
}

impl SkillsCuratedCatalogMeta {
    pub fn topics_or_default(&self) -> &[SkillTopicMeta] {
        if self.topics.is_empty() {
            NEUTRAL_SKILL_TOPICS.as_slice()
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
        let trimmed = code.trim();
        if let Some(found) = self
            .topics_or_default()
            .iter()
            .find(|t| t.code.eq_ignore_ascii_case(trimmed))
        {
            return found.label.clone();
        }
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") {
            "通用技能".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

pub fn default_curated_skill_hits(meta: &SkillsCuratedCatalogMeta) -> Vec<skills::SearchHit> {
    meta.entries
        .iter()
        .map(|k| skills::SearchHit {
            name: if k.name.trim().is_empty() {
                k.skill_id.clone()
            } else {
                k.name.clone()
            },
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

fn matches_topic_keyword(hay: &str, tokens: &[&str], kw: &str) -> bool {
    let needle = kw.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return false;
    }
    if !needle.is_ascii() {
        return hay.contains(&needle);
    }
    if needle.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return tokens.iter().any(|t| *t == needle);
    }
    let needle_parts: Vec<&str> = needle
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    if needle_parts.is_empty() {
        return false;
    }
    if needle_parts.len() == 1 {
        return tokens.iter().any(|t| *t == needle_parts[0]);
    }
    tokens
        .windows(needle_parts.len())
        .any(|win| win == needle_parts.as_slice())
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
    let tokens: Vec<&str> = hay
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    for rule in &meta.topic_rules.rules {
        if rule
            .keywords
            .iter()
            .any(|k| matches_topic_keyword(&hay, &tokens, k))
        {
            return rule.topic.clone();
        }
    }
    let fallback = meta.topic_rules.default_topic.trim();
    if fallback.is_empty() {
        "all".to_string()
    } else {
        fallback.to_string()
    }
}

pub fn enrich_skill_hit(
    meta: &SkillsCuratedCatalogMeta,
    hit: &skills::SearchHit,
    explicit_topic: Option<&str>,
    explicit_summary: Option<&str>,
    installed_ids: &BTreeSet<String>,
) -> SkillCatalogEntry {
    let repo_trim = hit.repository.trim();
    let id_trim = hit.skill_id.trim();
    let known = meta.entries.iter().find(|k| {
        k.repository.eq_ignore_ascii_case(repo_trim) && k.skill_id.eq_ignore_ascii_case(id_trim)
    });

    let known_topic = known.and_then(|k| {
        let t = if k.topic.trim().is_empty() {
            k.category.trim()
        } else {
            k.topic.trim()
        };
        (!t.is_empty() && !t.eq_ignore_ascii_case("all")).then(|| t.to_ascii_lowercase())
    });

    let topic_code = explicit_topic
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "all")
        .or(known_topic)
        .unwrap_or_else(|| infer_skill_topic(meta, repo_trim, id_trim, &hit.name));

    let topic_label = meta.topic_label(&topic_code);

    let summary_zh = explicit_summary
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            known
                .map(|k| k.summary_zh.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| {
            let tpl = if meta.fallback_summary_template.trim().is_empty() {
                DEFAULT_FALLBACK_SUMMARY_TEMPLATE
            } else {
                meta.fallback_summary_template.as_str()
            };
            tpl.replace("{repository}", repo_trim)
        });

    let installed = installed_ids
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(id_trim));

    SkillCatalogEntry {
        repository: repo_trim.to_string(),
        skill_id: id_trim.to_string(),
        name: skills::review_text(hit.name.trim()),
        topic_code,
        topic_label,
        summary_zh,
        is_curated: known.is_some(),
        installed,
    }
}

pub fn filter_and_group_skills(
    entries: &[SkillCatalogEntry],
    topic_code: &str,
    query: &str,
) -> Vec<SkillDirectoryCard> {
    let topic_norm = topic_code.trim().to_ascii_lowercase();
    let filter_by_topic = !topic_norm.is_empty() && topic_norm != "all";
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();

    let mut order: Vec<String> = Vec::new();
    let mut by_repo: BTreeMap<String, Vec<SkillCatalogEntry>> = BTreeMap::new();

    for entry in entries {
        if filter_by_topic && !entry.topic_code.eq_ignore_ascii_case(&topic_norm) {
            continue;
        }
        if !tokens.is_empty() {
            let hay = format!(
                "{} {} {} {} {}",
                entry.name.to_lowercase(),
                entry.skill_id.to_lowercase(),
                entry.repository.to_lowercase(),
                entry.topic_label.to_lowercase(),
                entry.summary_zh.to_lowercase()
            );
            if !tokens.iter().all(|t| hay.contains(t)) {
                continue;
            }
        }
        let key = entry.repository.to_ascii_lowercase();
        if !by_repo.contains_key(&key) {
            order.push(key.clone());
        }
        by_repo.entry(key).or_default().push(entry.clone());
    }

    order
        .into_iter()
        .filter_map(|key| {
            let mut list = by_repo.remove(&key)?;
            if list.len() == 1 {
                Some(SkillDirectoryCard::Single(list.remove(0)))
            } else {
                let repository = list[0].repository.clone();
                Some(SkillDirectoryCard::RepoGroup {
                    repository,
                    skills: list,
                })
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sample_skills_meta() -> SkillsCuratedCatalogMeta {
        zenpie_x::json::from_value(json!({
            "schema_version": 1,
            "topics": [
                {"code": "all", "label": "全部"},
                {"code": "rust", "label": "Rust 与系统"},
                {"code": "frontend", "label": "前端与界面"}
            ],
            "topic_rules": {
                "default_topic": "review",
                "rules": [
                    {"topic": "rust", "keywords": ["rust", "ownership"]},
                    {"topic": "frontend", "keywords": ["frontend", "react"]}
                ]
            },
            "fallback_summary_template": "来自 {repository} 的公开技能（审阅 SKILL.md 通过后可按需同步给各 AI 工具）",
            "entries": [
                {
                    "repository": "leonardomso/rust-skills",
                    "skill_id": "rust-skills",
                    "name": "Rust Best Practices",
                    "topic": "rust",
                    "summary_zh": "编写地道、安全、高性能的 Rust 代码"
                },
                {
                    "repository": "actionbook/rust-skills",
                    "skill_id": "m01-ownership",
                    "name": "Rust Ownership & Borrowing",
                    "topic": "rust",
                    "summary_zh": "系统化排查借用检查报错"
                }
            ]
        }))
        .expect("sample skills meta")
    }

    #[test]
    fn multi_skill_repo_grouping_collapses_same_owner_repo_and_filters_topics() {
        let neutral = SkillsCuratedCatalogMeta::default();
        assert!(default_curated_skill_hits(&neutral).is_empty());

        let meta = sample_skills_meta();
        assert_eq!(default_curated_skill_hits(&meta).len(), 2);

        let installed = BTreeSet::from(["m01-ownership".to_string()]);
        let raw_hits = [
            skills::SearchHit {
                name: "Rust Best Practices".into(),
                repository: "leonardomso/rust-skills".into(),
                skill_id: "rust-skills".into(),
            },
            skills::SearchHit {
                name: "Rust Ownership & Borrowing".into(),
                repository: "actionbook/rust-skills".into(),
                skill_id: "m01-ownership".into(),
            },
            skills::SearchHit {
                name: "Rust Error Handling".into(),
                repository: "actionbook/rust-skills".into(),
                skill_id: "m06-error-handling".into(),
            },
            skills::SearchHit {
                name: "Frontend Design".into(),
                repository: "anthropics/skills".into(),
                skill_id: "frontend-design".into(),
            },
        ];
        let enriched: Vec<SkillCatalogEntry> = raw_hits
            .iter()
            .map(|h| enrich_skill_hit(&meta, h, None, None, &installed))
            .collect();

        assert!(enriched[0].is_curated);
        assert_eq!(enriched[0].summary_zh, "编写地道、安全、高性能的 Rust 代码");
        assert!(!enriched[3].is_curated);
        assert_eq!(enriched[3].topic_code, "frontend");
        assert_eq!(enriched[3].topic_label, "前端与界面");

        let rust_cards = filter_and_group_skills(&enriched, "rust", "");
        assert_eq!(rust_cards.len(), 2);
        assert!(
            matches!(&rust_cards[0], SkillDirectoryCard::Single(s) if s.skill_id == "rust-skills")
        );
        match &rust_cards[1] {
            SkillDirectoryCard::RepoGroup { repository, skills } => {
                assert_eq!(repository, "actionbook/rust-skills");
                assert_eq!(skills.len(), 2);
                assert!(skills[0].installed);
                assert!(!skills[1].installed);
            }
            other => panic!("expected RepoGroup, got {other:?}"),
        }
    }
}
