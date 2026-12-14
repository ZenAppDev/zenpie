//! Minimal SQLite `CREATE TABLE` DDL parser for resolving column ordinals and `WITHOUT ROWID`.

#[derive(Debug, Clone)]
pub(super) struct ParsedColumns {
    pub(super) names: Vec<String>,
    pub(super) without_rowid: bool,
    pub(super) primary_key_cols: Vec<String>,
}

pub(super) fn parse_create_table_columns(sql: &str) -> Result<ParsedColumns, String> {
    let bytes = sql.as_bytes();
    let mut open_idx = None;
    let mut close_idx = None;
    let mut depth = 0usize;
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b'\'' | b'"' | b'`' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == quote {
                        i += 1;
                        if bytes.get(i) == Some(&quote) {
                            i += 1;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
            }
            b'[' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b']' {
                    i += 1;
                }
                i = (i + 1).min(bytes.len());
            }
            b'(' => {
                if depth == 0 {
                    open_idx = Some(i);
                }
                depth += 1;
                i += 1;
            }
            b')' => {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 && open_idx.is_some() {
                        close_idx = Some(i);
                        break;
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }

    let (Some(start), Some(end)) = (open_idx, close_idx) else {
        return Err("无法解析目标表的建表语句".into());
    };
    let inner = &sql[start + 1..end];
    let tail = sql[end + 1..].to_ascii_uppercase();
    let without_rowid = tail.contains("WITHOUT") && tail.contains("ROWID");

    let mut names = Vec::new();
    let mut primary_key_cols = Vec::new();
    for item in split_top_level_commas(inner) {
        let trimmed = strip_leading_sql_comments(item.trim());
        if trimmed.is_empty() {
            continue;
        }
        let Some((ident, rest)) = parse_sql_ident(trimmed) else {
            continue;
        };
        let upper = ident.to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "CONSTRAINT" | "PRIMARY" | "UNIQUE" | "CHECK" | "FOREIGN"
        ) {
            if upper == "PRIMARY"
                && let Some(pk_inner) = extract_first_parens(rest)
            {
                for col_item in split_top_level_commas(pk_inner) {
                    if let Some((pk_col, _)) = parse_sql_ident(col_item.trim()) {
                        primary_key_cols.push(pk_col);
                    }
                }
            }
            continue;
        }
        if rest.to_ascii_uppercase().contains("PRIMARY KEY") {
            primary_key_cols.push(ident.clone());
        }
        names.push(ident);
    }

    Ok(ParsedColumns {
        names,
        without_rowid,
        primary_key_cols,
    })
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' | b'`' => {
                let q = bytes[i];
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == q {
                        i += 1;
                        if bytes.get(i) == Some(&q) {
                            i += 1;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
            }
            b'[' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b']' {
                    i += 1;
                }
                i = (i + 1).min(bytes.len());
            }
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b',' if depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    parts.push(&s[start..]);
    parts
}

fn strip_leading_sql_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("--") {
            s = rest.split_once('\n').map_or("", |(_, after)| after);
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map_or("", |(_, after)| after);
        } else {
            return s;
        }
    }
}

fn parse_sql_ident(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    let first = *s.as_bytes().first()?;
    if matches!(first, b'"' | b'`') {
        let q = first as char;
        let rest = &s[1..];
        let mut out = String::new();
        let mut chars = rest.char_indices().peekable();
        while let Some((idx, ch)) = chars.next() {
            if ch == q {
                if let Some(&(_, next_ch)) = chars.peek()
                    && next_ch == q
                {
                    out.push(q);
                    chars.next();
                    continue;
                }
                return Some((out, &rest[idx + 1..]));
            }
            out.push(ch);
        }
        return None;
    }
    if first == b'[' {
        let end = s.find(']')?;
        return Some((s[1..end].to_string(), &s[end + 1..]));
    }
    let end = s
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    Some((s[..end].to_string(), &s[end..]))
}

fn extract_first_parens(s: &str) -> Option<&str> {
    let start = s.find('(')?;
    let rest = &s[start + 1..];
    let end = rest.find(')')?;
    Some(&rest[..end])
}
