use std::sync::OnceLock;

pub const BUNDLED_CHANGELOG: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../CHANGELOG.md"
));

pub fn current_version_changelog() -> &'static ResolvedCurrentChangelog {
    static CACHE: OnceLock<ResolvedCurrentChangelog> = OnceLock::new();
    CACHE.get_or_init(|| resolve_current_changelog(BUNDLED_CHANGELOG, env!("CARGO_PKG_VERSION")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotesSectionKind {
    Added,
    Changed,
    Fixed,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotesSection {
    pub kind: NotesSectionKind,
    pub title: String,
    pub items: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedReleaseNotes {
    pub sections: Vec<NotesSection>,
    pub full_changelog_url: Option<String>,
}

impl ParsedReleaseNotes {
    pub fn total_items(&self) -> usize {
        self.sections.iter().map(|s| s.items.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.total_items() == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogVersion {
    pub version: String,
    pub date: Option<String>,
    pub notes: ParsedReleaseNotes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCurrentChangelog {
    pub matched_version: String,
    pub date: Option<String>,
    pub notes: ParsedReleaseNotes,
    pub fallback_notice: Option<String>,
    pub history: Vec<ChangelogVersion>,
}

const DOWNLOADS_START_MARKER: &str = "<!-- zenpie-downloads:start -->";
const DOWNLOADS_END_MARKER: &str = "<!-- zenpie-downloads:end -->";

pub fn strip_downloads_block(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find(DOWNLOADS_START_MARKER) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + DOWNLOADS_START_MARKER.len()..];
        if let Some(end) = after_open.find(DOWNLOADS_END_MARKER) {
            rest = &after_open[end + DOWNLOADS_END_MARKER.len()..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

pub fn strip_html_comments(raw: &str) -> String {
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

pub fn is_link_reference_def(trimmed: &str) -> bool {
    if !trimmed.starts_with('[') {
        return false;
    }
    let Some(close) = trimmed.find("]:") else {
        return false;
    };
    close > 1 && trimmed[close + 2..].trim_start().starts_with("http")
}

pub fn is_placeholder_item(item: &str) -> bool {
    let lower = item.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "" | "-" | "none" | "n/a" | "tbd" | "todo" | "无"
    )
}

pub fn extract_full_changelog_url(trimmed: &str) -> Option<String> {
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

pub fn classify_heading(raw: &str) -> (NotesSectionKind, String) {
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

pub fn clean_inline_markdown(raw: &str) -> String {
    let mut s = raw.trim().to_string();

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

    unlinked
        .replace("**", "")
        .replace('`', "")
        .trim()
        .to_string()
}

pub fn parse_release_notes(markdown: &str) -> ParsedReleaseNotes {
    let cleaned = strip_html_comments(&strip_downloads_block(markdown));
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
        if trimmed.is_empty()
            || is_link_reference_def(trimmed)
            || (trimmed.starts_with('|') && trimmed.ends_with('|'))
        {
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

pub fn parse_changelog_heading(line: &str) -> Option<(String, Option<String>)> {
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

pub fn parse_changelog(md: &str) -> Vec<ChangelogVersion> {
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

pub fn resolve_current_changelog(md: &str, current_version: &str) -> ResolvedCurrentChangelog {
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

    if let Some(exact) = find_non_empty(cur) {
        return ResolvedCurrentChangelog {
            matched_version: exact.version.clone(),
            date: exact.date.clone(),
            notes: exact.notes.clone(),
            fallback_notice: None,
            history: build_history(&exact.version),
        };
    }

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
