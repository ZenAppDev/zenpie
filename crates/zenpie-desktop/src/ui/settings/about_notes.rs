//! 纯 Rust 变更日志（`CHANGELOG.md`）与 GitHub Release 更新说明解析器，供「设置 → 关于」与顶栏更新悬浮提示复用。

use std::sync::OnceLock;

/// 编译期随二进制内嵌的仓库根目录 `CHANGELOG.md`，保证离线环境下也能查看当前版本更新内容。
pub(crate) const BUNDLED_CHANGELOG: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../CHANGELOG.md"));

/// 进程内缓存当前运行版本对应的变更日志解析结果，避免桌面端每帧重复解析与分配。
pub(crate) fn current_version_changelog() -> &'static ResolvedCurrentChangelog {
    static CACHE: OnceLock<ResolvedCurrentChangelog> = OnceLock::new();
    CACHE.get_or_init(|| resolve_current_changelog(BUNDLED_CHANGELOG, env!("CARGO_PKG_VERSION")))
}

/// 变更条目分组语义类别，用于前端渲染柔和分类标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotesSectionKind {
    Added,
    Changed,
    Fixed,
    Other,
}

/// 单个变更分组（例如「新增功能」「优化与变更」「问题修复」「变更明细」）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotesSection {
    pub(crate) kind: NotesSectionKind,
    pub(crate) title: String,
    pub(crate) items: Vec<String>,
}

/// 结构化解析后的单版本更新说明。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ParsedReleaseNotes {
    pub(crate) sections: Vec<NotesSection>,
    pub(crate) full_changelog_url: Option<String>,
}

impl ParsedReleaseNotes {
    /// 总条目数。
    pub(crate) fn total_items(&self) -> usize {
        self.sections.iter().map(|s| s.items.len()).sum()
    }

    /// 是否没有任何有效变更条目。
    pub(crate) fn is_empty(&self) -> bool {
        self.total_items() == 0
    }
}

/// `CHANGELOG.md` 中的单个版本段落。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChangelogVersion {
    pub(crate) version: String,
    pub(crate) date: Option<String>,
    pub(crate) notes: ParsedReleaseNotes,
}

/// 针对当前运行版本解析出的「这个版本更新的内容」及更早历史版本列表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedCurrentChangelog {
    pub(crate) matched_version: String,
    pub(crate) date: Option<String>,
    pub(crate) notes: ParsedReleaseNotes,
    pub(crate) fallback_notice: Option<String>,
    pub(crate) history: Vec<ChangelogVersion>,
}

