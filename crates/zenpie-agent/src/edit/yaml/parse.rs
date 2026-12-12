//! YAML 块映射行解析、注释拆分与流式映射解析。

use std::collections::HashSet;

use super::YamlEditError;

/// 解析后的一行映射键信息。
pub(super) struct MappingLine<'a> {
    pub key: String,
    /// `key:` 之前到 `:`（含 `:`）的前缀片段（保留原始缩进与键写法）。
    pub key_prefix: &'a str,
    /// `:` 之后到值开始前的水平空白。
    pub after_colon_ws: &'a str,
    /// 去掉行尾注释与首尾空白后的行内值片段。
    pub inline_value: &'a str,
    /// 行尾注释片段（包含 `#` 前的空白，或裸 `# note`），若无则为空串。
    pub trailing_comment: &'a str,
}

pub(super) fn is_blank_or_comment(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.is_empty() || trimmed.starts_with('#')
}

pub(super) fn check_no_tab_indent(line: &str, line_idx: usize) -> Result<usize, YamlEditError> {
    let mut spaces = 0usize;
    for b in line.bytes() {
        match b {
            b' ' => spaces += 1,
            b'\t' => {
                return Err(YamlEditError::Parse(format!(
                    "第 {} 行缩进包含非法 Tab 字符",
                    line_idx + 1
                )));
            }
            _ => break,
        }
    }
    Ok(spaces)
}

pub(super) fn is_sequence_item(trimmed: &str) -> bool {
    trimmed == "-" || trimmed.starts_with("- ") || trimmed.starts_with("-\t")
}

pub(super) fn is_block_scalar_header(inline: &str) -> bool {
    let Some(first) = inline.bytes().next() else {
        return false;
    };
    if first != b'|' && first != b'>' {
        return false;
    }
    inline[1..]
        .bytes()
        .all(|b| matches!(b, b'-' | b'+' | b'1'..=b'9'))
}

pub(super) fn flow_bracket_balance(s: &str) -> isize {
    let mut depth = 0isize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut prev_ws = true;
    for ch in s.chars() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            prev_ws = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            prev_ws = false;
            continue;
        }
        match ch {
            '"' => {
                in_double = true;
                prev_ws = false;
            }
            '\'' => {
                in_single = true;
                prev_ws = false;
            }
            '[' | '{' => {
                depth += 1;
                prev_ws = false;
            }
            ']' | '}' => {
                depth -= 1;
                prev_ws = false;
            }
            '#' if prev_ws => break,
            ' ' | '\t' => prev_ws = true,
            _ => prev_ws = false,
        }
    }
    depth
}

pub(super) fn strip_inline_comment(line: &str) -> &str {
    let (val, _) = split_value_and_comment(line);
    val
}

/// 解析一条块映射行，返回解码后的键名、前缀、行内值与尾注释。
pub(super) fn parse_mapping_line(
    line: &str,
    line_idx: usize,
) -> Result<MappingLine<'_>, YamlEditError> {
    let indent = check_no_tab_indent(line, line_idx)?;
    let rest = &line[indent..];

    let (key, colon_rel_pos) = if let Some(after_quote) = rest.strip_prefix('"') {
        let (decoded, end_rel) = parse_double_quoted_key(after_quote, line_idx)?;
        let after_key = &after_quote[end_rel..];
        let ws_len = after_key.bytes().take_while(|&b| b == b' ').count();
        if !after_key[ws_len..].starts_with(':') {
            return Err(YamlEditError::Parse(format!(
                "第 {} 行双引号键后缺少冒号",
                line_idx + 1
            )));
        }
        (decoded, 1 + end_rel + ws_len)
    } else if let Some(after_quote) = rest.strip_prefix('\'') {
        let (decoded, end_rel) = parse_single_quoted_key(after_quote, line_idx)?;
        let after_key = &after_quote[end_rel..];
        let ws_len = after_key.bytes().take_while(|&b| b == b' ').count();
        if !after_key[ws_len..].starts_with(':') {
            return Err(YamlEditError::Parse(format!(
                "第 {} 行单引号键后缺少冒号",
                line_idx + 1
            )));
        }
        (decoded, 1 + end_rel + ws_len)
    } else {
        if rest.starts_with(['{', '}', '[', ']', ',']) {
            return Err(YamlEditError::Parse(format!(
                "第 {} 行不是合法的 YAML 块映射键",
                line_idx + 1
            )));
        }
        let colon_pos = find_plain_key_colon(rest).ok_or_else(|| {
            YamlEditError::Parse(format!("第 {} 行不是合法的 YAML 映射项", line_idx + 1))
        })?;
        let raw_key = rest[..colon_pos].trim_end();
        if raw_key.is_empty() {
            return Err(YamlEditError::Parse(format!(
                "第 {} 行映射键为空",
                line_idx + 1
            )));
        }
        (raw_key.to_string(), colon_pos)
    };

    let colon_abs = indent + colon_rel_pos;
    let key_prefix = &line[..=colon_abs];
    let after_colon = &line[colon_abs + 1..];
    let after_colon_ws_len = after_colon
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let after_colon_ws = &after_colon[..after_colon_ws_len];
    let remainder = &after_colon[after_colon_ws_len..];

    let (inline_value, trailing_comment) = split_value_and_comment(remainder);

    Ok(MappingLine {
        key,
        key_prefix,
        after_colon_ws,
        inline_value,
        trailing_comment,
    })
}

