//! 纯 Rust 零外部依赖的 YAML 块映射保格式编辑器。
//!
//! 专用于 Agent 本地 YAML 配置文件：
//! - 保留未改动行的注释、缩进、键顺序、UTF-8 BOM、LF/CRLF 与尾换行；
//! - 兼容 JSON 形态的 YAML（YAML 1.2 超集）、文档分隔符 `---`/`...`、流式映射 `{...}` 与块级序列/标量；
//! - 严禁重复键、Tab 缩进、多文档流与非映射父节点类型冲突；
//! - 删除嵌套映射的最后一个子键时写回 `{}`，避免生成 `null` 破坏严格 Schema（如 `providers: {}`）。

mod format;
mod parse;

use std::collections::HashSet;

use serde_json::Value;
use thiserror::Error;

use self::format::{
    build_nested_value, format_comment_suffix, format_inline_value, format_yaml_key,
    is_inline_yaml_value, render_entry, render_entry_with_prefix, render_object_entries,
};
use self::parse::{
    check_no_tab_indent, flow_bracket_balance, is_blank_or_comment, is_block_scalar_header,
    is_sequence_item, parse_flow_mapping, parse_mapping_line, strip_inline_comment,
};
use super::{JsoncEditError, edit_jsonc};

/// YAML 保格式编辑错误。
#[derive(Debug, Error)]
pub enum YamlEditError {
    #[error("无法解析 YAML 文档：{0}")]
    Parse(String),
    #[error("配置键路径为空")]
    EmptyPath,
    #[error("已有键 {0} 与计划期望的映射类型冲突")]
    Conflict(String),
    #[error("配置中存在重复键 {0}")]
    DuplicateKey(String),
}

/// 一个块映射条目在 `lines` 中的范围 `[start, end)`。
struct EntrySpan {
    key: String,
    start: usize,
    end: usize,
}

/// 当前递归遍历所在映射块的范围与缩进上下文。
struct MapScope {
    start: usize,
    end: usize,
    parent_line: Option<usize>,
    indent: usize,
    indent_step: usize,
}

/// 在内存中设置或删除一个 YAML 键。路径的每一段都是字面键名。
/// `None` 表示删除；缺失的父映射只在写入新值时创建。
pub fn edit_yaml(
    text: &str,
    keys: &[String],
    replacement: Option<&Value>,
) -> Result<String, YamlEditError> {
    if keys.is_empty() {
        return Err(YamlEditError::EmptyPath);
    }

    let has_bom = text.starts_with('\u{feff}');
    let without_bom = text.strip_prefix('\u{feff}').unwrap_or(text);
    let crlf = without_bom
        .split_once('\n')
        .is_some_and(|(line, _)| line.ends_with('\r'));
    let had_trailing_newline = without_bom.ends_with('\n');
    let normalized = without_bom.replace("\r\n", "\n");

    // YAML 1.2 是 JSON 的超集：若文档根本身为非空 JSON 对象，直接复用 JSONC CST 编辑以保原格式。
    if is_json_object_root(&normalized) {
        return edit_jsonc(text, keys, replacement).map_err(|err| match err {
            JsoncEditError::EmptyPath => YamlEditError::EmptyPath,
            JsoncEditError::ExpectedObject(k) => YamlEditError::Conflict(k),
            JsoncEditError::DuplicateKey(k) => YamlEditError::DuplicateKey(k),
            JsoncEditError::Parse(msg) => YamlEditError::Parse(msg),
        });
    }

    let was_blank = normalized.trim().is_empty();
    let mut lines: Vec<String> = if was_blank {
        Vec::new()
    } else {
        normalized.lines().map(ToString::to_string).collect()
    };

    let (doc_start, mut doc_end) = locate_single_document(&lines)?;
    // 兼容根级流式映射（如 `{}`、`{a: 1}`、`# header\n{}\n` 或跨行 `{\n  a: 1\n}`）
    if let Some(updated_end) =
        maybe_expand_root_flow_mapping(&mut lines, doc_start, doc_end, keys, replacement)?
    {
        doc_end = updated_end;
    } else if doc_start < doc_end
        && lines[doc_start..doc_end]
            .iter()
            .find(|l| !is_blank_or_comment(l))
            .is_some_and(|l| strip_inline_comment(l).trim().starts_with('{'))
    {
        return Ok(text.to_string());
    }
    let indent_step = detect_indent_step(&lines[doc_start..doc_end]);
    let root = MapScope {
        start: doc_start,
        end: doc_end,
        parent_line: None,
        indent: 0,
        indent_step,
    };

    let changed = edit_mapping_range(&mut lines, &root, keys, replacement)?;
    if !changed {
        return Ok(text.to_string());
    }

    let mut rendered = lines.join("\n");
    if !lines.is_empty() && (had_trailing_newline || was_blank) {
        rendered.push('\n');
    }
    if crlf {
        rendered = rendered.replace('\n', "\r\n");
    }
    if has_bom {
        rendered.insert(0, '\u{feff}');
    }
    Ok(rendered)
}

