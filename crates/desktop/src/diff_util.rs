//! 基于 `similar`（Patience 算法）的纯 Rust 行级统一 Diff 引擎。
//!
//! 为同步确认面板提供结构化的文件差异（[`FileDiff`] / [`DiffHunk`] / [`DiffLine`]）、
//! 汇总统计（[`DiffSummary`]）以及可直接交由 `gpui_kit::component::diff::DiffFile::parse`
//! 渲染的标准统一补丁（[`to_unified_patch`]）。

use std::borrow::Cow;
use std::fmt::Write as _;

use similar::{Algorithm, Change, ChangeTag, DiffOp, TextDiff};
use zenpie_agent::{FileChange, Preview};

/// 统一 Diff 默认上下文行数（变更块前后各保留 3 行）。
pub const DEFAULT_CONTEXT_LINES: usize = 3;

/// 单行差异类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    /// 未变更的上下文行。
    Context,
    /// 新增行。
    Added,
    /// 删除行。
    Removed,
}

impl DiffLineKind {
    /// 统一 Diff 标准单字符前缀（`' '` / `'+'` / `'-'`）。
    pub const fn prefix(self) -> char {
        match self {
            Self::Context => ' ',
            Self::Added => '+',
            Self::Removed => '-',
        }
    }
}

/// 单行差异记录（1-based 行号）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// 差异类型。
    pub kind: DiffLineKind,
    /// 旧文件行号（1-based；新增行为 `None`）。
    pub old_line: Option<usize>,
    /// 新文件行号（1-based；删除行为 `None`）。
    pub new_line: Option<usize>,
    /// 去除行尾 `\r\n` / `\n` 后的行文本。
    pub text: String,
}

/// 折叠上下文后的单个连续差异块（Hunk）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    /// 旧文件起始行号（1-based；空文件纯新增时为 `0`）。
    pub old_start: usize,
    /// 旧文件覆盖行数。
    pub old_count: usize,
    /// 新文件起始行号（1-based；纯删除至空文件时为 `0`）。
    pub new_start: usize,
    /// 新文件覆盖行数。
    pub new_count: usize,
    /// 块内有序差异行。
    pub lines: Vec<DiffLine>,
}

impl DiffHunk {
    /// 渲染标准统一 Diff Hunk 头（如 `@@ -10,6 +10,8 @@`）。
    pub fn header(&self) -> String {
        format!(
            "@@ -{},{} +{},{} @@",
            self.old_start, self.old_count, self.new_start, self.new_count
        )
    }
}

/// 单个文件的变更形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChangeKind {
    /// 新建文件（变更前不存在）。
    Added,
    /// 修改已有文件。
    Modified,
    /// 删除文件（变更后不存在）。
    Deleted,
    /// 内容无差异。
    Unchanged,
}

/// 单个文件的结构化行级差异。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// 展示路径（通常为虚拟路径如 `~/.claude/settings.json`）。
    pub path: String,
    /// 文件变更形态。
    pub kind: FileChangeKind,
    /// 折叠上下文后的差异块列表。
    pub hunks: Vec<DiffHunk>,
    /// 新增总行数。
    pub lines_added: usize,
    /// 删除总行数。
    pub lines_removed: usize,
}

impl FileDiff {
    /// 是否存在实际文本或文件存在性变化。
    pub fn has_changes(&self) -> bool {
        self.kind != FileChangeKind::Unchanged
    }

    /// 渲染为标准统一 Diff 文本，便于复制、日志输出或交由 `DiffFile::parse` 渲染。
    pub fn to_unified_string(&self) -> String {
        if self.hunks.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        let old_label = if self.kind == FileChangeKind::Added {
            "/dev/null".to_string()
        } else {
            format!("a/{}", self.path)
        };
        let new_label = if self.kind == FileChangeKind::Deleted {
            "/dev/null".to_string()
        } else {
            format!("b/{}", self.path)
        };
        let _ = writeln!(out, "--- {old_label}");
        let _ = writeln!(out, "+++ {new_label}");
        for hunk in &self.hunks {
            let _ = writeln!(out, "{}", hunk.header());
            for line in &hunk.lines {
                let _ = writeln!(out, "{}{}", line.kind.prefix(), line.text);
            }
        }
        out
    }
}

/// 跨文件差异汇总统计。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiffSummary {
    /// 发生变更的文件数（不含无差异文件）。
    pub files_changed: usize,
    /// 累计新增行数。
    pub lines_added: usize,
    /// 累计删除行数。
    pub lines_removed: usize,
}

