//! 技能库「发现黄页」6 大主题分类、精选中文简介富化与多技能同仓库（`owner/repo`）聚合模型。

use std::collections::{BTreeMap, BTreeSet};

use zenpie_agent::skills_discovery as skills;

/// 技能黄页 6 个主题分类标签（与 `#65` `catalogs/skills-curated.json` 对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SkillTopic {
    /// 全部主题。
    #[default]
    All,
    /// Rust 与系统（`"rust"`）。
    Rust,
    /// 前端与界面（`"frontend"`）。
    Frontend,
    /// 代码审查（`"review"`）。
    Review,
    /// 测试自动化（`"testing"`）。
    Testing,
    /// 文档写作（`"writing"`）。
    Writing,
}

impl SkillTopic {
    /// 全部 6 个主题标签。
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Rust,
        Self::Frontend,
        Self::Review,
        Self::Testing,
        Self::Writing,
    ];

    /// 界面展示名称。
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Rust => "Rust 与系统",
            Self::Frontend => "前端与界面",
            Self::Review => "代码审查",
            Self::Testing => "测试自动化",
            Self::Writing => "文档写作",
        }
    }

    /// 主题代码。
    pub const fn code(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Rust => "rust",
            Self::Frontend => "frontend",
            Self::Review => "review",
            Self::Testing => "testing",
            Self::Writing => "writing",
        }
    }

    /// 解析主题代码字符串。
    pub fn parse_code(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "rust" => Some(Self::Rust),
            "frontend" => Some(Self::Frontend),
            "review" => Some(Self::Review),
            "testing" => Some(Self::Testing),
            "writing" => Some(Self::Writing),
            _ => None,
        }
    }
}

struct KnownCuratedSkillMeta {
    repo: &'static str,
    skill_id: &'static str,
    topic: SkillTopic,
    summary_zh: &'static str,
}

const KNOWN_CURATED_SKILLS: &[KnownCuratedSkillMeta] = &[
    KnownCuratedSkillMeta {
        repo: "leonardomso/rust-skills",
        skill_id: "rust-skills",
        topic: SkillTopic::Rust,
        summary_zh: "编写地道、安全、高性能的 Rust 代码，避开多余 clone 与 unwrap 陷阱",
    },
    KnownCuratedSkillMeta {
        repo: "actionbook/rust-skills",
        skill_id: "m01-ownership",
        topic: SkillTopic::Rust,
        summary_zh: "系统化排查借用检查报错，从数据流设计根治所有权与生命周期问题",
    },
    KnownCuratedSkillMeta {
        repo: "actionbook/rust-skills",
        skill_id: "m06-error-handling",
        topic: SkillTopic::Rust,
        summary_zh: "规范库与应用的错误类型设计、上下文传播与可恢复错误处理",
    },
    KnownCuratedSkillMeta {
        repo: "actionbook/rust-skills",
        skill_id: "m07-concurrency",
        topic: SkillTopic::Rust,
        summary_zh: "安全设计 Rust 多线程与异步任务，避免死锁、竞态与跨 await 持锁",
    },
    KnownCuratedSkillMeta {
        repo: "anthropics/skills",
        skill_id: "frontend-design",
        topic: SkillTopic::Frontend,
        summary_zh: "打造高完成度的网页与界面设计，注重排版层次、色彩克制与动效细节",
    },
    KnownCuratedSkillMeta {
        repo: "vercel-labs/agent-skills",
        skill_id: "react-best-practices",
        topic: SkillTopic::Frontend,
        summary_zh: "遵循现代 React 与 Next.js 性能规范，消除冗余渲染与数据瀑布",
    },
    KnownCuratedSkillMeta {
        repo: "vercel-labs/agent-skills",
        skill_id: "web-design-guidelines",
        topic: SkillTopic::Frontend,
        summary_zh: "全面巡检页面交互细节、键盘可访问性、表单体验与响应式布局",
    },
    KnownCuratedSkillMeta {
        repo: "vercel-labs/agent-skills",
        skill_id: "composition-patterns",
        topic: SkillTopic::Frontend,
        summary_zh: "用组合式组件取代膨胀的布尔属性，保持复杂界面结构清晰易维护",
    },
    KnownCuratedSkillMeta {
        repo: "obra/superpowers",
        skill_id: "requesting-code-review",
        topic: SkillTopic::Review,
        summary_zh: "合并前系统自查改动范围、风险点与边界条件，提炼清晰的评审上下文",
    },
    KnownCuratedSkillMeta {
        repo: "obra/superpowers",
        skill_id: "receiving-code-review",
        topic: SkillTopic::Review,
        summary_zh: "理性核实评审意见并逐项验证技术依据，避免盲改或遗漏根因",
    },
    KnownCuratedSkillMeta {
        repo: "obra/superpowers",
        skill_id: "systematic-debugging",
        topic: SkillTopic::Review,
        summary_zh: "先定位根因再动手修改，用最小复现与假设验证终结反复试错",
    },
    KnownCuratedSkillMeta {
        repo: "actionbook/rust-skills",
        skill_id: "coding-guidelines",
        topic: SkillTopic::Review,
        summary_zh: "按 Rust 社区工程规范审视模块边界、可见性、命名与 API 契约",
    },
    KnownCuratedSkillMeta {
        repo: "anthropics/skills",
        skill_id: "webapp-testing",
        topic: SkillTopic::Testing,
        summary_zh: "用 Playwright 自动启动本地页面、驱动交互并截图验证前端行为",
    },
    KnownCuratedSkillMeta {
        repo: "obra/superpowers",
        skill_id: "test-driven-development",
        topic: SkillTopic::Testing,
        summary_zh: "严格按先写失败测试、再实现功能、最后重构的节奏保证回归覆盖",
    },
    KnownCuratedSkillMeta {
        repo: "obra/superpowers",
        skill_id: "verification-before-completion",
        topic: SkillTopic::Testing,
        summary_zh: "交付前用真实命令输出核验每项结论，杜绝未经实测的乐观假设",
    },
    KnownCuratedSkillMeta {
        repo: "anthropics/skills",
        skill_id: "doc-coauthoring",
        topic: SkillTopic::Writing,
        summary_zh: "分阶段梳理背景、起草方案并反复打磨技术文档、PRD 与决策记录",
    },
    KnownCuratedSkillMeta {
        repo: "vercel-labs/agent-skills",
        skill_id: "writing-guidelines",
        topic: SkillTopic::Writing,
        summary_zh: "用直白简洁的句式写说明文档与界面文案，去掉空话与晦涩黑话",
    },
    KnownCuratedSkillMeta {
        repo: "obra/superpowers",
        skill_id: "writing-plans",
        topic: SkillTopic::Writing,
        summary_zh: "将复杂需求拆成可执行的小步骤、清晰文件边界与可验证验收标准",
    },
];