fn is_json_object_root(normalized: &str) -> bool {
    let trimmed = normalized.trim();
    trimmed.starts_with('{')
        && trimmed.ends_with('}')
        && trimmed[1..trimmed.len() - 1].trim().starts_with('"')
        && serde_json::from_str::<Value>(trimmed).is_ok()
}

/// 若文档根本身为 YAML 流式映射（`{}` / `{a: 1}` / 跨行 `{...}`），展开为块映射以便就地编辑。
/// 返回 `Ok(None)` 表示无需展开且本次删除为空操作（应保持原文不动）。
fn maybe_expand_root_flow_mapping(
    lines: &mut Vec<String>,
    doc_start: usize,
    doc_end: usize,
    keys: &[String],
    replacement: Option<&Value>,
) -> Result<Option<usize>, YamlEditError> {
    let Some(first_idx) = (doc_start..doc_end).find(|&i| !is_blank_or_comment(&lines[i])) else {
        return Ok(Some(doc_end));
    };
    let first_clean = strip_inline_comment(&lines[first_idx]).trim();
    if !first_clean.starts_with('{') {
        return Ok(Some(doc_end));
    }

    let mut combined = first_clean.to_string();
    let mut balance = flow_bracket_balance(first_clean);
    if balance < 0 {
        return Err(YamlEditError::Parse(format!(
            "第 {} 行根级流式映射括号不匹配",
            first_idx + 1
        )));
    }
    let mut flow_end = first_idx + 1;
    while balance > 0 && flow_end < doc_end {
        check_no_tab_indent(&lines[flow_end], flow_end)?;
        let clean = strip_inline_comment(&lines[flow_end]).trim();
        if !clean.is_empty() {
            combined.push(' ');
            combined.push_str(clean);
            balance += flow_bracket_balance(clean);
            if balance < 0 {
                return Err(YamlEditError::Parse(format!(
                    "第 {} 行根级流式映射括号不匹配",
                    flow_end + 1
                )));
            }
        }
        flow_end += 1;
    }
    if balance != 0 || !combined.ends_with('}') {
        return Err(YamlEditError::Parse(format!(
            "第 {} 行根级流式映射未闭合",
            first_idx + 1
        )));
    }
    for (idx, line) in lines.iter().enumerate().take(doc_end).skip(flow_end) {
        if !is_blank_or_comment(line) {
            return Err(YamlEditError::Parse(format!(
                "第 {} 行根级流式映射后存在多余内容",
                idx + 1
            )));
        }
    }

    let flow_entries = parse_flow_mapping(&combined, first_idx)?;
    if replacement.is_none()
        && (flow_entries.is_empty()
            || (keys.len() == 1 && !flow_entries.iter().any(|(k, _)| k == &keys[0])))
    {
        return Ok(None);
    }

    let expanded: Vec<String> = flow_entries
        .into_iter()
        .map(|(k, raw_v)| {
            let trimmed_v = raw_v.trim();
            if trimmed_v.is_empty() {
                format!("{}: null", format_yaml_key(&k))
            } else {
                format!("{}: {trimmed_v}", format_yaml_key(&k))
            }
        })
        .collect();
    let old_len = flow_end - first_idx;
    let new_len = expanded.len();
    lines.splice(first_idx..flow_end, expanded);
    Ok(Some(doc_end + new_len - old_len))
}

/// 定位单文档的起止行 `[start, end)`，跳过开头的 `---` 与结尾的 `...`，拒绝多文档流。
fn locate_single_document(lines: &[String]) -> Result<(usize, usize), YamlEditError> {
    let mut start = 0;
    let mut saw_doc_start = false;

    for (idx, line) in lines.iter().enumerate() {
        if is_blank_or_comment(line) {
            continue;
        }
        if is_doc_start_marker(line) {
            if saw_doc_start {
                return Err(YamlEditError::Parse("不支持多文档 YAML 流".into()));
            }
            saw_doc_start = true;
            start = idx + 1;
            continue;
        }
        break;
    }

    let mut end = lines.len();
    for (idx, line) in lines.iter().enumerate().skip(start) {
        if is_blank_or_comment(line) {
            continue;
        }
        if is_doc_start_marker(line) {
            return Err(YamlEditError::Parse("不支持多文档 YAML 流".into()));
        }
        if is_doc_end_marker(line) {
            end = idx;
            for tail in lines.iter().skip(idx + 1) {
                if !is_blank_or_comment(tail) {
                    return Err(YamlEditError::Parse(
                        "文档结束符 `...` 后存在多余内容".into(),
                    ));
                }
            }
            break;
        }
    }

    Ok((start, end))
}

