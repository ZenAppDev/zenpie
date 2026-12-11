//! Structured JSONL, plain `tracing`, boot-prefix, and continuation log line parser.

use super::parse_iso8601_unix_secs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum ParsedLogLevel {
    Info,
    Warn,
    Error,
    Other,
}

impl ParsedLogLevel {
    pub(in crate::ui) fn matches_filter(self, level_filter: usize) -> bool {
        match level_filter {
            1 => self == Self::Info,
            2 => self == Self::Warn,
            3 => self == Self::Error,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct ParsedLogLine {
    pub(in crate::ui) ts_hms: Option<String>,
    pub(in crate::ui) level: ParsedLogLevel,
    pub(in crate::ui) level_badge: Option<String>,
    pub(in crate::ui) source: Option<String>,
    pub(in crate::ui) message: String,
}

impl ParsedLogLine {
    pub(in crate::ui) fn matches_query(&self, query_lower: &str) -> bool {
        if query_lower.is_empty() {
            return true;
        }
        self.message.to_lowercase().contains(query_lower)
            || self
                .source
                .as_deref()
                .is_some_and(|s| s.to_lowercase().contains(query_lower))
            || self
                .level_badge
                .as_deref()
                .is_some_and(|l| l.to_lowercase().contains(query_lower))
            || self
                .ts_hms
                .as_deref()
                .is_some_and(|t| t.to_lowercase().contains(query_lower))
    }
}

pub(in crate::ui) fn format_log_ts_hms(ts: u64) -> Option<String> {
    if ts == 0 {
        return None;
    }
    let secs = if ts >= 1_000_000_000_000 {
        ts / 1_000
    } else {
        ts
    };
    let (_, _, _, h, m, s, _) = zenpie_x::local_time::civil_local_from_unix_secs(secs);
    Some(format!("{h:02}:{m:02}:{s:02}"))
}

fn extract_hms_slice(raw: &str) -> Option<String> {
    let bytes = raw.trim().as_bytes();
    if bytes.len() >= 8
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2] == b':'
        && bytes[3].is_ascii_digit()
        && bytes[4].is_ascii_digit()
        && bytes[5] == b':'
        && bytes[6].is_ascii_digit()
        && bytes[7].is_ascii_digit()
    {
        return Some(raw.trim()[..8].to_string());
    }
    None
}

fn parse_level_token(raw: &str) -> Option<(ParsedLogLevel, &'static str)> {
    let cleaned = raw
        .trim()
        .trim_matches(|ch: char| matches!(ch, ':' | '[' | ']'));
    if cleaned.eq_ignore_ascii_case("error")
        || cleaned.eq_ignore_ascii_case("err")
        || cleaned.eq_ignore_ascii_case("fatal")
    {
        Some((ParsedLogLevel::Error, "ERROR"))
    } else if cleaned.eq_ignore_ascii_case("warn") || cleaned.eq_ignore_ascii_case("warning") {
        Some((ParsedLogLevel::Warn, "WARN"))
    } else if cleaned.eq_ignore_ascii_case("info") {
        Some((ParsedLogLevel::Info, "INFO"))
    } else if cleaned.eq_ignore_ascii_case("debug") {
        Some((ParsedLogLevel::Other, "DEBUG"))
    } else if cleaned.eq_ignore_ascii_case("trace") {
        Some((ParsedLogLevel::Other, "TRACE"))
    } else {
        None
    }
}

fn combine_plugin_and_target(plugin: Option<&str>, target: Option<&str>) -> Option<String> {
    let p = plugin.map(str::trim).filter(|s| !s.is_empty());
    let t = target.map(str::trim).filter(|s| !s.is_empty());
    match (p, t) {
        (Some(p), Some(t)) if p != t => Some(format!("{p} · {t}")),
        (Some(p), _) => Some(p.to_string()),
        (None, Some(t)) => Some(t.to_string()),
        (None, None) => None,
    }
}

fn parse_jsonl_log_line(trimmed: &str) -> Option<ParsedLogLine> {
    if !trimmed.starts_with('{') {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let obj = val.as_object()?;

    let ts_hms = obj
        .get("ts")
        .or_else(|| obj.get("timestamp"))
        .and_then(|v| match v {
            serde_json::Value::Number(n) => n.as_u64().and_then(format_log_ts_hms),
            serde_json::Value::String(s) => parse_iso8601_unix_secs(s)
                .and_then(format_log_ts_hms)
                .or_else(|| extract_hms_slice(s)),
            _ => None,
        });

    let (level, level_badge) = obj
        .get("level")
        .and_then(serde_json::Value::as_str)
        .and_then(parse_level_token)
        .map_or((ParsedLogLevel::Other, None), |(lvl, badge)| {
            (lvl, Some(badge.to_string()))
        });

    let source = combine_plugin_and_target(
        obj.get("plugin").and_then(serde_json::Value::as_str),
        obj.get("target").and_then(serde_json::Value::as_str),
    );

    let message = obj
        .get("message")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            obj.get("fields")
                .and_then(|f| f.get("message"))
                .and_then(serde_json::Value::as_str)
        })
        .map(ToString::to_string)
        .unwrap_or_else(|| trimmed.to_string());

    Some(ParsedLogLine {
        ts_hms,
        level,
        level_badge,
        source,
        message,
    })
}

fn split_first_ws_token(s: &str) -> Option<(&str, &str)> {
    let trimmed = s.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => Some((&trimmed[..idx], trimmed[idx..].trim_start())),
        None => Some((trimmed, "")),
    }
}