/// [`zenpie_agent::Preview`] 的完整结构化差异视图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewDiff {
    /// 所属 Agent 插件 id。
    pub agent: String,
    /// 预览摘要（确认落盘时原样回传）。
    pub digest: String,
    /// 各文件的结构化差异。
    pub files: Vec<FileDiff>,
    /// 汇总统计。
    pub summary: DiffSummary,
}

/// 将两段文本规范化并生成标准统一 Diff 补丁（Patience 算法，默认 3 行上下文）。
///
/// 输出可直接交给 `gpui_kit::component::diff::DiffFile::parse` 解析渲染；
/// 若内容无差异（含仅 `\r\n` / `\n` 换行符差异），返回空字符串。
pub fn to_unified_patch(path: &str, before: &str, after: &str) -> String {
    let old_norm = normalize_for_line_diff(before);
    let new_norm = normalize_for_line_diff(after);
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Patience)
        .diff_lines(old_norm.as_ref(), new_norm.as_ref());

    let old_header = if old_norm.is_empty() && !new_norm.is_empty() {
        "/dev/null".to_string()
    } else {
        format!("a/{path}")
    };
    let new_header = if new_norm.is_empty() && !old_norm.is_empty() {
        "/dev/null".to_string()
    } else {
        format!("b/{path}")
    };

    diff.unified_diff()
        .context_radius(DEFAULT_CONTEXT_LINES)
        .header(&old_header, &new_header)
        .to_string()
}

/// 使用默认 3 行上下文计算两段文本的结构化 [`FileDiff`]。
pub fn diff_text(path: impl Into<String>, old: &str, new: &str) -> FileDiff {
    diff_text_with_context(path, old, new, DEFAULT_CONTEXT_LINES)
}

/// 使用指定上下文行数计算两段文本的结构化 [`FileDiff`]。
pub fn diff_text_with_context(
    path: impl Into<String>,
    old: &str,
    new: &str,
    context_lines: usize,
) -> FileDiff {
    build_file_diff(path.into(), None, old, new, context_lines)
}

/// 使用默认 3 行上下文计算两段文本的折叠差异块（[`DiffHunk`]）。
pub fn diff_hunks(old: &str, new: &str) -> Vec<DiffHunk> {
    diff_hunks_with_context(old, new, DEFAULT_CONTEXT_LINES)
}

/// 使用指定上下文行数计算两段文本的折叠差异块（[`DiffHunk`]）。
pub fn diff_hunks_with_context(old: &str, new: &str, context_lines: usize) -> Vec<DiffHunk> {
    let old_norm = normalize_for_line_diff(old);
    let new_norm = normalize_for_line_diff(new);
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Patience)
        .diff_lines(old_norm.as_ref(), new_norm.as_ref());
    hunks_from_text_diff(&diff, context_lines)
}

/// 计算单条 [`FileChange`] 的结构化 [`FileDiff`]。
pub fn diff_file_change(change: &FileChange, context_lines: usize) -> FileDiff {
    let (explicit_kind, old, new) = match (change.before.as_deref(), change.after.as_deref()) {
        (None, Some(after)) => (Some(FileChangeKind::Added), "", after),
        (Some(before), None) => (Some(FileChangeKind::Deleted), before, ""),
        (Some(before), Some(after)) => (None, before, after),
        (None, None) => (Some(FileChangeKind::Unchanged), "", ""),
    };
    build_file_diff(change.path.clone(), explicit_kind, old, new, context_lines)
}

/// 将 [`zenpie_agent::Preview`] 转换为带汇总统计的 [`PreviewDiff`]（默认 3 行上下文）。
pub fn diff_preview(preview: &Preview) -> PreviewDiff {
    diff_preview_with_context(preview, DEFAULT_CONTEXT_LINES)
}

/// 将 [`zenpie_agent::Preview`] 转换为指定上下文行数的 [`PreviewDiff`]。
pub fn diff_preview_with_context(preview: &Preview, context_lines: usize) -> PreviewDiff {
    let files: Vec<FileDiff> = preview
        .changes
        .iter()
        .map(|change| diff_file_change(change, context_lines))
        .collect();
    let summary = summarize_files(&files);
    PreviewDiff {
        agent: preview.agent.clone(),
        digest: preview.digest.clone(),
        files,
        summary,
    }
}