fn is_doc_start_marker(line: &str) -> bool {
    strip_inline_comment(line).trim_end() == "---"
}

fn is_doc_end_marker(line: &str) -> bool {
    strip_inline_comment(line).trim_end() == "..."
}

fn detect_indent_step(lines: &[String]) -> usize {
    let mut prev_indent = 0usize;
    for line in lines {
        if is_blank_or_comment(line) {
            continue;
        }
        let spaces = line.bytes().take_while(|&b| b == b' ').count();
        if spaces > prev_indent {
            let diff = spaces - prev_indent;
            if (2..=4).contains(&diff) {
                return diff;
            }
        }
        prev_indent = spaces;
    }
    2
}

/// 在给定映射作用域内编辑指定键路径；返回 `Ok(true)` 表示 `lines` 发生了修改。
fn edit_mapping_range(
    lines: &mut Vec<String>,
    scope: &MapScope,
    keys: &[String],
    replacement: Option<&Value>,
) -> Result<bool, YamlEditError> {
    let (target_key, rest_keys) = keys.split_first().ok_or(YamlEditError::EmptyPath)?;
    let entries = scan_block_mapping(lines, scope.start, scope.end, scope.indent)?;

    let mut matched: Option<usize> = None;
    for (idx, entry) in entries.iter().enumerate() {
        if entry.key == *target_key {
            if matched.is_some() {
                return Err(YamlEditError::DuplicateKey(target_key.clone()));
            }
            matched = Some(idx);
        }
    }

    if rest_keys.is_empty() {
        return apply_leaf_edit(lines, scope, &entries, matched, target_key, replacement);
    }

    // 中间父键：缺失时按需创建嵌套映射
    let Some(entry_idx) = matched else {
        if replacement.is_none() {
            return Ok(false);
        }
        let nested = build_nested_value(rest_keys, replacement);
        let new_lines = render_entry(target_key, &nested, scope.indent, scope.indent_step);
        let insert_at = insertion_point(lines, scope.start, scope.end, &entries);
        lines.splice(insert_at..insert_at, new_lines);
        return Ok(true);
    };

    let entry = &entries[entry_idx];
    let parsed = parse_mapping_line(&lines[entry.start], entry.start)?;
    let inline = parsed.inline_value;

    // 情况 1：父键使用单行流式映射（如 `providers: {}` 或 `modelRoles: { smol: fast }`）
    if inline.starts_with('{') {
        return edit_flow_parent(lines, entry, scope, rest_keys, replacement);
    }

    // 情况 2：父键有非空行内值（标量 / 流式数组 / 块标量），除显式 null/~ 外均为类型冲突
    if !inline.is_empty() {
        if inline == "null" || inline == "~" {
            if replacement.is_none() {
                return Ok(false);
            }
            let header = format!(
                "{}{}",
                parsed.key_prefix,
                format_comment_suffix(parsed.trailing_comment)
            );
            let child_indent = scope.indent + scope.indent_step;
            let nested = build_nested_value(rest_keys, replacement);
            let mut block = Vec::new();
            block.push(header);
            block.extend(render_object_entries(
                nested.as_object(),
                child_indent,
                scope.indent_step,
            ));
            lines.splice(entry.start..entry.end, block);
            return Ok(true);
        }
        return Err(YamlEditError::Conflict(target_key.clone()));
    }

    // 情况 3：父键行内为空，检查其后续子块
    let child_start = entry.start + 1;
    let child_end = entry.end;
    let Some((first_idx, first_indent)) = first_content_line(lines, child_start, child_end)? else {
        if replacement.is_none() {
            return Ok(false);
        }
        let child_indent = scope.indent + scope.indent_step;
        let nested = build_nested_value(rest_keys, replacement);
        let new_lines = render_object_entries(nested.as_object(), child_indent, scope.indent_step);
        lines.splice(child_end..child_end, new_lines);
        return Ok(true);
    };

    if first_indent <= scope.indent || is_sequence_item(lines[first_idx].trim_start()) {
        return Err(YamlEditError::Conflict(target_key.clone()));
    }

    let child_scope = MapScope {
        start: child_start,
        end: child_end,
        parent_line: Some(entry.start),
        indent: first_indent,
        indent_step: scope.indent_step,
    };
    edit_mapping_range(lines, &child_scope, rest_keys, replacement)
}