/// 导出内置官方精选技能列表（供技能发现黄页首屏零空白直接渲染，及空查询回退兜底）。
pub fn default_curated_skill_hits() -> Vec<skills::SearchHit> {
    KNOWN_CURATED_SKILLS
        .iter()
        .map(|k| skills::SearchHit {
            name: k.skill_id.to_string(),
            repository: k.repo.to_string(),
            skill_id: k.skill_id.to_string(),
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
    /// 所属主题。
    pub topic: SkillTopic,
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

fn infer_skill_topic(repo: &str, skill_id: &str, name: &str) -> SkillTopic {
    let hay = format!(
        "{} {} {}",
        repo.to_lowercase(),
        skill_id.to_lowercase(),
        name.to_lowercase()
    );
    if ["rust", "cargo", "tokio", "ownership", "system", "cpp", "go"]
        .iter()
        .any(|k| hay.contains(k))
    {
        SkillTopic::Rust
    } else if [
        "react",
        "next",
        "vue",
        "frontend",
        "css",
        "tailwind",
        "ui",
        "design",
        "web-design",
    ]
    .iter()
    .any(|k| hay.contains(k))
    {
        SkillTopic::Frontend
    } else if [
        "test",
        "tdd",
        "playwright",
        "vitest",
        "jest",
        "qa",
        "verification",
    ]
    .iter()
    .any(|k| hay.contains(k))
    {
        SkillTopic::Testing
    } else if ["doc", "writ", "plan", "readme", "rfc", "spec", "markdown"]
        .iter()
        .any(|k| hay.contains(k))
    {
        SkillTopic::Writing
    } else {
        SkillTopic::Review
    }
}

/// 将 `skills-hub` 返回的 [`skills::SearchHit`] 富化为带主题分类与平实中文简介的目录项。
pub fn enrich_skill_hit(
    hit: &skills::SearchHit,
    explicit_topic: Option<&str>,
    explicit_summary: Option<&str>,
    installed_ids: &BTreeSet<String>,
) -> SkillCatalogEntry {
    let repo_trim = hit.repository.trim();
    let id_trim = hit.skill_id.trim();
    let known = KNOWN_CURATED_SKILLS.iter().find(|k| {
        k.repo.eq_ignore_ascii_case(repo_trim) && k.skill_id.eq_ignore_ascii_case(id_trim)
    });

    let topic = explicit_topic
        .and_then(SkillTopic::parse_code)
        .filter(|t| *t != SkillTopic::All)
        .or_else(|| known.map(|k| k.topic))
        .unwrap_or_else(|| infer_skill_topic(repo_trim, id_trim, &hit.name));

    let summary_zh = explicit_summary
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| known.map(|k| k.summary_zh.to_string()))
        .unwrap_or_else(|| {
            format!("来自 {repo_trim} 的公开技能（审阅 SKILL.md 通过后可按需同步给各 AI 工具）")
        });

    let installed = installed_ids
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(id_trim));

    SkillCatalogEntry {
        repository: repo_trim.to_string(),
        skill_id: id_trim.to_string(),
        name: skills::review_text(hit.name.trim()),
        topic,
        summary_zh,
        is_curated: known.is_some(),
        installed,
    }
}

/// 按主题与搜索词过滤技能目录，并将同一 `owner/repo` 下的多个技能折叠为 [`SkillDirectoryCard::RepoGroup`]。
pub fn filter_and_group_skills(
    entries: &[SkillCatalogEntry],
    topic: SkillTopic,
    query: &str,
) -> Vec<SkillDirectoryCard> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();

    let mut order: Vec<String> = Vec::new();
    let mut by_repo: BTreeMap<String, Vec<SkillCatalogEntry>> = BTreeMap::new();

    for entry in entries {
        if topic != SkillTopic::All && entry.topic != topic {
            continue;
        }
        if !tokens.is_empty() {
            let hay = format!(
                "{} {} {} {} {}",
                entry.name.to_lowercase(),
                entry.skill_id.to_lowercase(),
                entry.repository.to_lowercase(),
                entry.topic.label().to_lowercase(),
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
    use super::*;

    #[test]
    fn multi_skill_repo_grouping_collapses_same_owner_repo_and_filters_topics() {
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
            .map(|h| enrich_skill_hit(h, None, None, &installed))
            .collect();

        let rust_cards = filter_and_group_skills(&enriched, SkillTopic::Rust, "");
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