/// 汇总一组 [`FileDiff`] 的变更文件数与增删行数。
pub fn summarize_files(files: &[FileDiff]) -> DiffSummary {
    let mut summary = DiffSummary::default();
    for file in files {
        if file.has_changes() {
            summary.files_changed += 1;
        }
        summary.lines_added += file.lines_added;
        summary.lines_removed += file.lines_removed;
    }
    summary
}

/// 计算两段文本的完整行级编辑序列（未折叠上下文，基于 Patience 算法）。
///
/// 自动规范化 `\r\n` 与 `\n`，因此仅换行符不同的相同内容不产生伪差异。
pub fn diff_lines(old: &str, new: &str) -> Vec<DiffLine> {
    let old_norm = normalize_for_line_diff(old);
    let new_norm = normalize_for_line_diff(new);
    if old_norm.is_empty() && new_norm.is_empty() {
        return Vec::new();
    }

    let diff = TextDiff::configure()
        .algorithm(Algorithm::Patience)
        .diff_lines(old_norm.as_ref(), new_norm.as_ref());

    diff.iter_all_changes().map(change_to_diff_line).collect()
}

/// 规范化文本行尾：将 `\r\n` 统一为 `\n`，并对非空文本补齐末尾 `\n`，
/// 使仅换行符或末尾空行不同的内容不产生伪行差异。
fn normalize_for_line_diff(text: &str) -> Cow<'_, str> {
    if text.is_empty() {
        return Cow::Borrowed("");
    }
    let has_crlf = text.contains("\r\n");
    let has_trailing_nl = text.ends_with('\n');
    if !has_crlf && has_trailing_nl {
        return Cow::Borrowed(text);
    }
    let mut normalized = if has_crlf {
        text.replace("\r\n", "\n")
    } else {
        text.to_owned()
    };
    if !normalized.ends_with('\n') {
        normalized.push('\n');
    }
    Cow::Owned(normalized)
}

fn strip_line_ending(line: &str) -> &str {
    let without_lf = line.strip_suffix('\n').unwrap_or(line);
    without_lf.strip_suffix('\r').unwrap_or(without_lf)
}

fn change_to_diff_line(change: Change<&str>) -> DiffLine {
    let text = strip_line_ending(change.value()).to_string();
    match change.tag() {
        ChangeTag::Equal => DiffLine {
            kind: DiffLineKind::Context,
            old_line: change.old_index().map(|i| i + 1),
            new_line: change.new_index().map(|i| i + 1),
            text,
        },
        ChangeTag::Delete => DiffLine {
            kind: DiffLineKind::Removed,
            old_line: change.old_index().map(|i| i + 1),
            new_line: None,
            text,
        },
        ChangeTag::Insert => DiffLine {
            kind: DiffLineKind::Added,
            old_line: None,
            new_line: change.new_index().map(|i| i + 1),
            text,
        },
    }
}

fn build_file_diff(
    path: String,
    explicit_kind: Option<FileChangeKind>,
    old: &str,
    new: &str,
    context_lines: usize,
) -> FileDiff {
    let old_norm = normalize_for_line_diff(old);
    let new_norm = normalize_for_line_diff(new);
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Patience)
        .diff_lines(old_norm.as_ref(), new_norm.as_ref());

    let mut lines_added = 0usize;
    let mut lines_removed = 0usize;
    for op in diff.ops() {
        match *op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete { old_len, .. } => lines_removed += old_len,
            DiffOp::Insert { new_len, .. } => lines_added += new_len,
            DiffOp::Replace {
                old_len, new_len, ..
            } => {
                lines_removed += old_len;
                lines_added += new_len;
            }
        }
    }

    let hunks = hunks_from_text_diff(&diff, context_lines);
    let kind = match explicit_kind {
        Some(k) => k,
        None if hunks.is_empty() => FileChangeKind::Unchanged,
        None => FileChangeKind::Modified,
    };

    FileDiff {
        path,
        kind,
        hunks,
        lines_added,
        lines_removed,
    }
}