fn edit_flow_parent(
    lines: &mut Vec<String>,
    entry: &EntrySpan,
    scope: &MapScope,
    rest_keys: &[String],
    replacement: Option<&Value>,
) -> Result<bool, YamlEditError> {
    let (header, flow_entries) = {
        let parsed = parse_mapping_line(&lines[entry.start], entry.start)?;
        let mut combined = parsed.inline_value.to_string();
        for extra in lines.iter().take(entry.end).skip(entry.start + 1) {
            let clean = strip_inline_comment(extra).trim();
            if !clean.is_empty() {
                combined.push(' ');
                combined.push_str(clean);
            }
        }
        if !combined.ends_with('}') {
            return Err(YamlEditError::Parse(format!(
                "第 {} 行流式映射未闭合",
                entry.start + 1
            )));
        }
        let header = format!(
            "{}{}",
            parsed.key_prefix,
            format_comment_suffix(parsed.trailing_comment)
        );
        let flow_entries = parse_flow_mapping(&combined, entry.start)?;
        (header, flow_entries)
    };
    let child_indent = scope.indent + scope.indent_step;

    if flow_entries.is_empty() {
        if replacement.is_none() {
            return Ok(false);
        }
        let nested = build_nested_value(rest_keys, replacement);
        let mut block = Vec::with_capacity(4);
        block.push(header);
        block.extend(render_object_entries(
            nested.as_object(),
            child_indent,
            scope.indent_step,
        ));
        lines.splice(entry.start..entry.end, block);
        return Ok(true);
    }

    if replacement.is_none() && !flow_entries.iter().any(|(k, _)| k == &rest_keys[0]) {
        return Ok(false);
    }
    let mut expanded = Vec::with_capacity(flow_entries.len() + 1);
    expanded.push(header);
    for (k, raw_v) in flow_entries {
        let trimmed_v = raw_v.trim();
        if trimmed_v.is_empty() {
            expanded.push(format!(
                "{}{}: null",
                " ".repeat(child_indent),
                format_yaml_key(&k),
            ));
        } else {
            expanded.push(format!(
                "{}{}: {trimmed_v}",
                " ".repeat(child_indent),
                format_yaml_key(&k),
            ));
        }
    }
    let new_end = entry.start + expanded.len();
    lines.splice(entry.start..entry.end, expanded);
    let child_scope = MapScope {
        start: entry.start + 1,
        end: new_end,
        parent_line: Some(entry.start),
        indent: child_indent,
        indent_step: scope.indent_step,
    };
    edit_mapping_range(lines, &child_scope, rest_keys, replacement)
}

fn apply_leaf_edit(
    lines: &mut Vec<String>,
    scope: &MapScope,
    entries: &[EntrySpan],
    matched: Option<usize>,
    target_key: &str,
    replacement: Option<&Value>,
) -> Result<bool, YamlEditError> {
    match (matched, replacement) {
        (None, None) => Ok(false),
        (None, Some(value)) => {
            let new_lines = render_entry(target_key, value, scope.indent, scope.indent_step);
            let insert_at = insertion_point(lines, scope.start, scope.end, entries);
            lines.splice(insert_at..insert_at, new_lines);
            Ok(true)
        }
        (Some(idx), None) => {
            let entry = &entries[idx];
            lines.splice(entry.start..entry.end, std::iter::empty::<String>());
            // 若删空了某个嵌套父映射，把父键写为 `parent: {}` 以保持 Schema 合法（避免变成 null）。
            if entries.len() == 1
                && let Some(parent_idx) = scope.parent_line
            {
                let parsed = parse_mapping_line(&lines[parent_idx], parent_idx)?;
                let comment_suffix = if parsed.trailing_comment.starts_with('#')
                    && !parsed.after_colon_ws.is_empty()
                {
                    format!("{}{}", parsed.after_colon_ws, parsed.trailing_comment)
                } else {
                    format_comment_suffix(parsed.trailing_comment)
                };
                lines[parent_idx] = format!("{} {{}}{comment_suffix}", parsed.key_prefix);
            }
            Ok(true)
        }
        (Some(idx), Some(value)) => {
            let entry = &entries[idx];
            let parsed = parse_mapping_line(&lines[entry.start], entry.start)?;
            let new_lines = if entry.end == entry.start + 1 && is_inline_yaml_value(value) {
                let ws = if parsed.inline_value.is_empty() || parsed.after_colon_ws.is_empty() {
                    " "
                } else {
                    parsed.after_colon_ws
                };
                vec![format!(
                    "{}{}{}{}",
                    parsed.key_prefix,
                    ws,
                    format_inline_value(value),
                    format_comment_suffix(parsed.trailing_comment)
                )]
            } else {
                let mut rendered = render_entry_with_prefix(
                    parsed.key_prefix,
                    parsed.trailing_comment,
                    value,
                    scope.indent,
                    scope.indent_step,
                );
                if rendered.is_empty() {
                    rendered.push(format!("{} {{}}", parsed.key_prefix));
                }
                rendered
            };

            if lines[entry.start..entry.end] == new_lines[..] {
                return Ok(false);
            }
            lines.splice(entry.start..entry.end, new_lines);
            Ok(true)
        }
    }
}

