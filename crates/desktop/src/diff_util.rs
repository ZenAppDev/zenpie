//! 纯 Rust 行级统一 Diff 引擎（Myers 算法，零额外外部依赖）。
//!
//! 为同步确认面板提供结构化的文件差异（[`FileDiff`] / [`DiffHunk`] / [`DiffLine`]）与汇总统计
//! （[`DiffSummary`]），可直接消费任意 `(old, new)` 文本对或 [`zenpie_agent::Preview`]。

use std::fmt::Write as _;

use zenpie_agent::{FileChange, Preview};

/// 统一 Diff 默认上下文行数（变更块前后各保留 3 行）。
pub const DEFAULT_CONTEXT_LINES: usize = 3;

/// Myers 算法单次追踪的安全编辑距离上限；超出时自动退化为整块删增，防止极端大文件内存膨胀。
const MAX_MYERS_EDIT_DISTANCE: usize = 2048;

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

    /// 渲染为标准统一 Diff 文本，便于复制或诊断日志输出。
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
    let lines = diff_lines(old, new);
    build_file_diff(path.into(), None, &lines, context_lines)
}

/// 使用默认 3 行上下文计算两段文本的折叠差异块（[`DiffHunk`]）。
pub fn diff_hunks(old: &str, new: &str) -> Vec<DiffHunk> {
    diff_hunks_with_context(old, new, DEFAULT_CONTEXT_LINES)
}

/// 使用指定上下文行数计算两段文本的折叠差异块（[`DiffHunk`]）。
pub fn diff_hunks_with_context(old: &str, new: &str, context_lines: usize) -> Vec<DiffHunk> {
    let lines = diff_lines(old, new);
    fold_hunks(&lines, context_lines)
}