fn strip_html_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 4..];
        if let Some(end) = after_open.find("-->") {
            rest = &after_open[end + 3..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn is_link_reference_def(trimmed: &str) -> bool {
    if !trimmed.starts_with('[') {
        return false;
    }
    let Some(close) = trimmed.find("]:") else {
        return false;
    };
    close > 1 && trimmed[close + 2..].trim_start().starts_with("http")
}

fn is_placeholder_item(item: &str) -> bool {
    let lower = item.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "" | "-" | "none" | "n/a" | "tbd" | "todo" | "无"
    )
}

fn extract_full_changelog_url(trimmed: &str) -> Option<String> {
    let without_bold = trimmed.trim_start_matches('*').trim_start();
    let lower = without_bold.to_ascii_lowercase();
    if !lower.starts_with("full changelog") {
        return None;
    }
    let http_pos = trimmed
        .find("https://")
        .or_else(|| trimmed.find("http://"))?;
    let url = trimmed[http_pos..]
        .split_whitespace()
        .next()?
        .trim_end_matches([')', '>', '.', ',']);
    (!url.is_empty()).then(|| url.to_string())
}

fn classify_heading(raw: &str) -> (NotesSectionKind, String) {
    let clean = raw.trim().trim_end_matches(':').trim();
    match clean.to_ascii_lowercase().as_str() {
        "added" | "new" | "features" | "新增" | "新增功能" => {
            (NotesSectionKind::Added, "新增功能".into())
        }
        "changed" | "changes" | "improved" | "improvements" | "优化与变更" | "变更" => {
            (NotesSectionKind::Changed, "优化与变更".into())
        }
        "fixed" | "fixes" | "bug fixes" | "bugfixes" | "问题修复" | "修复" => {
            (NotesSectionKind::Fixed, "问题修复".into())
        }
        "what's changed" | "whats changed" => (NotesSectionKind::Other, "变更明细".into()),
        "fixed issues" => (NotesSectionKind::Fixed, "关联修复议题".into()),
        "new contributors" => (NotesSectionKind::Other, "新贡献者".into()),
        _ => (NotesSectionKind::Other, clean.to_string()),
    }
}

/// 将单条 Markdown 列表文本清洗为适合桌面端无衬线排版展示的平实文本：
/// - 将 `[标题](https://...)` 展开为 `标题`；
/// - 将 GitHub 自动生成说明中的 ` in https://github.com/.../pull/123` 精简为 ` (#123)`；
/// - 去除成对粗体 `**` 与行内反引号 `` ` `` 噪音。
pub(crate) fn clean_inline_markdown(raw: &str) -> String {
    let mut s = raw.trim().to_string();

    // Prettify GitHub auto-generated PR trailer: ` in https://github.com/org/repo/pull/145` -> ` (#145)`
    if let Some(pos) = s.rfind(" in https://github.com/") {
        let tail = &s[pos + 4..];
        if let Some((_, num)) = tail.rsplit_once("/pull/") {
            let digits: String = num.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                s.truncate(pos);
                s.push_str(&format!(" (#{digits})"));
            }
        }
    }

    // Replace Markdown links `[label](url)` with `label`.
    let mut unlinked = String::with_capacity(s.len());
    let mut cursor = s.as_str();
    while let Some(open_br) = cursor.find('[') {
        unlinked.push_str(&cursor[..open_br]);
        let after_open = &cursor[open_br + 1..];
        if let Some(mid) = after_open.find("](") {
            let label = &after_open[..mid];
            let after_mid = &after_open[mid + 2..];
            if let Some(close_par) = after_mid.find(')') {
                let url = &after_mid[..close_par];
                if url.starts_with("http://") || url.starts_with("https://") || url.starts_with('#')
                {
                    unlinked.push_str(label);
                    cursor = &after_mid[close_par + 1..];
                    continue;
                }
            }
        }
        unlinked.push('[');
        cursor = after_open;
    }
    unlinked.push_str(cursor);

    // Remove bold markers `**` and inline code backticks `` ` ``.
    unlinked
        .replace("**", "")
        .replace('`', "")
        .trim()
        .to_string()
}

/// 将 GitHub Release 正文或单版本 `CHANGELOG.md` 段落解析为分组条目。
pub(crate) fn parse_release_notes(markdown: &str) -> ParsedReleaseNotes {
    let cleaned = strip_html_comments(markdown);
    let mut sections: Vec<NotesSection> = Vec::new();
    let mut full_changelog_url: Option<String> = None;
    let mut pending_heading: Option<(NotesSectionKind, String)> = None;

    let push_item = |sections: &mut Vec<NotesSection>,
                     pending: &mut Option<(NotesSectionKind, String)>,
                     item: String| {
        if is_placeholder_item(&item) {
            return;
        }
        if let Some((kind, title)) = pending.take() {
            sections.push(NotesSection {
                kind,
                title,
                items: vec![item],
            });
            return;
        }
        if let Some(last) = sections.last_mut() {
            last.items.push(item);
        } else {
            sections.push(NotesSection {
                kind: NotesSectionKind::Other,
                title: String::new(),
                items: vec![item],
            });
        }
    };

    for raw_line in cleaned.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || is_link_reference_def(trimmed) {
            continue;
        }
        if let Some(url) = extract_full_changelog_url(trimmed) {
            full_changelog_url = Some(url);
            continue;
        }
        if let Some(heading_rest) = trimmed
            .strip_prefix("#### ")
            .or_else(|| trimmed.strip_prefix("### "))
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            let (kind, title) = classify_heading(heading_rest);
            if !title.is_empty() {
                pending_heading = Some((kind, title));
            }
            continue;
        }
        if let Some(bullet_rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            let text = clean_inline_markdown(bullet_rest);
            push_item(&mut sections, &mut pending_heading, text);
            continue;
        }
        // Indented continuation of previous bullet, or standalone prose paragraph.
        let text = clean_inline_markdown(trimmed);
        if is_placeholder_item(&text) {
            continue;
        }
        if (raw_line.starts_with("  ") || raw_line.starts_with('\t'))
            && let Some(last_sec) = sections.last_mut()
            && let Some(last_item) = last_sec.items.last_mut()
        {
            last_item.push(' ');
            last_item.push_str(&text);
        } else {
            push_item(&mut sections, &mut pending_heading, text);
        }
    }

    ParsedReleaseNotes {
        sections,
        full_changelog_url,
    }
}

