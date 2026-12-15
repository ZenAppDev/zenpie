//! YAML 键值序列化与安全引号转义辅助函数。

use serde_json::{Map, Value};

pub(super) fn build_nested_value(keys: &[String], leaf: Option<&Value>) -> Value {
    let Some(leaf_val) = leaf else {
        return Value::Object(Map::new());
    };
    let mut cur = leaf_val.clone();
    for key in keys.iter().rev() {
        let mut obj = Map::new();
        obj.insert(key.clone(), cur);
        cur = Value::Object(obj);
    }
    cur
}

pub(super) fn is_inline_yaml_value(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => true,
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
    }
}

pub(super) fn format_comment_suffix(trailing_comment: &str) -> String {
    if trailing_comment.is_empty() {
        String::new()
    } else if trailing_comment.starts_with('#') {
        format!(" {trailing_comment}")
    } else {
        trailing_comment.to_string()
    }
}

pub(super) fn render_entry(
    key: &str,
    value: &Value,
    indent: usize,
    indent_step: usize,
) -> Vec<String> {
    let prefix = format!("{}{}:", " ".repeat(indent), format_yaml_key(key));
    render_entry_with_prefix(&prefix, "", value, indent, indent_step)
}

pub(super) fn render_entry_with_prefix(
    key_prefix: &str,
    trailing_comment: &str,
    value: &Value,
    indent: usize,
    indent_step: usize,
) -> Vec<String> {
    let comment_suffix = format_comment_suffix(trailing_comment);

    if is_inline_yaml_value(value) {
        return vec![format!(
            "{key_prefix} {}{comment_suffix}",
            format_inline_value(value)
        )];
    }

    let mut out = Vec::new();
    out.push(format!("{key_prefix}{comment_suffix}"));
    let child_indent = indent + indent_step;
    match value {
        Value::Object(map) => {
            out.extend(render_object_entries(Some(map), child_indent, indent_step));
        }
        Value::Array(arr) => {
            out.extend(render_array_items(arr, child_indent, indent_step));
        }
        _ => {}
    }
    out
}

pub(super) fn render_object_entries(
    map: Option<&Map<String, Value>>,
    indent: usize,
    indent_step: usize,
) -> Vec<String> {
    let Some(map) = map else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (k, v) in map {
        out.extend(render_entry(k, v, indent, indent_step));
    }
    out
}

fn render_array_items(items: &[Value], indent: usize, indent_step: usize) -> Vec<String> {
    let pad = " ".repeat(indent);
    let mut out = Vec::new();
    for item in items {
        if is_inline_yaml_value(item) {
            out.push(format!("{pad}- {}", format_inline_value(item)));
            continue;
        }
        match item {
            Value::Object(map) => {
                // 紧凑 YAML 对象列表项（若含 `id` 则置顶为 `- id: ...`，提升可读性）
                let entry_indent = indent + 2;
                let mut ordered: Vec<(&String, &Value)> = Vec::with_capacity(map.len());
                if let Some((k, v)) = map.get_key_value("id") {
                    ordered.push((k, v));
                }
                for (k, v) in map {
                    if k != "id" {
                        ordered.push((k, v));
                    }
                }
                let mut first = true;
                for (k, v) in ordered {
                    let rendered = render_entry(k, v, entry_indent, indent_step);
                    for (line_i, line) in rendered.into_iter().enumerate() {
                        if first && line_i == 0 {
                            let stripped = line
                                .strip_prefix(&" ".repeat(entry_indent))
                                .unwrap_or(&line);
                            out.push(format!("{pad}- {stripped}"));
                        } else {
                            out.push(line);
                        }
                    }
                    first = false;
                }
            }
            Value::Array(nested) => {
                out.push(format!("{pad}-"));
                out.extend(render_array_items(
                    nested,
                    indent + indent_step,
                    indent_step,
                ));
            }
            _ => {}
        }
    }
    out
}

pub(super) fn format_inline_value(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => format_yaml_string(s),
        Value::Array(a) if a.is_empty() => "[]".to_string(),
        Value::Object(o) if o.is_empty() => "{}".to_string(),
        other => other.to_string(),
    }
}

pub(super) fn format_yaml_key(key: &str) -> String {
    if needs_yaml_quotes(key, true) {
        quote_yaml_double(key)
    } else {
        key.to_string()
    }
}

fn format_yaml_string(s: &str) -> String {
    if needs_yaml_quotes(s, false) {
        quote_yaml_double(s)
    } else {
        s.to_string()
    }
}

fn needs_yaml_quotes(s: &str, is_key: bool) -> bool {
    if s.is_empty() {
        return true;
    }
    if s.starts_with([' ', '\t']) || s.ends_with([' ', '\t']) {
        return true;
    }
    if is_yaml_reserved_word(s) || looks_like_yaml_number(s) {
        return true;
    }
    if let Some(first) = s.chars().next()
        && matches!(
            first,
            '-' | '?'
                | ':'
                | ','
                | '['
                | ']'
                | '{'
                | '}'
                | '#'
                | '&'
                | '*'
                | '!'
                | '|'
                | '>'
                | '\''
                | '"'
                | '%'
                | '@'
                | '`'
                | '~'
        )
    {
        return true;
    }
    if s.ends_with(':')
        || s.contains(": ")
        || s.contains(":\t")
        || s.contains(" #")
        || s.contains("\t#")
    {
        return true;
    }
    if is_key && s.contains(':') {
        return true;
    }
    s.chars().any(|c| {
        c.is_control()
            || matches!(c, '"' | '\'' | '\\' | '{' | '}' | '[' | ']' | ',')
            || (is_key && c == '#')
    })
}

fn is_yaml_reserved_word(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "null"
            | "~"
            | "true"
            | "false"
            | "yes"
            | "no"
            | "on"
            | "off"
            | "y"
            | "n"
            | ".nan"
            | ".inf"
            | "+.inf"
            | "-.inf"
            | "..."
            | "---"
    )
}

fn looks_like_yaml_number(s: &str) -> bool {
    let trimmed = s.strip_prefix(['+', '-']).unwrap_or(s);
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("0x")
        || trimmed.starts_with("0X")
        || trimmed.starts_with("0o")
        || trimmed.starts_with("0O")
    {
        return true;
    }
    let clean: String = trimmed.chars().filter(|&c| c != '_').collect();
    clean.parse::<i64>().is_ok() || clean.parse::<f64>().is_ok()
}

fn quote_yaml_double(s: &str) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
