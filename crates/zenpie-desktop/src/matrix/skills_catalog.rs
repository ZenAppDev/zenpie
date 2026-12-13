//! 技能库「市场」动态主题分类、精选中文简介富化（消费 `skills-curated-meta`）与多技能同仓库聚合模型。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use serde::Deserialize;
use zenpie_agent::skills_discovery as skills;

const DEFAULT_FALLBACK_SUMMARY_TEMPLATE: &str =
    "来自 {repository} 的公开技能（审阅 SKILL.md 通过后可按需同步给各 AI 工具）";

/// 单个技能主题标签描述（由 `Slot::Skills` 插件 `skills-curated-meta` 下发）。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SkillTopicMeta {
    pub code: String,
    pub label: String,
}

/// 主题关键词推断规则条目。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct SkillTopicRule {
    pub topic: String,
    #[serde(default)]
    pub keywords: Vec<String>,
}

/// 主题推断规则集合。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct SkillTopicRules {
    #[serde(default)]
    pub default_topic: String,
    #[serde(default)]
    pub rules: Vec<SkillTopicRule>,
}

/// 精选技能条目元数据（由 `skills-curated-meta` 下发）。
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

/// 活跃 `Slot::Skills` 插件返回的精选技能目录元数据缓存（无插件时降级为最小中性空列表）。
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
    /// 可用主题标签列表（缺省回退至最小「全部」）。
    pub fn topics_or_default(&self) -> &[SkillTopicMeta] {
        if self.topics.is_empty() {
            NEUTRAL_SKILL_TOPICS.as_slice()
        } else {
            &self.topics
        }
    }

    /// 判断主题代码是否在当前元数据中有效。
    pub fn has_topic(&self, code: &str) -> bool {
        self.topics_or_default()
            .iter()
            .any(|t| t.code.eq_ignore_ascii_case(code.trim()))
    }

    /// 解析主题展示名（未命中时回退至原代码或「通用技能」）。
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

/// 从 `skills-curated-meta` 导出的精选条目列表生成默认命中项（无插件元数据时返回空列表）。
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

/// 单条富化后的技能目录条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCatalogEntry {
    /// GitHub `owner/repo`。
    pub repository: String,
    /// 仓库内技能标识。
    pub skill_id: String,
    /// 展示名称。
    pub name: String,
    /// 所属主题代码。
    pub topic_code: String,
    /// 所属主题中文展示名。
    pub topic_label: String,
    /// 平实中文简介。
    pub summary_zh: String,
    /// 是否属于官方精选推荐。
    pub is_curated: bool,
    /// 本机技能库是否已安装。
    pub installed: bool,
}

/// 技能黄页卡片模型：同仓库包含多个技能时自动折叠为一张仓库聚合卡片（`选择技能 (N)…`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillDirectoryCard {
    /// 该仓库在当前筛选下仅有 1 个技能。
    Single(SkillCatalogEntry),
    /// 该仓库在当前筛选下有 `N >= 2` 个技能，折叠为一张仓库卡片。
    RepoGroup {
        /// GitHub `owner/repo`。
        repository: String,
        /// 该仓库命中的全部技能列表。
        skills: Vec<SkillCatalogEntry>,
    },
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
    for rule in &meta.topic_rules.rules {
        if rule
            .keywords
            .iter()
            .any(|k| !k.is_empty() && hay.contains(&k.to_ascii_lowercase()))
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

/// 将 `Slot::Skills` 返回的 [`skills::SearchHit`] 富化为带主题分类与平实中文简介的目录项。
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

/// 按主题与搜索词过滤技能目录，并将同一 `owner/repo` 下的多个技能折叠为 [`SkillDirectoryCard::RepoGroup`]。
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
        serde_json::from_value(json!({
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