pub(in crate::ui) fn parse_single_log_line(
    raw: &str,
    inherited_level: Option<ParsedLogLevel>,
) -> ParsedLogLine {
    let trimmed = raw.trim();
    if let Some(jsonl) = parse_jsonl_log_line(trimmed) {
        return jsonl;
    }

    // Boot log prefix: `[boot 1700000000] message`
    if let Some(after_boot) = trimmed.strip_prefix("[boot ")
        && let Some((secs_str, rest)) = after_boot.split_once(']')
        && let Ok(secs) = secs_str.trim().parse::<u64>()
    {
        let msg = rest.trim();
        let lower = msg.to_ascii_lowercase();
        let (level, badge) = if lower.contains("error") || lower.contains("failed") {
            (ParsedLogLevel::Error, "ERROR")
        } else if lower.contains("warn") {
            (ParsedLogLevel::Warn, "WARN")
        } else {
            (ParsedLogLevel::Info, "INFO")
        };
        return ParsedLogLine {
            ts_hms: format_log_ts_hms(secs),
            level,
            level_badge: Some(badge.to_string()),
            source: Some("boot".to_string()),
            message: msg.to_string(),
        };
    }

    // Plain tracing line: `<ISO-8601> <LEVEL> <target>: <message>`
    // or `<YYYY-MM-DD> <HH:MM:SS...> <LEVEL> <target>: <message>`
    if let Some((tok1, rest1)) = split_first_ws_token(trimmed) {
        let mut ts_hms: Option<String> = None;
        let mut after_ts = trimmed;

        if let Some(secs) = parse_iso8601_unix_secs(tok1) {
            ts_hms = format_log_ts_hms(secs);
            after_ts = rest1;
        } else if let Some((tok2, rest2)) = split_first_ws_token(rest1) {
            let combined = format!("{tok1}T{tok2}");
            if let Some(secs) = parse_iso8601_unix_secs(&combined) {
                ts_hms = format_log_ts_hms(secs);
                after_ts = rest2;
            }
        }

        if let Some((lvl_tok, after_lvl)) = split_first_ws_token(after_ts)
            && let Some((level, badge)) = parse_level_token(lvl_tok)
        {
            let (source, message) = match after_lvl.split_once(": ") {
                Some((target, msg))
                    if !target.is_empty() && !target.contains(char::is_whitespace) =>
                {
                    (Some(target.to_string()), msg.to_string())
                }
                _ => (None, after_lvl.to_string()),
            };
            return ParsedLogLine {
                ts_hms,
                level,
                level_badge: Some(badge.to_string()),
                source,
                message,
            };
        }
    }

    // Indented continuation line (e.g. multi-line error detail / stack trace)
    let is_indented = raw.starts_with(' ') || raw.starts_with('\t');
    let fallback_level = if raw.contains(" ERROR ") || raw.contains("ERROR:") {
        ParsedLogLevel::Error
    } else if raw.contains(" WARN ") || raw.contains("WARN:") {
        ParsedLogLevel::Warn
    } else if raw.contains(" INFO ") || raw.contains("INFO:") {
        ParsedLogLevel::Info
    } else if is_indented {
        inherited_level.unwrap_or(ParsedLogLevel::Other)
    } else {
        ParsedLogLevel::Other
    };

    ParsedLogLine {
        ts_hms: None,
        level: fallback_level,
        level_badge: None,
        source: None,
        message: raw.to_string(),
    }
}

pub(in crate::ui) fn parse_and_filter_log_tail(
    content: &str,
    level_filter: usize,
    query: &str,
) -> Vec<ParsedLogLine> {
    let q = query.trim().to_lowercase();
    let mut last_level: Option<ParsedLogLevel> = None;
    let mut out = Vec::new();
    for raw_line in content.lines() {
        let parsed = parse_single_log_line(raw_line, last_level);
        if parsed.level_badge.is_some() {
            last_level = Some(parsed.level);
        }
        if parsed.level.matches_filter(level_filter) && parsed.matches_query(&q) {
            out.push(parsed);
        }
    }
    out
}
