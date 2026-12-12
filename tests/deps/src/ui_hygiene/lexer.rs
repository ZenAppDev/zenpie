//! Rust lexer & production-span extraction helpers for `ui_hygiene`.

use std::collections::BTreeSet;

/// Extracted Rust string literal with 1-based starting line and byte offset in original source.
pub(super) struct StringLiteral {
    pub(super) line: usize,
    pub(super) start_byte: usize,
    pub(super) content: String,
}

/// Find byte spans `(start, end)` of inline `#[cfg(test)] ... mod <ident> { ... }` blocks.
///
/// External `#[cfg(test)] mod tests;` declarations and `#[cfg(test)] use/let/fn` items are
/// NOT treated as whole-file cutoffs so production code after them is still audited.
pub(super) fn find_inline_cfg_test_mod_spans(cleaned: &str) -> Vec<(usize, usize)> {
    let bytes = cleaned.as_bytes();
    let len = bytes.len();
    let mut spans = Vec::new();
    let mut i = 0;

    while i < len {
        if bytes[i] == b'#'
            && let Some(attr_end) = parse_outer_attr_end(bytes, i)
            && is_cfg_test_attr(&bytes[i..attr_end])
        {
            let mut cursor = skip_ws_and_attrs(bytes, attr_end);
            if starts_with_keyword(bytes, cursor, b"pub") {
                cursor += 3;
                cursor = skip_ws(bytes, cursor);
                if cursor < len && bytes[cursor] == b'(' {
                    cursor = skip_balanced(bytes, cursor, b'(', b')');
                    cursor = skip_ws(bytes, cursor);
                }
            }
            if starts_with_keyword(bytes, cursor, b"mod") {
                cursor += 3;
                cursor = skip_ws(bytes, cursor);
                let ident_start = cursor;
                while cursor < len && is_ident_continue(bytes[cursor]) {
                    cursor += 1;
                }
                if cursor > ident_start {
                    cursor = skip_ws(bytes, cursor);
                    if cursor < len && bytes[cursor] == b'{' {
                        let block_end = skip_balanced(bytes, cursor, b'{', b'}');
                        spans.push((i, block_end));
                        i = block_end;
                        continue;
                    }
                }
            }
            i = attr_end;
            continue;
        }
        i += 1;
    }

    spans
}

fn parse_outer_attr_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'#') {
        return None;
    }
    let mut j = skip_ws(bytes, start + 1);
    if bytes.get(j) != Some(&b'[') {
        return None;
    }
    let mut depth = 1usize;
    j += 1;
    while j < bytes.len() && depth > 0 {
        if bytes[j] == b'[' {
            depth += 1;
        } else if bytes[j] == b']' {
            depth -= 1;
        }
        j += 1;
    }
    (depth == 0).then_some(j)
}

fn is_cfg_test_attr(attr: &[u8]) -> bool {
    let compact: Vec<u8> = attr
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    compact == b"#[cfg(test)]"
}

pub(super) fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn skip_ws_and_attrs(bytes: &[u8], mut i: usize) -> usize {
    loop {
        i = skip_ws(bytes, i);
        if let Some(end) = parse_outer_attr_end(bytes, i) {
            i = end;
        } else {
            return i;
        }
    }
}

pub(super) fn skip_balanced(bytes: &[u8], start: usize, open: u8, close: u8) -> usize {
    let mut depth = 1usize;
    let mut i = start + 1;
    while i < bytes.len() && depth > 0 {
        if bytes[i] == open {
            depth += 1;
        } else if bytes[i] == close {
            depth -= 1;
        }
        i += 1;
    }
    i
}