fn find_plain_key_colon(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b':' {
            let next = bytes.get(idx + 1).copied();
            if next.is_none() || matches!(next, Some(b' ' | b'\t')) {
                return Some(idx);
            }
        }
        if b == b'#' && idx > 0 && matches!(bytes[idx - 1], b' ' | b'\t') {
            return None;
        }
    }
    None
}

fn parse_double_quoted_key(s: &str, line_idx: usize) -> Result<(String, usize), YamlEditError> {
    let mut out = String::new();
    let mut chars = s.char_indices();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' => return Ok((out, idx + 1)),
            '\\' => {
                let Some((_, esc)) = chars.next() else {
                    return Err(YamlEditError::Parse(format!(
                        "第 {} 行双引号键未闭合",
                        line_idx + 1
                    )));
                };
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '0' => out.push('\0'),
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
    Err(YamlEditError::Parse(format!(
        "第 {} 行双引号键未闭合",
        line_idx + 1
    )))
}

fn parse_single_quoted_key(s: &str, line_idx: usize) -> Result<(String, usize), YamlEditError> {
    let mut out = String::new();
    let mut chars = s.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\'' {
            if let Some(&(_, '\'')) = chars.peek() {
                chars.next();
                out.push('\'');
                continue;
            }
            return Ok((out, idx + 1));
        }
        out.push(ch);
    }
    Err(YamlEditError::Parse(format!(
        "第 {} 行单引号键未闭合",
        line_idx + 1
    )))
}

/// 将行内值与尾部 `# 注释` 拆分，尊重单/双引号内容。
fn split_value_and_comment(remainder: &str) -> (&str, &str) {
    if remainder.is_empty() {
        return ("", "");
    }
    if remainder.starts_with('#') {
        return ("", remainder);
    }

    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = remainder.as_bytes();
    let mut prev_ws = false;

    for (idx, ch) in remainder.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            prev_ws = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            prev_ws = false;
            continue;
        }
        match ch {
            '"' => {
                in_double = true;
                prev_ws = false;
            }
            '\'' => {
                in_single = true;
                prev_ws = false;
            }
            '#' if prev_ws => {
                let mut val_end = idx;
                while val_end > 0 && matches!(bytes[val_end - 1], b' ' | b'\t') {
                    val_end -= 1;
                }
                return (&remainder[..val_end], &remainder[val_end..]);
            }
            ' ' | '\t' => prev_ws = true,
            _ => prev_ws = false,
        }
    }

    let trimmed = remainder.trim_end_matches([' ', '\t']);
    (trimmed, "")
}

/// 解析流式映射 `{ k1: v1, k2: v2 }` 为 `(解码键, 原始值片段)` 列表；拒绝未闭合引号/括号与重复键。
pub(super) fn parse_flow_mapping(
    inline: &str,
    line_idx: usize,
) -> Result<Vec<(String, String)>, YamlEditError> {
    let inner = inline
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .ok_or_else(|| YamlEditError::Parse(format!("第 {} 行流式映射未闭合", line_idx + 1)))?
        .trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }

    let mut items = Vec::new();
    let mut seen_keys = HashSet::new();
    let mut stack: Vec<char> = Vec::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut seg_start = 0usize;

    for (idx, ch) in inner.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '{' | '[' => stack.push(ch),
            '}' | ']' => {
                let expected = if ch == '}' { '{' } else { '[' };
                if stack.pop() != Some(expected) {
                    return Err(YamlEditError::Parse(format!(
                        "第 {} 行流式映射括号不匹配",
                        line_idx + 1
                    )));
                }
            }
            ',' if stack.is_empty() => {
                let piece = inner[seg_start..idx].trim();
                if !piece.is_empty() {
                    let pair = parse_flow_pair(piece, line_idx)?;
                    if !seen_keys.insert(pair.0.clone()) {
                        return Err(YamlEditError::DuplicateKey(pair.0));
                    }
                    items.push(pair);
                }
                seg_start = idx + 1;
            }
            _ => {}
        }
    }
    if in_double || in_single || !stack.is_empty() {
        return Err(YamlEditError::Parse(format!(
            "第 {} 行流式映射未闭合",
            line_idx + 1
        )));
    }
    let last = inner[seg_start..].trim();
    if !last.is_empty() {
        let pair = parse_flow_pair(last, line_idx)?;
        if !seen_keys.insert(pair.0.clone()) {
            return Err(YamlEditError::DuplicateKey(pair.0));
        }
        items.push(pair);
    }
    Ok(items)
}

fn parse_flow_pair(piece: &str, line_idx: usize) -> Result<(String, String), YamlEditError> {
    let parsed = parse_mapping_line(piece, line_idx)?;
    Ok((parsed.key, parsed.inline_value.to_string()))
}
