mod format;
mod parse;

use std::collections::HashSet;

use zenpie_x::json::Value;

use self::format::{
    build_nested_value, format_comment_suffix, format_inline_value, format_yaml_key,
    is_inline_yaml_value, render_entry, render_entry_with_prefix, render_object_entries,
};
use self::parse::{
    check_no_tab_indent, flow_bracket_balance, is_blank_or_comment, is_block_scalar_header,
    is_sequence_item, parse_flow_mapping, parse_mapping_line, strip_inline_comment,
};
use super::{JsoncEditError, edit_jsonc};

#[derive(Debug)]
pub enum YamlEditError {
    Parse(String),
    EmptyPath,
    Conflict(String),
    DuplicateKey(String),
}

impl std::fmt::Display for YamlEditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse(v0) => write!(f, "无法解析 YAML 文档：{v0}"),
            Self::EmptyPath => f.write_str("配置键路径为空"),
            Self::Conflict(v0) => write!(f, "已有键 {v0} 与计划期望的映射类型冲突"),
            Self::DuplicateKey(v0) => write!(f, "配置中存在重复键 {v0}"),
        }
    }
}

impl std::error::Error for YamlEditError {}

struct EntrySpan {
    key: String,
    start: usize,
    end: usize,
}

struct MapScope {
    start: usize,
    end: usize,
    parent_line: Option<usize>,
    indent: usize,
    indent_step: usize,
}

pub fn edit_yaml(
    text: &str,
    keys: &[String],
    replacement: Option<&Value>,
) -> Result<String, YamlEditError> {
    edit_yaml_batch(text, &[(keys, replacement)])
}

pub fn edit_yaml_batch(
    text: &str,
    edits: &[(&[String], Option<&Value>)],
) -> Result<String, YamlEditError> {
    if edits.is_empty() {
        return Ok(text.to_string());
    }
    for &(keys, _) in edits {
        if keys.is_empty() {
            return Err(YamlEditError::EmptyPath);
        }
    }

    let has_bom = text.starts_with('\u{feff}');
    let without_bom = text.strip_prefix('\u{feff}').unwrap_or(text);
    let crlf = without_bom
        .split_once('\n')
        .is_some_and(|(line, _)| line.ends_with('\r'));
    let had_trailing_newline = without_bom.ends_with('\n');
    let normalized = without_bom.replace("\r\n", "\n");

    if is_json_object_root(&normalized) {
        let mut cur = text.to_string();
        for &(keys, replacement) in edits {
            cur = edit_jsonc(&cur, keys, replacement).map_err(|err| match err {
                JsoncEditError::EmptyPath => YamlEditError::EmptyPath,
                JsoncEditError::ExpectedObject(k) => YamlEditError::Conflict(k),
                JsoncEditError::DuplicateKey(k) => YamlEditError::DuplicateKey(k),
                JsoncEditError::Parse(msg) => YamlEditError::Parse(msg),
            })?;
        }
        return Ok(cur);
    }

    let was_blank = normalized.trim().is_empty();
    let mut lines: Vec<String> = if was_blank {
        Vec::new()
    } else {
        normalized.lines().map(ToString::to_string).collect()
    };

    let (doc_start, mut doc_end) = locate_single_document(&lines)?;
    let mut changed = false;
    for &(keys, replacement) in edits {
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
            continue;
        }
        let indent_step = detect_indent_step(&lines[doc_start..doc_end]);
        let root = MapScope {
            start: doc_start,
            end: doc_end,
            parent_line: None,
            indent: 0,
            indent_step,
        };
        let prev_len = lines.len();
        let mutated = edit_mapping_range(&mut lines, &root, keys, replacement)?;
        let delta = lines.len() as isize - prev_len as isize;
        doc_end = (doc_end as isize + delta).max(doc_start as isize) as usize;
        if mutated {
            changed = true;
        }
    }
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
        && zenpie_x::json::from_str::<Value>(trimmed).is_ok()
}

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

    if inline.starts_with('{') {
        return edit_flow_parent(lines, entry, scope, rest_keys, replacement);
    }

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
    let original_slice: Vec<String> = lines[entry.start..entry.end].to_vec();
    lines.splice(entry.start..entry.end, expanded);
    let child_scope = MapScope {
        start: entry.start + 1,
        end: new_end,
        parent_line: Some(entry.start),
        indent: child_indent,
        indent_step: scope.indent_step,
    };
    let mutated = edit_mapping_range(lines, &child_scope, rest_keys, replacement)?;
    if !mutated && replacement.is_none() {
        lines.splice(entry.start..new_end, original_slice);
    }
    Ok(mutated)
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