pub(super) fn blank_spans(src: &str, spans: &[(usize, usize)]) -> String {
    if spans.is_empty() {
        return src.to_owned();
    }
    let mut out = src.as_bytes().to_vec();
    for &(start, end) in spans {
        let clamped_end = end.min(out.len());
        for b in &mut out[start.min(clamped_end)..clamped_end] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

fn byte_in_spans(pos: usize, spans: &[(usize, usize)]) -> bool {
    spans.iter().any(|&(s, e)| pos >= s && pos < e)
}

pub(super) fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub(super) fn starts_with_keyword(bytes: &[u8], pos: usize, kw: &[u8]) -> bool {
    if pos + kw.len() > bytes.len() || &bytes[pos..pos + kw.len()] != kw {
        return false;
    }
    let prev_ok = pos == 0 || !is_ident_continue(bytes[pos - 1]);
    let next_ok = pos + kw.len() == bytes.len() || !is_ident_continue(bytes[pos + kw.len()]);
    prev_ok && next_ok
}

pub(super) fn line_number_at(src: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(src.len());
    src.as_bytes()[..clamped]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

/// Extract Rust string literals from production regions (skipping comments, char literals,
/// and inline `#[cfg(test)] mod ... { ... }` spans) while preserving accurate 1-based line numbers.
pub(super) fn extract_prod_string_literals(
    src: &str,
    test_spans: &[(usize, usize)],
) -> Vec<StringLiteral> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut literals = Vec::new();
    let mut i = 0;
    let mut line = 1usize;

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            i += 2;
            while i < len && depth > 0 {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                } else if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if let Some((prefix_len, hashes)) = detect_raw_string_start(bytes, i) {
            let start_byte = i;
            let start_line = line;
            let content_start = i + prefix_len;
            i = content_start;
            while i < len {
                if bytes[i] == b'"' && has_n_hashes(bytes, i + 1, hashes) {
                    let content_end = i;
                    if !byte_in_spans(start_byte, test_spans)
                        && let Ok(content) = std::str::from_utf8(&bytes[content_start..content_end])
                    {
                        literals.push(StringLiteral {
                            line: start_line,
                            start_byte,
                            content: content.to_owned(),
                        });
                    }
                    i += 1 + hashes;
                    break;
                }
                if bytes[i] == b'\n' {
                    line += 1;
                }
                i += 1;
            }
            continue;
        }
        if b == b'"' {
            let start_byte = i;
            let start_line = line;
            let content_start = i + 1;
            i = content_start;
            while i < len {
                let c = bytes[i];
                if c == b'\\' && i + 1 < len {
                    if bytes[i + 1] == b'\n' {
                        line += 1;
                    }
                    i += 2;
                    continue;
                }
                if c == b'\n' {
                    line += 1;
                }
                if c == b'"' {
                    let content_end = i;
                    if !byte_in_spans(start_byte, test_spans)
                        && let Ok(raw) = std::str::from_utf8(&bytes[content_start..content_end])
                    {
                        literals.push(StringLiteral {
                            line: start_line,
                            start_byte,
                            content: unescape_rust_string(raw),
                        });
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'\''
            && let Some(end) = detect_char_literal_end(bytes, i)
        {
            i = end;
            continue;
        }
        i += 1;
    }

    literals
}

/// Scan raw Rust source line comments (`// ...`) for auditable inline exemptions
/// `// ui-hygiene-ok: <non-empty reason>` and return the set of 1-based exempted lines.
///
/// Each valid exemption exempts BOTH the comment's own line (trailing comment) AND the
/// immediately following line (preceding comment). Text inside string literals, raw strings,
/// char literals, or block comments is ignored, and a bare `// ui-hygiene-ok:` with no
/// non-whitespace reason does not exempt.
pub(super) fn collect_ui_hygiene_exempt_lines(src: &str) -> BTreeSet<usize> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut exempt = BTreeSet::new();
    let mut i = 0usize;
    let mut line = 1usize;

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let comment_start = i + 2;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            if is_valid_ui_hygiene_ok_comment(&src[comment_start..i]) {
                exempt.insert(line);
                exempt.insert(line + 1);
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            i += 2;
            while i < len && depth > 0 {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                } else if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if let Some((prefix_len, hashes)) = detect_raw_string_start(bytes, i) {
            i += prefix_len;
            while i < len {
                if bytes[i] == b'"' && has_n_hashes(bytes, i + 1, hashes) {
                    i += 1 + hashes;
                    break;
                }
                if bytes[i] == b'\n' {
                    line += 1;
                }
                i += 1;
            }
            continue;
        }
        if b == b'"' {
            i += 1;
            while i < len {
                let c = bytes[i];
                if c == b'\\' && i + 1 < len {
                    if bytes[i + 1] == b'\n' {
                        line += 1;
                    }
                    i += 2;
                    continue;
                }
                if c == b'\n' {
                    line += 1;
                }
                if c == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'\''
            && let Some(end) = detect_char_literal_end(bytes, i)
        {
            i = end;
            continue;
        }
        i += 1;
    }

    exempt
}

fn is_valid_ui_hygiene_ok_comment(comment_body: &str) -> bool {
    let Some(reason) = comment_body.trim_start().strip_prefix("ui-hygiene-ok:") else {
        return false;
    };
    !reason.trim().is_empty()
}

fn detect_raw_string_start(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let len = bytes.len();
    let r_pos = if bytes[start] == b'r' {
        start
    } else if (bytes[start] == b'b' || bytes[start] == b'c')
        && start + 1 < len
        && bytes[start + 1] == b'r'
    {
        start + 1
    } else {
        return None;
    };
    if start > 0 && is_ident_continue(bytes[start - 1]) {
        return None;
    }
    let mut j = r_pos + 1;
    let mut hashes = 0usize;
    while j < len && bytes[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if j < len && bytes[j] == b'"' {
        Some((j + 1 - start, hashes))
    } else {
        None
    }
}

fn has_n_hashes(bytes: &[u8], pos: usize, hashes: usize) -> bool {
    pos + hashes <= bytes.len() && bytes[pos..pos + hashes].iter().all(|b| *b == b'#')
}

fn detect_char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    if start + 2 >= len {
        return None;
    }
    if bytes[start + 1] == b'\\' {
        let mut j = start + 2;
        while j < len && bytes[j] != b'\'' && bytes[j] != b'\n' && j - start <= 12 {
            j += 1;
        }
        (j < len && bytes[j] == b'\'').then_some(j + 1)
    } else if bytes[start + 1] != b'\'' && bytes[start + 1] != b'\n' {
        let s = std::str::from_utf8(&bytes[start + 1..]).ok()?;
        let ch = s.chars().next()?;
        let close = start + 1 + ch.len_utf8();
        (close < len && bytes[close] == b'\'').then_some(close + 1)
    } else {
        None
    }
}

fn unescape_rust_string(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('0') => out.push('\0'),
            Some('u') if chars.peek() == Some(&'{') => {
                chars.next();
                let mut hex = String::new();
                for c in chars.by_ref() {
                    if c == '}' {
                        break;
                    }
                    if c != '_' {
                        hex.push(c);
                    }
                }
                if let Ok(cp) = u32::from_str_radix(&hex, 16)
                    && let Some(decoded) = char::from_u32(cp)
                {
                    out.push(decoded);
                }
            }
            Some('\n') => {
                while let Some(&ws) = chars.peek() {
                    if ws == ' ' || ws == '\t' {
                        chars.next();
                    } else {
                        break;
                    }
                }
            }
            Some(other) => out.push(other),
            None => break,
        }
    }
    out
}