/// 扫描 `[range_start, range_end)` 内位于 `map_indent` 的全部块映射条目及其行区间，并拒绝同级重复键。
fn scan_block_mapping(
    lines: &[String],
    range_start: usize,
    range_end: usize,
    map_indent: usize,
) -> Result<Vec<EntrySpan>, YamlEditError> {
    let mut entries = Vec::new();
    let mut seen_keys = HashSet::new();
    let mut i = range_start;

    while i < range_end {
        if is_blank_or_comment(&lines[i]) {
            i += 1;
            continue;
        }
        let indent = check_no_tab_indent(&lines[i], i)?;
        if indent < map_indent {
            return Err(YamlEditError::Parse(format!(
                "第 {} 行缩进小于当前映射层级 {}",
                i + 1,
                map_indent
            )));
        }
        if indent > map_indent {
            return Err(YamlEditError::Parse(format!(
                "第 {} 行出现意外缩进（期望 {} 空格，实际 {} 空格）",
                i + 1,
                map_indent,
                indent
            )));
        }

        let trimmed = &lines[i][indent..];
        if is_sequence_item(trimmed) || trimmed.starts_with('[') {
            return Err(YamlEditError::Conflict("根节点或父映射实为序列".into()));
        }

        let parsed = parse_mapping_line(&lines[i], i)?;
        if !seen_keys.insert(parsed.key.clone()) {
            return Err(YamlEditError::DuplicateKey(parsed.key));
        }
        let entry_end = find_entry_end(lines, i, range_end, map_indent, parsed.inline_value)?;
        entries.push(EntrySpan {
            key: parsed.key,
            start: i,
            end: entry_end,
        });
        i = entry_end;
    }

    Ok(entries)
}

/// 计算起始于 `start` 的单个映射条目的结束行（不包含属于后续兄弟条目的尾随空行/同级注释）。
fn find_entry_end(
    lines: &[String],
    start: usize,
    range_end: usize,
    map_indent: usize,
    inline_value: &str,
) -> Result<usize, YamlEditError> {
    let mut j = start + 1;
    let is_block_scalar = is_block_scalar_header(inline_value);
    let starts_flow = inline_value.starts_with('{') || inline_value.starts_with('[');
    let allow_same_indent_seq = inline_value.is_empty();
    let mut saw_same_indent_seq = false;
    let mut flow_balance = if !is_block_scalar {
        flow_bracket_balance(inline_value)
    } else {
        0
    };
    if starts_flow && flow_balance < 0 {
        return Err(YamlEditError::Parse(format!(
            "第 {} 行流式集合括号不匹配",
            start + 1
        )));
    }

    while j < range_end {
        let line = &lines[j];
        if line.trim().is_empty() {
            j += 1;
            continue;
        }
        if is_block_scalar {
            let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
            if leading_spaces > map_indent {
                j += 1;
                continue;
            }
            check_no_tab_indent(line, j)?;
            break;
        }
        let indent = check_no_tab_indent(line, j)?;
        let trimmed = &line[indent..];

        if flow_balance > 0 {
            flow_balance += flow_bracket_balance(trimmed);
            if starts_flow && flow_balance < 0 {
                return Err(YamlEditError::Parse(format!(
                    "第 {} 行流式集合括号不匹配",
                    j + 1
                )));
            }
            j += 1;
            continue;
        }
        if indent > map_indent {
            j += 1;
            continue;
        }
        if indent == map_indent && allow_same_indent_seq && is_sequence_item(trimmed) {
            saw_same_indent_seq = true;
            j += 1;
            continue;
        }
        if indent == map_indent && trimmed.starts_with('#') && !saw_same_indent_seq {
            break;
        }
        break;
    }

    if starts_flow && flow_balance != 0 {
        return Err(YamlEditError::Parse(format!(
            "第 {} 行流式集合未闭合",
            start + 1
        )));
    }

    // 剥离尾部不属于本条目的空行和 `<= map_indent` 注释行
    let mut end = j;
    while end > start + 1 {
        let prev = &lines[end - 1];
        if prev.trim().is_empty() {
            end -= 1;
            continue;
        }
        let indent = prev.bytes().take_while(|&b| b == b' ').count();
        if indent <= map_indent && prev[indent..].starts_with('#') {
            end -= 1;
            continue;
        }
        break;
    }

    Ok(end)
}