fn hunks_from_text_diff(diff: &TextDiff<'_, '_, '_, str>, context_lines: usize) -> Vec<DiffHunk> {
    diff.grouped_ops(context_lines)
        .into_iter()
        .filter(|group| !group.is_empty())
        .map(|group| {
            let first = group[0];
            let last = group[group.len() - 1];
            let old_range_start = first.old_range().start;
            let old_range_end = last.old_range().end;
            let new_range_start = first.new_range().start;
            let new_range_end = last.new_range().end;

            let old_count = old_range_end.saturating_sub(old_range_start);
            let new_count = new_range_end.saturating_sub(new_range_start);
            let old_start = if old_count == 0 {
                old_range_start
            } else {
                old_range_start + 1
            };
            let new_start = if new_count == 0 {
                new_range_start
            } else {
                new_range_start + 1
            };

            let mut lines = Vec::new();
            for op in &group {
                for change in diff.iter_changes(op) {
                    lines.push(change_to_diff_line(change));
                }
            }

            DiffHunk {
                old_start,
                old_count,
                new_start,
                new_count,
                lines,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui_kit::component::diff::{DiffFile, DiffFileStatus};

    use super::*;

    fn reconstruct_old(lines: &[DiffLine]) -> Vec<String> {
        lines
            .iter()
            .filter(|l| l.kind != DiffLineKind::Added)
            .map(|l| l.text.clone())
            .collect()
    }

    fn reconstruct_new(lines: &[DiffLine]) -> Vec<String> {
        lines
            .iter()
            .filter(|l| l.kind != DiffLineKind::Removed)
            .map(|l| l.text.clone())
            .collect()
    }

    #[test]
    fn empty_and_identical_inputs_produce_no_hunks() {
        let empty = diff_text("empty.json", "", "");
        assert_eq!(empty.kind, FileChangeKind::Unchanged);
        assert!(empty.hunks.is_empty());
        assert_eq!(empty.lines_added, 0);
        assert_eq!(empty.lines_removed, 0);
        assert_eq!(empty.to_unified_string(), "");
        assert_eq!(to_unified_patch("empty.json", "", ""), "");

        let same = diff_text("same.toml", "a = 1\nb = 2\n", "a = 1\nb = 2\n");
        assert_eq!(same.kind, FileChangeKind::Unchanged);
        assert!(same.hunks.is_empty());
        assert!(!same.has_changes());
        assert_eq!(
            to_unified_patch("same.toml", "a = 1\nb = 2\n", "a = 1\nb = 2\n"),
            ""
        );
    }

    #[test]
    fn normalizes_crlf_and_lf_without_spurious_diffs() {
        let crlf_only = diff_text(
            "config.toml",
            "# head\r\nmodel = \"o3\"\r\n",
            "# head\nmodel = \"o3\"\n",
        );
        assert_eq!(crlf_only.kind, FileChangeKind::Unchanged);
        assert!(crlf_only.hunks.is_empty());
        assert_eq!(
            to_unified_patch(
                "config.toml",
                "# head\r\nmodel = \"o3\"\r\n",
                "# head\nmodel = \"o3\"\n",
            ),
            ""
        );

        let edited = diff_text(
            "config.toml",
            "line1\r\nline2\r\nline3\r\n",
            "line1\nline2-new\nline3\n",
        );
        assert_eq!(edited.kind, FileChangeKind::Modified);
        assert_eq!(edited.lines_added, 1);
        assert_eq!(edited.lines_removed, 1);
        for hunk in &edited.hunks {
            for line in &hunk.lines {
                assert!(
                    !line.text.contains('\r'),
                    "行文本不应残留 CR：{:?}",
                    line.text
                );
            }
        }
    }

    #[test]
    fn pure_addition_and_pure_deletion_set_exact_hunk_headers() {
        let added = diff_file_change(
            &FileChange {
                path: "~/.claude/skills/verify-test/SKILL.md".into(),
                real: PathBuf::from("/tmp/SKILL.md"),
                before: None,
                after: Some("# Verify\nline 2\nline 3\n".into()),
            },
            DEFAULT_CONTEXT_LINES,
        );
        assert_eq!(added.kind, FileChangeKind::Added);
        assert_eq!(added.lines_added, 3);
        assert_eq!(added.lines_removed, 0);
        assert_eq!(added.hunks.len(), 1);
        assert_eq!(added.hunks[0].header(), "@@ -0,0 +1,3 @@");
        assert!(added.to_unified_string().contains("--- /dev/null"));

        let deleted = diff_file_change(
            &FileChange {
                path: "~/.claude/skills/old/SKILL.md".into(),
                real: PathBuf::from("/tmp/old.md"),
                before: Some("old-1\nold-2\n".into()),
                after: None,
            },
            DEFAULT_CONTEXT_LINES,
        );
        assert_eq!(deleted.kind, FileChangeKind::Deleted);
        assert_eq!(deleted.lines_added, 0);
        assert_eq!(deleted.lines_removed, 2);
        assert_eq!(deleted.hunks.len(), 1);
        assert_eq!(deleted.hunks[0].header(), "@@ -1,2 +0,0 @@");
        assert!(deleted.to_unified_string().contains("+++ /dev/null"));
    }

    #[test]
    fn folds_distant_edits_into_separate_hunks_with_three_context_lines() {
        let old_lines: Vec<String> = (1..=25).map(|i| format!("line-{i:02}")).collect();
        let mut new_lines = old_lines.clone();
        new_lines[2] = "line-03-edited".into(); // 第 3 行修改
        new_lines[21] = "line-22-edited".into(); // 第 22 行修改

        let old = old_lines.join("\n");
        let new = new_lines.join("\n");
        let diff = diff_text("long.conf", &old, &new);

        assert_eq!(
            diff.hunks.len(),
            2,
            "相隔超过 6 行的改动应拆成两个独立 Hunk"
        );
        assert_eq!(diff.lines_added, 2);
        assert_eq!(diff.lines_removed, 2);

        // 第一个 Hunk：第 3 行变更，前 2 行上下文（1..=2），后 3 行上下文（4..=6）
        let h0 = &diff.hunks[0];
        assert_eq!(h0.old_start, 1);
        assert_eq!(h0.old_count, 6);
        assert_eq!(h0.new_start, 1);
        assert_eq!(h0.new_count, 6);

        // 第二个 Hunk：第 22 行变更，前 3 行（19..=21），后 3 行（23..=25）
        let h1 = &diff.hunks[1];
        assert_eq!(h1.old_start, 19);
        assert_eq!(h1.old_count, 7);
        assert_eq!(h1.new_start, 19);
        assert_eq!(h1.new_count, 7);
    }

    #[test]
    fn merges_nearby_edits_within_double_context_into_one_hunk() {
        let old_lines: Vec<String> = (1..=15).map(|i| format!("row-{i}")).collect();
        let mut new_lines = old_lines.clone();
        new_lines[2] = "row-3-a".into();
        new_lines[7] = "row-8-b".into(); // 中间仅隔 4 行（<= 2*3），应合并为一个 Hunk

        let diff = diff_text("merged.conf", &old_lines.join("\n"), &new_lines.join("\n"));
        assert_eq!(diff.hunks.len(), 1);
        assert_eq!(diff.lines_added, 2);
        assert_eq!(diff.lines_removed, 2);
    }

    #[test]
    fn diff_lines_roundtrip_property_holds_across_complex_mutations() {
        let cases = [
            ("a\nb\nc\nd\ne", "a\nx\nc\ny\nz\ne"),
            ("1\n2\n3", "3\n2\n1"),
            (
                "{\n  \"a\": 1,\n  \"b\": 2\n}",
                "{\n  \"a\": 1,\n  \"c\": 3,\n  \"b\": 2,\n  \"d\": 4\n}",
            ),
            ("alpha\nbeta\ngamma", "delta\nepsilon"),
            ("single", "single\nextra"),
            (
                "中文第一行\n第二行 🚀\n第三行",
                "中文第一行\n第二行-已改 🚀\n新增行\n第三行",
            ),
        ];

        for (old, new) in cases {
            let lines = diff_lines(old, new);
            let expected_old: Vec<String> = old.lines().map(ToString::to_string).collect();
            let expected_new: Vec<String> = new.lines().map(ToString::to_string).collect();
            assert_eq!(reconstruct_old(&lines), expected_old);
            assert_eq!(reconstruct_new(&lines), expected_new);

            // 验证 1-based 行号严格单调递增
            let mut next_old = 1usize;
            let mut next_new = 1usize;
            for line in &lines {
                match line.kind {
                    DiffLineKind::Context => {
                        assert_eq!(line.old_line, Some(next_old));
                        assert_eq!(line.new_line, Some(next_new));
                        next_old += 1;
                        next_new += 1;
                    }
                    DiffLineKind::Removed => {
                        assert_eq!(line.old_line, Some(next_old));
                        assert_eq!(line.new_line, None);
                        next_old += 1;
                    }
                    DiffLineKind::Added => {
                        assert_eq!(line.old_line, None);
                        assert_eq!(line.new_line, Some(next_new));
                        next_new += 1;
                    }
                }
            }
        }
    }

    #[test]
    fn to_unified_patch_roundtrips_through_gpui_diff_file_parser() {
        // 1. 修改已有 JSON 文件
        let modified_patch = to_unified_patch(
            "~/.claude.json",
            "{\n  \"mcpServers\": {\n    \"old\": {}\n  }\n}\n",
            "{\n  \"mcpServers\": {\n    \"zenpie\": { \"url\": \"http://127.0.0.1:3625/mcp\" }\n  }\n}\n",
        );
        let parsed_mod = DiffFile::parse(&modified_patch).expect("parse modified patch");
        assert_eq!(parsed_mod.len(), 1);
        assert_eq!(parsed_mod[0].path().as_ref(), "~/.claude.json");
        assert_eq!(parsed_mod[0].status(), DiffFileStatus::Modified);
        assert_eq!(parsed_mod[0].additions(), 1);
        assert_eq!(parsed_mod[0].deletions(), 1);

        // 2. 新建文件（/dev/null -> b/path）
        let added_patch = to_unified_patch(
            "~/.claude/skills/verify-test/SKILL.md",
            "",
            "# verify-test\nRun cargo test.\n",
        );
        let parsed_add = DiffFile::parse(&added_patch).expect("parse added patch");
        assert_eq!(parsed_add.len(), 1);
        assert_eq!(
            parsed_add[0].path().as_ref(),
            "~/.claude/skills/verify-test/SKILL.md"
        );
        assert_eq!(parsed_add[0].status(), DiffFileStatus::Added);
        assert_eq!(parsed_add[0].additions(), 2);
        assert_eq!(parsed_add[0].deletions(), 0);

        // 3. 删除文件（a/path -> /dev/null）
        let deleted_patch = to_unified_patch(
            "~/.claude/skills/legacy/SKILL.md",
            "# legacy\nremove me\n",
            "",
        );
        let parsed_del = DiffFile::parse(&deleted_patch).expect("parse deleted patch");
        assert_eq!(parsed_del.len(), 1);
        assert_eq!(
            parsed_del[0].path().as_ref(),
            "~/.claude/skills/legacy/SKILL.md"
        );
        assert_eq!(parsed_del[0].status(), DiffFileStatus::Deleted);
        assert_eq!(parsed_del[0].additions(), 0);
        assert_eq!(parsed_del[0].deletions(), 2);

        // 4. 无差异文件返回空补丁，解析得到 0 个 DiffFile
        let unchanged_patch = to_unified_patch("~/.claude/CLAUDE.md", "# Rules\n", "# Rules\n");
        assert!(unchanged_patch.is_empty());
        assert!(
            DiffFile::parse(&unchanged_patch)
                .expect("parse empty patch")
                .is_empty()
        );
    }

    #[test]
    fn diff_preview_aggregates_summary_accurately() {
        let preview = Preview {
            agent: "agent-claude".into(),
            digest: "sha256-demo-001".into(),
            changes: vec![
                FileChange {
                    path: "~/.claude.json".into(),
                    real: PathBuf::from("/home/demo/.claude.json"),
                    before: Some("{\n  \"mcpServers\": {}\n}\n".into()),
                    after: Some(
                        "{\n  \"mcpServers\": {\n    \"zenpie\": { \"url\": \"http://127.0.0.1:3625/mcp\" }\n  }\n}\n"
                            .into(),
                    ),
                },
                FileChange {
                    path: "~/.claude/CLAUDE.md".into(),
                    real: PathBuf::from("/home/demo/.claude/CLAUDE.md"),
                    before: Some("# Rules\n".into()),
                    after: Some("# Rules\n".into()),
                },
                FileChange {
                    path: "~/.claude/skills/verify-test/SKILL.md".into(),
                    real: PathBuf::from("/home/demo/.claude/skills/verify-test/SKILL.md"),
                    before: None,
                    after: Some("# verify-test\nRun cargo test.\n".into()),
                },
            ],
        };

        let result = diff_preview(&preview);
        assert_eq!(result.agent, "agent-claude");
        assert_eq!(result.digest, "sha256-demo-001");
        assert_eq!(result.files.len(), 3);
        assert_eq!(result.summary.files_changed, 2);
        assert_eq!(result.summary.lines_added, 5);
        assert_eq!(result.summary.lines_removed, 1);
    }
}