fn parse_changelog_heading(line: &str) -> Option<(String, Option<String>)> {
    let rest = line.trim().strip_prefix("## [")?;
    let (ver, after) = rest.split_once(']')?;
    let version = ver.trim().to_string();
    if version.is_empty() {
        return None;
    }
    let date = after
        .trim()
        .strip_prefix('-')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(ToString::to_string);
    Some((version, date))
}

/// 解析 Keep-a-Changelog 格式的 `CHANGELOG.md` 为按时间倒序排列的版本段落。
pub(crate) fn parse_changelog(md: &str) -> Vec<ChangelogVersion> {
    let mut raw_sections: Vec<(String, Option<String>, Vec<&str>)> = Vec::new();
    for line in md.lines() {
        if let Some((version, date)) = parse_changelog_heading(line) {
            raw_sections.push((version, date, Vec::new()));
            continue;
        }
        if is_link_reference_def(line.trim()) {
            continue;
        }
        if let Some((_, _, body)) = raw_sections.last_mut() {
            body.push(line);
        }
    }
    raw_sections
        .into_iter()
        .map(|(version, date, lines)| ChangelogVersion {
            version,
            date,
            notes: parse_release_notes(&lines.join("\n")),
        })
        .collect()
}

/// 按当前运行版本号匹配对应的变更内容；若为尚无独立段落的 `-rc.N` 预发布版，
/// 优先展示 `[Unreleased]`，其次展示基线版本，最后优雅回退到最新正式版本并附清晰说明。
pub(crate) fn resolve_current_changelog(
    md: &str,
    current_version: &str,
) -> ResolvedCurrentChangelog {
    let cur = current_version.trim().trim_start_matches('v');
    let parsed = parse_changelog(md);

    let find_non_empty = |target: &str| {
        parsed
            .iter()
            .find(|v| v.version.eq_ignore_ascii_case(target) && !v.notes.is_empty())
    };

    let build_history = |exclude_version: &str| -> Vec<ChangelogVersion> {
        parsed
            .iter()
            .filter(|v| {
                !v.notes.is_empty()
                    && !v.version.eq_ignore_ascii_case("unreleased")
                    && !v.version.eq_ignore_ascii_case(exclude_version)
            })
            .cloned()
            .collect()
    };

    // 1. Exact version match (e.g. `0.0.8` or `0.0.9-rc.4`).
    if let Some(exact) = find_non_empty(cur) {
        return ResolvedCurrentChangelog {
            matched_version: exact.version.clone(),
            date: exact.date.clone(),
            notes: exact.notes.clone(),
            fallback_notice: None,
            history: build_history(&exact.version),
        };
    }

    // 2. Prerelease (`X.Y.Z-rc.N`): prefer `[Unreleased]`, then base `X.Y.Z`, then latest stable.
    if let Some((base, _pre)) = cur.split_once('-') {
        if let Some(unreleased) = find_non_empty("Unreleased") {
            return ResolvedCurrentChangelog {
                matched_version: cur.to_string(),
                date: None,
                notes: unreleased.notes.clone(),
                fallback_notice: Some(format!("当前运行预发布版本 v{cur}，以下为预发布变更摘要。")),
                history: build_history(""),
            };
        }
        if let Some(base_sec) = find_non_empty(base) {
            return ResolvedCurrentChangelog {
                matched_version: base_sec.version.clone(),
                date: base_sec.date.clone(),
                notes: base_sec.notes.clone(),
                fallback_notice: Some(format!(
                    "当前运行预发布版本 v{cur}，以下展示对应 v{} 版本的变更内容。",
                    base_sec.version
                )),
                history: build_history(&base_sec.version),
            };
        }
        if let Some(latest) = parsed
            .iter()
            .find(|v| !v.notes.is_empty() && !v.version.eq_ignore_ascii_case("unreleased"))
        {
            return ResolvedCurrentChangelog {
                matched_version: latest.version.clone(),
                date: latest.date.clone(),
                notes: latest.notes.clone(),
                fallback_notice: Some(format!(
                    "当前运行预发布版本 v{cur}（未写入独立 CHANGELOG 段落），以下展示最近正式版 v{} 的更新内容；完整预发布变更可点击右侧前往 GitHub Releases 查看。",
                    latest.version
                )),
                history: build_history(&latest.version),
            };
        }
    }

    // 3. Stable version missing from CHANGELOG: check `[Unreleased]` or latest available release.
    if let Some(unreleased) = find_non_empty("Unreleased") {
        return ResolvedCurrentChangelog {
            matched_version: cur.to_string(),
            date: None,
            notes: unreleased.notes.clone(),
            fallback_notice: Some("以下为当前开发版本的未发布变更记录。".into()),
            history: build_history(""),
        };
    }
    if let Some(latest) = parsed
        .iter()
        .find(|v| !v.notes.is_empty() && !v.version.eq_ignore_ascii_case("unreleased"))
    {
        return ResolvedCurrentChangelog {
            matched_version: latest.version.clone(),
            date: latest.date.clone(),
            notes: latest.notes.clone(),
            fallback_notice: Some(format!(
                "当前版本 v{cur} 暂无独立本地条目，以下展示最近版本 v{} 的更新内容。",
                latest.version
            )),
            history: build_history(&latest.version),
        };
    }

    ResolvedCurrentChangelog {
        matched_version: cur.to_string(),
        date: None,
        notes: ParsedReleaseNotes::default(),
        fallback_notice: None,
        history: Vec::new(),
    }
}