/// 计算单条 [`FileChange`] 的结构化 [`FileDiff`]。
pub fn diff_file_change(change: &FileChange, context_lines: usize) -> FileDiff {
    let (explicit_kind, old, new) = match (change.before.as_deref(), change.after.as_deref()) {
        (None, Some(after)) => (Some(FileChangeKind::Added), "", after),
        (Some(before), None) => (Some(FileChangeKind::Deleted), before, ""),
        (Some(before), Some(after)) => (None, before, after),
        (None, None) => (Some(FileChangeKind::Unchanged), "", ""),
    };
    let lines = diff_lines(old, new);
    build_file_diff(change.path.clone(), explicit_kind, &lines, context_lines)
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

/// 计算两段文本的完整行级编辑序列（未折叠上下文）。
///
/// 自动规范化 `\r\n` 与 `\n`，因此仅换行符不同的相同内容不产生伪差异。
pub fn diff_lines(old: &str, new: &str) -> Vec<DiffLine> {
    let old_lines = split_normalized_lines(old);
    let new_lines = split_normalized_lines(new);

    if old_lines.is_empty() && new_lines.is_empty() {
        return Vec::new();
    }

    // 先剥离公共前后缀，使相同文件或局部小改动达到 O(N) 线性时间。
    let prefix = old_lines
        .iter()
        .zip(new_lines.iter())
        .take_while(|(a, b)| a == b)
        .count();

    let old_rem = old_lines.len() - prefix;
    let new_rem = new_lines.len() - prefix;
    let suffix = old_lines[prefix..]
        .iter()
        .rev()
        .zip(new_lines[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count()
        .min(old_rem)
        .min(new_rem);

    let old_mid_end = old_lines.len() - suffix;
    let new_mid_end = new_lines.len() - suffix;

    let mut out = Vec::with_capacity(old_lines.len().max(new_lines.len()));

    for (i, &line) in old_lines.iter().enumerate().take(prefix) {
        out.push(DiffLine {
            kind: DiffLineKind::Context,
            old_line: Some(i + 1),
            new_line: Some(i + 1),
            text: line.to_string(),
        });
    }

    let old_mid = &old_lines[prefix..old_mid_end];
    let new_mid = &new_lines[prefix..new_mid_end];

    let mid_ops = myers_diff(old_mid, new_mid);
    let mut old_no = prefix + 1;
    let mut new_no = prefix + 1;

    for op in mid_ops {
        match op {
            EditOp::Equal(a_idx) => {
                out.push(DiffLine {
                    kind: DiffLineKind::Context,
                    old_line: Some(old_no),
                    new_line: Some(new_no),
                    text: old_mid[a_idx].to_string(),
                });
                old_no += 1;
                new_no += 1;
            }
            EditOp::Delete(a_idx) => {
                out.push(DiffLine {
                    kind: DiffLineKind::Removed,
                    old_line: Some(old_no),
                    new_line: None,
                    text: old_mid[a_idx].to_string(),
                });
                old_no += 1;
            }
            EditOp::Insert(b_idx) => {
                out.push(DiffLine {
                    kind: DiffLineKind::Added,
                    old_line: None,
                    new_line: Some(new_no),
                    text: new_mid[b_idx].to_string(),
                });
                new_no += 1;
            }
        }
    }

    for i in 0..suffix {
        out.push(DiffLine {
            kind: DiffLineKind::Context,
            old_line: Some(old_mid_end + i + 1),
            new_line: Some(new_mid_end + i + 1),
            text: old_lines[old_mid_end + i].to_string(),
        });
    }

    out
}

fn split_normalized_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.lines().collect()
}

fn build_file_diff(
    path: String,
    explicit_kind: Option<FileChangeKind>,
    lines: &[DiffLine],
    context_lines: usize,
) -> FileDiff {
    let mut lines_added = 0usize;
    let mut lines_removed = 0usize;
    for line in lines {
        match line.kind {
            DiffLineKind::Added => lines_added += 1,
            DiffLineKind::Removed => lines_removed += 1,
            DiffLineKind::Context => {}
        }
    }
    let hunks = fold_hunks(lines, context_lines);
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

fn fold_hunks(lines: &[DiffLine], context_lines: usize) -> Vec<DiffHunk> {
    if lines.is_empty() {
        return Vec::new();
    }

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if line.kind == DiffLineKind::Context {
            continue;
        }
        let start = idx.saturating_sub(context_lines);
        let end = (idx + context_lines).min(lines.len() - 1);
        if let Some(last) = ranges.last_mut()
            && start <= last.1 + 1
        {
            last.1 = last.1.max(end);
            continue;
        }
        ranges.push((start, end));
    }

    let mut hunks = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        let slice = lines[start..=end].to_vec();
        let old_count = slice
            .iter()
            .filter(|l| l.kind != DiffLineKind::Added)
            .count();
        let new_count = slice
            .iter()
            .filter(|l| l.kind != DiffLineKind::Removed)
            .count();

        let old_start = if old_count == 0 {
            preceding_old_line(lines, start)
        } else {
            slice.iter().find_map(|l| l.old_line).unwrap_or(1)
        };
        let new_start = if new_count == 0 {
            preceding_new_line(lines, start)
        } else {
            slice.iter().find_map(|l| l.new_line).unwrap_or(1)
        };

        hunks.push(DiffHunk {
            old_start,
            old_count,
            new_start,
            new_count,
            lines: slice,
        });
    }

    hunks
}

fn preceding_old_line(lines: &[DiffLine], start: usize) -> usize {
    lines[..start]
        .iter()
        .rev()
        .find_map(|l| l.old_line)
        .unwrap_or(0)
}

fn preceding_new_line(lines: &[DiffLine], start: usize) -> usize {
    lines[..start]
        .iter()
        .rev()
        .find_map(|l| l.new_line)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditOp {
    Equal(usize),
    Delete(usize),
    Insert(usize),
}

/// Myers O((N+M)D) 最短编辑脚本算法（仅保留每步活跃对角线窗口以降低内存占用）。
fn myers_diff(a: &[&str], b: &[&str]) -> Vec<EditOp> {
    let n = a.len();
    let m = b.len();

    if n == 0 {
        return (0..m).map(EditOp::Insert).collect();
    }
    if m == 0 {
        return (0..n).map(EditOp::Delete).collect();
    }

    let max = n + m;
    let limit = max.min(MAX_MYERS_EDIT_DISTANCE);
    let offset = limit as isize;
    let mut v = vec![0usize; 2 * limit + 1];
    // trace[d] 保存进入第 d 步之前的 v[-prev..=prev] 快照（仅 d >= 1 时有意义）。
    let mut trace: Vec<Vec<usize>> = Vec::new();

    for d in 0..=limit {
        let d_i = d as isize;
        if d > 0 {
            let prev = d - 1;
            let lo = (offset - prev as isize) as usize;
            let hi = (offset + prev as isize) as usize;
            trace.push(v[lo..=hi].to_vec());
        } else {
            trace.push(Vec::new());
        }

        let mut k = -d_i;
        while k <= d_i {
            let k_idx = (k + offset) as usize;
            let mut x = if d == 0 {
                0
            } else if k == -d_i || (k != d_i && v[k_idx - 1] < v[k_idx + 1]) {
                v[k_idx + 1]
            } else {
                v[k_idx - 1] + 1
            };

            let y_signed = x as isize - k;
            if y_signed >= 0 {
                let mut y = y_signed as usize;
                while x < n && y < m && a[x] == b[y] {
                    x += 1;
                    y += 1;
                }
                v[k_idx] = x;
                if x == n && y == m {
                    return backtrack_myers(&trace, n, m, d);
                }
            } else {
                v[k_idx] = x;
            }
            k += 2;
        }
    }

    // 超出编辑距离安全上限时，回退为整块删旧增新，保证确定性与有界内存。
    let mut fallback = Vec::with_capacity(n + m);
    for i in 0..n {
        fallback.push(EditOp::Delete(i));
    }
    for j in 0..m {
        fallback.push(EditOp::Insert(j));
    }
    fallback
}

fn backtrack_myers(trace: &[Vec<usize>], n: usize, m: usize, final_d: usize) -> Vec<EditOp> {
    let mut ops = Vec::with_capacity(n + m);
    let mut x = n;
    let mut y = m;

    for d in (1..=final_d).rev() {
        let prev_v = &trace[d];
        let prev_radius = (d - 1) as isize;
        let d_i = d as isize;
        let k = x as isize - y as isize;

        let read_prev = |diag: isize| -> usize {
            let idx = (diag + prev_radius) as usize;
            prev_v.get(idx).copied().unwrap_or(0)
        };

        let prev_k = if k == -d_i || (k != d_i && read_prev(k - 1) < read_prev(k + 1)) {
            k + 1
        } else {
            k - 1
        };

        let prev_x = read_prev(prev_k);
        let prev_y = (prev_x as isize - prev_k).max(0) as usize;

        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            ops.push(EditOp::Equal(x));
        }

        if x == prev_x && y > prev_y {
            y -= 1;
            ops.push(EditOp::Insert(y));
        } else if x > prev_x && y == prev_y {
            x -= 1;
            ops.push(EditOp::Delete(x));
        }
    }

    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        ops.push(EditOp::Equal(x));
    }

    ops.reverse();
    ops
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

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

        let same = diff_text("same.toml", "a = 1\nb = 2\n", "a = 1\nb = 2\n");
        assert_eq!(same.kind, FileChangeKind::Unchanged);
        assert!(same.hunks.is_empty());
        assert!(!same.has_changes());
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