fn first_content_line(
    lines: &[String],
    start: usize,
    end: usize,
) -> Result<Option<(usize, usize)>, YamlEditError> {
    for (idx, line) in lines.iter().enumerate().take(end).skip(start) {
        if is_blank_or_comment(line) {
            continue;
        }
        let indent = check_no_tab_indent(line, idx)?;
        return Ok(Some((idx, indent)));
    }
    Ok(None)
}

fn insertion_point(
    lines: &[String],
    range_start: usize,
    range_end: usize,
    entries: &[EntrySpan],
) -> usize {
    if let Some(last) = entries.last() {
        return last.end;
    }
    let mut pos = range_end;
    while pos > range_start && lines[pos - 1].trim().is_empty() {
        pos -= 1;
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn updates_scalar_preserving_comments_bom_and_crlf() {
        let source = "\u{feff}# Agent 全局配置\r\nmodelRoles:\r\n  smol: openai/gpt-4o-mini\r\n  default: openai/gpt-5  # 保留注释\r\ntheme: dark";
        let keys = ["modelRoles".into(), "default".into()];
        let edited = edit_yaml(source, &keys, Some(&json!("zenpie/claude-sonnet"))).expect("edit");
        assert_eq!(
            edited,
            source.replace("openai/gpt-5", "zenpie/claude-sonnet")
        );
        // 幂等
        assert_eq!(
            edit_yaml(&edited, &keys, Some(&json!("zenpie/claude-sonnet"))).expect("repeat"),
            edited
        );
    }

    #[test]
    fn creates_nested_models_yml_and_preserves_siblings() {
        let source = "# 自定义供应商\nproviders:\n  existing:\n    baseUrl: https://api.example.com/v1\n    api: openai-completions\n    auth: none\n";
        let provider = json!({
            "baseUrl": "http://127.0.0.1:3625/v1",
            "api": "openai-completions",
            "apiKey": "zpk_secret",
            "auth": "apiKey",
            "compat": {
                "supportsReasoningEffort": true,
            },
            "models": [
                {
                    "id": "claude-sonnet-4",
                    "name": "Claude Sonnet 4 (Anthropic)",
                    "reasoning": true,
                    "thinking": {
                        "mode": "effort",
                        "efforts": ["low", "medium", "high"],
                    },
                    "input": ["text", "image"],
                    "contextWindow": 200_000,
                    "maxTokens": 16_384,
                }
            ],
        });
        let keys = ["providers".into(), "zenpie".into()];
        let edited = edit_yaml(source, &keys, Some(&provider)).expect("insert zenpie");
        assert!(
            edited.starts_with(source),
            "原有供应商与注释原样保留：\n{edited}"
        );
        assert!(edited.contains("  zenpie:\n"));
        assert!(edited.contains("    baseUrl: http://127.0.0.1:3625/v1\n"));
        assert!(edited.contains("      - id: claude-sonnet-4\n"));
        assert!(edited.contains("        contextWindow: 200000\n"));

        // 幂等再写
        assert_eq!(
            edit_yaml(&edited, &keys, Some(&provider)).expect("idempotent"),
            edited
        );

        // 删除 zenpie 后完整恢复原文件
        let removed = edit_yaml(&edited, &keys, None).expect("remove zenpie");
        assert_eq!(removed, source);
    }

    #[test]
    fn deleting_last_child_keeps_parent_as_empty_mapping_and_re_inserts() {
        let keys = ["providers".into(), "zenpie".into()];
        let val = json!({"baseUrl": "http://127.0.0.1:3625/v1", "api": "openai-completions", "auth": "none"});
        let created = edit_yaml("", &keys, Some(&val)).expect("create");
        assert!(created.starts_with("providers:\n  zenpie:\n"));

        let removed = edit_yaml(&created, &keys, None).expect("remove");
        assert_eq!(removed, "providers: {}\n");

        // 从 `providers: {}` 再次写入也能正常升级回块映射
        let recreated = edit_yaml(&removed, &keys, Some(&val)).expect("recreate");
        assert_eq!(recreated, created);
    }

    #[test]
    fn handles_flow_mapping_parents_and_document_markers() {
        let source = "---\n# header\nmodelRoles: { smol: openai/gpt-4o-mini }\n...\n";
        let keys = ["modelRoles".into(), "default".into()];
        let edited = edit_yaml(source, &keys, Some(&json!("zenpie/gpt-5"))).expect("edit");
        assert!(
            edited.starts_with(
                "---\n# header\nmodelRoles:\n  smol: openai/gpt-4o-mini\n  default: zenpie/gpt-5\n...\n"
            ),
            "{edited:?}"
        );

        let deleted = edit_yaml(&edited, &keys, None).expect("delete");
        assert!(deleted.contains("smol: openai/gpt-4o-mini"));
        assert!(!deleted.contains("zenpie/gpt-5"));
        assert!(deleted.ends_with("...\n"));
    }

    #[test]
    fn detects_conflicts_duplicates_and_quotes_unsafe_scalars() {
        let keys = ["modelRoles".into(), "default".into()];
        assert!(matches!(
            edit_yaml("modelRoles: true\n", &keys, Some(&json!("zenpie/a"))),
            Err(YamlEditError::Conflict(_))
        ));
        assert!(matches!(
            edit_yaml(
                "modelRoles:\n  - a\n  - b\n",
                &keys,
                Some(&json!("zenpie/a"))
            ),
            Err(YamlEditError::Conflict(_))
        ));
        assert!(matches!(
            edit_yaml(
                "modelRoles:\n  default: a\n  default: b\n",
                &keys,
                Some(&json!("zenpie/c"))
            ),
            Err(YamlEditError::DuplicateKey(_))
        ));
        assert_eq!(
            edit_yaml("# untouched\n", &keys, None).expect("absent delete"),
            "# untouched\n"
        );

        let tricky =
            edit_yaml("", &["apiKey".into()], Some(&json!("!cmd: # special true"))).expect("quote");
        assert_eq!(tricky, "apiKey: \"!cmd: # special true\"\n");
    }

    #[test]
    fn edits_json_formatted_yaml_cleanly() {
        let json_yaml = "{\n  \"modelRoles\": {\n    \"smol\": \"openai/gpt-4o-mini\"\n  }\n}\n";
        let keys = ["modelRoles".into(), "default".into()];
        let edited = edit_yaml(json_yaml, &keys, Some(&json!("zenpie/gpt-5"))).expect("json yaml");
        assert!(edited.contains("\"smol\": \"openai/gpt-4o-mini\""));
        assert!(edited.contains("\"default\": \"zenpie/gpt-5\""));

        // 含 YAML 注释的根级 `{}`、跨行流式父映射与 `...` 字面量转义
        let commented_empty = "# header\n{}\n";
        let from_empty =
            edit_yaml(commented_empty, &keys, Some(&json!("..."))).expect("commented empty");
        assert_eq!(from_empty, "# header\nmodelRoles:\n  default: \"...\"\n");

        let multiline_flow = "modelRoles: {\n  smol: openai/gpt-4o-mini\n}\n";
        let expanded =
            edit_yaml(multiline_flow, &keys, Some(&json!("zenpie/gpt-5"))).expect("multiline flow");
        assert_eq!(
            expanded,
            "modelRoles:\n  smol: openai/gpt-4o-mini\n  default: zenpie/gpt-5\n"
        );
    }

    #[test]
    fn handles_empty_bom_crlf_and_whitespace_only_files() {
        let keys = ["providers".into(), "zenpie".into(), "url".into()];
        let val = json!("http://127.0.0.1:3625/v1");

        // 空文件删除为空操作
        assert_eq!(edit_yaml("", &keys, None).expect("delete empty"), "");
        assert_eq!(
            edit_yaml("\u{feff}\r\n", &keys, None).expect("delete bom crlf"),
            "\u{feff}\r\n"
        );

        // 仅含 BOM 的空文件写入后保留 BOM
        let from_bom = edit_yaml("\u{feff}", &keys, Some(&val)).expect("bom empty");
        assert_eq!(
            from_bom,
            "\u{feff}providers:\n  zenpie:\n    url: http://127.0.0.1:3625/v1\n"
        );

        // 仅含 BOM + CRLF 空白的文件写入后保留 BOM 与 CRLF，不留多余空行
        let from_bom_crlf = edit_yaml("\u{feff}\r\n", &keys, Some(&val)).expect("bom crlf");
        assert_eq!(
            from_bom_crlf,
            "\u{feff}providers:\r\n  zenpie:\r\n    url: http://127.0.0.1:3625/v1\r\n"
        );
    }

    #[test]
    fn handles_root_and_nested_flow_mappings_and_url_fragments() {
        // 根级空 `{}`
        assert_eq!(
            edit_yaml("{}\n", &["a".into()], Some(&json!(1))).expect("root empty flow"),
            "a: 1\n"
        );
        assert_eq!(
            edit_yaml("{}\n", &["a".into()], None).expect("delete root empty flow"),
            "{}\n"
        );

        // 根级非 JSON 流式映射 `{a: 1}` 与跨行流式映射
        let added = edit_yaml("{a: 1}\n", &["b".into()], Some(&json!(2))).expect("root flow add");
        assert_eq!(added, "a: 1\nb: 2\n");
        let updated =
            edit_yaml("{a: 1}\n", &["a".into()], Some(&json!(9))).expect("root flow update");
        assert_eq!(updated, "a: 9\n");
        let multi_root = "---\n{\n  a: 1,\n  b: 2\n}\n...\n";
        let del_b = edit_yaml(multi_root, &["b".into()], None).expect("multiline root flow del");
        assert_eq!(del_b, "---\na: 1\n...\n");

        // URL 中的 `#` 片段不得误判为行尾注释
        let with_frag = "endpoints: { docs: https://example.com#section }\n";
        let frag_edited = edit_yaml(
            with_frag,
            &["endpoints".into(), "api".into()],
            Some(&json!("https://api.example.com")),
        )
        .expect("url fragment in flow");
        assert_eq!(
            frag_edited,
            "endpoints:\n  docs: https://example.com#section\n  api: https://api.example.com\n"
        );

        // 嵌套流式映射删除唯一子键写回 `{}` 并保留行尾注释
        let flow_last = "providers: { zenpie: 1 }  # keep note\n";
        let emptied = edit_yaml(flow_last, &["providers".into(), "zenpie".into()], None)
            .expect("delete last key in flow parent");
        assert_eq!(emptied, "providers: {}  # keep note\n");
    }

    #[test]
    fn rejects_sibling_and_flow_duplicates_and_malformed_flow_collections() {
        // 同级非目标键重复也必须被拒绝
        assert!(matches!(
            edit_yaml(
                "foo: 1\nfoo: 2\nbar: 3\n",
                &["bar".into()],
                Some(&json!(4))
            ),
            Err(YamlEditError::DuplicateKey(k)) if k == "foo"
        ));

        // 流式映射内重复键（根级与嵌套级）
        assert!(matches!(
            edit_yaml("{a: 1, a: 2}\n", &["b".into()], Some(&json!(3))),
            Err(YamlEditError::DuplicateKey(k)) if k == "a"
        ));
        assert!(matches!(
            edit_yaml(
                "providers: { a: 1, a: 2 }\n",
                &["providers".into(), "b".into()],
                None
            ),
            Err(YamlEditError::DuplicateKey(k)) if k == "a"
        ));

        // JSON 形态 YAML 的重复键与类型冲突保持准确错误变体
        assert!(matches!(
            edit_yaml(r#"{"a": 1, "a": 2}"#, &["a".into()], Some(&json!(3))),
            Err(YamlEditError::DuplicateKey(k)) if k == "a"
        ));
        assert!(matches!(
            edit_yaml(
                r#"{"a": 1}"#,
                &["a".into(), "b".into()],
                Some(&json!(2))
            ),
            Err(YamlEditError::Conflict(k)) if k == "a"
        ));

        // 未闭合流式集合、括号错配、根级流式映射后的多余内容均返回 Parse 错误
        for bad in [
            "{a: 1\n",
            "{a: 1}\nextra: 2\n",
            "providers: { a: [1, 2 }\n",
            "providers: { a: \"unclosed }\n",
            "list: [1, 2\nother: 3\n",
        ] {
            assert!(
                matches!(
                    edit_yaml(bad, &["providers".into(), "x".into()], Some(&json!(1))),
                    Err(YamlEditError::Parse(_))
                ),
                "expected Parse error for: {bad:?}"
            );
        }
    }

    #[test]
    fn allows_tabs_inside_block_scalar_content_while_rejecting_tab_indentation() {
        let with_block_tab = "script: |\n  echo start\n  \techo indented\ntheme: light\n";
        let edited = edit_yaml(with_block_tab, &["theme".into()], Some(&json!("dark")))
            .expect("tab inside block scalar content is valid");
        assert_eq!(edited, with_block_tab.replace("light", "dark"));

        let bad_indent = "theme:\n\tmode: dark\n";
        assert!(matches!(
            edit_yaml(
                bad_indent,
                &["theme".into(), "mode".into()],
                Some(&json!("light"))
            ),
            Err(YamlEditError::Parse(_))
        ));
    }
}