/// 生成顶栏 OTA 提示胶囊的精简悬浮摘要（最多展示 `max_items` 条，每条限宽防撑爆气泡）。
pub(crate) fn summarize_release_notes_tooltip(markdown: &str, max_items: usize) -> Option<String> {
    let parsed = parse_release_notes(markdown);
    if parsed.is_empty() || max_items == 0 {
        return None;
    }
    let mut lines = Vec::new();
    let total = parsed.total_items();
    'outer: for sec in &parsed.sections {
        for item in &sec.items {
            if lines.len() >= max_items {
                break 'outer;
            }
            let clipped = if item.chars().count() > 54 {
                let mut head: String = item.chars().take(53).collect();
                head.push('…');
                head
            } else {
                item.clone()
            };
            lines.push(format!("• {clipped}"));
        }
    }
    if total > lines.len() {
        lines.push(format!("… 共 {total} 项更新，点击前往「关于」查看详情"));
    } else {
        lines.push("点击前往「关于」查看详情与升级".into());
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_changelog_resolves_current_package_version_with_entries() {
        let resolved = resolve_current_changelog(BUNDLED_CHANGELOG, env!("CARGO_PKG_VERSION"));
        assert!(
            !resolved.notes.is_empty(),
            "bundled CHANGELOG.md must yield non-empty notes for current version {}",
            env!("CARGO_PKG_VERSION")
        );
        assert!(
            !resolved.history.is_empty(),
            "bundled CHANGELOG.md must also expose earlier releases for optional history view"
        );
    }

    #[test]
    fn resolve_prerelease_prefers_unreleased_then_falls_back_cleanly() {
        let with_unreleased = "\
# Changelog

## [Unreleased]

### Added

- 新增「关于」设置页与版本更新说明展示。

## [0.0.8] - 2026-12-14

### Fixed

- 修复旧版本问题。
";
        let r1 = resolve_current_changelog(with_unreleased, "0.0.9-rc.4");
        assert_eq!(r1.matched_version, "0.0.9-rc.4");
        assert_eq!(r1.notes.total_items(), 1);
        assert!(r1.notes.sections[0].items[0].contains("关于"));
        assert!(r1.fallback_notice.is_some());
        assert_eq!(r1.history.len(), 1);
        assert_eq!(r1.history[0].version, "0.0.8");

        let empty_unreleased = "\
# Changelog

## [Unreleased]

## [0.0.8] - 2026-12-14

### Fixed

- 修复流式统计口径。
";
        let r2 = resolve_current_changelog(empty_unreleased, "0.0.9-rc.4");
        assert_eq!(r2.matched_version, "0.0.8");
        assert_eq!(r2.date.as_deref(), Some("2026-12-14"));
        assert_eq!(r2.notes.total_items(), 1);
        assert!(
            r2.fallback_notice
                .as_deref()
                .is_some_and(|n| n.contains("v0.0.9-rc.4") && n.contains("v0.0.8"))
        );
    }

    #[test]
    fn parse_github_release_body_prettifies_pr_links_and_extracts_compare_url() {
        let body = "\
## What's Changed
* feat(desktop): 优化供应商连接设置与诊断页并新增启停开关 by @Jorben in https://github.com/ZenAppDev/zenpie/pull/144
* feat(desktop): 重构网关服务与密钥页布局 by @Jorben in https://github.com/ZenAppDev/zenpie/pull/145

## Fixed issues

- [#111 修复毛玻璃白屏](https://github.com/ZenAppDev/zenpie/issues/111)

**Full Changelog**: https://github.com/ZenAppDev/zenpie/compare/v0.0.9-rc.2...v0.0.9-rc.3
";
        let parsed = parse_release_notes(body);
        assert_eq!(parsed.sections.len(), 2);
        assert_eq!(parsed.sections[0].title, "变更明细");
        assert_eq!(parsed.sections[0].items.len(), 2);
        assert_eq!(
            parsed.sections[0].items[0],
            "feat(desktop): 优化供应商连接设置与诊断页并新增启停开关 by @Jorben (#144)"
        );
        assert_eq!(parsed.sections[1].title, "关联修复议题");
        assert_eq!(parsed.sections[1].items[0], "#111 修复毛玻璃白屏");
        assert_eq!(
            parsed.full_changelog_url.as_deref(),
            Some("https://github.com/ZenAppDev/zenpie/compare/v0.0.9-rc.2...v0.0.9-rc.3")
        );

        let tip = summarize_release_notes_tooltip(body, 2).expect("tooltip summary");
        assert!(tip.contains("• "));
        assert!(tip.contains("共 3 项更新"));
    }

    #[test]
    fn parse_release_notes_ignores_comments_placeholders_and_link_defs() {
        let md = "\
<!-- comment -->
### Added
- TBD
- 新增 `OAuth 2.1` **自动续期** 支持

[0.0.8]: https://github.com/ZenAppDev/zenpie/compare/v0.0.7...v0.0.8
";
        let parsed = parse_release_notes(md);
        assert_eq!(parsed.sections.len(), 1);
        assert_eq!(parsed.sections[0].kind, NotesSectionKind::Added);
        assert_eq!(parsed.sections[0].title, "新增功能");
        assert_eq!(
            parsed.sections[0].items,
            vec!["新增 OAuth 2.1 自动续期 支持"]
        );
    }
}
