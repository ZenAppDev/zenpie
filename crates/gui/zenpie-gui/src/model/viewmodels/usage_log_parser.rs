fn parse_iso8601_unix_secs(raw: &str) -> Option<u64> {
    zenpie_x::local_time::parse_iso8601_unix_secs(raw, false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParsedLogLevel {
    Info,
    Warn,
    Error,
    Other,
}

impl ParsedLogLevel {
    pub fn matches_filter(self, f: usize) -> bool {
        match f {
            1 => self == Self::Info,
            2 => self == Self::Warn,
            3 => self == Self::Error,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLogLine {
    pub ts_hms: Option<String>,
    pub level: ParsedLogLevel,
    pub level_badge: Option<String>,
    pub source: Option<String>,
    pub message: String,
}

impl ParsedLogLine {
    pub fn matches_query(&self, q: &str) -> bool {
        q.is_empty()
            || self.message.to_lowercase().contains(q)
            || [&self.source, &self.level_badge, &self.ts_hms]
                .into_iter()
                .flatten()
                .any(|s| s.to_lowercase().contains(q))
    }
}

pub fn format_log_ts_hms(ts: u64) -> Option<String> {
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

pub fn extract_hms_slice(raw: &str) -> Option<String> {
    let t = raw.trim();
    let b = t.as_bytes();
    (b.len() >= 8
        && b[2] == b':'
        && b[5] == b':'
        && [0, 1, 3, 4, 6, 7]
            .into_iter()
            .all(|i| b[i].is_ascii_digit()))
    .then(|| t[..8].to_string())
}

pub fn parse_level_token(raw: &str) -> Option<(ParsedLogLevel, &'static str)> {
    match raw
        .trim()
        .trim_matches(|ch: char| matches!(ch, ':' | '[' | ']'))
        .to_ascii_lowercase()
        .as_str()
    {
        "error" | "err" | "fatal" => Some((ParsedLogLevel::Error, "ERROR")),
        "warn" | "warning" => Some((ParsedLogLevel::Warn, "WARN")),
        "info" => Some((ParsedLogLevel::Info, "INFO")),
        "debug" => Some((ParsedLogLevel::Other, "DEBUG")),
        "trace" => Some((ParsedLogLevel::Other, "TRACE")),
        _ => None,
    }
}

pub fn combine_plugin_and_target(plugin: Option<&str>, target: Option<&str>) -> Option<String> {
    match (
        plugin.map(str::trim).filter(|s| !s.is_empty()),
        target.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(p), Some(t)) if p != t => Some(format!("{p} · {t}")),
        (Some(p), _) => Some(p.to_string()),
        (None, Some(t)) => Some(t.to_string()),
        (None, None) => None,
    }
}

pub fn parse_jsonl_log_line(trimmed: &str) -> Option<ParsedLogLine> {
    if !trimmed.starts_with('{') {
        return None;
    }
    let val: zenpie_x::json::Value = zenpie_x::json::from_str(trimmed).ok()?;
    let obj = val.as_object()?;
    let ts_hms = obj
        .get("ts")
        .or_else(|| obj.get("timestamp"))
        .and_then(|v| match v {
            zenpie_x::json::Value::Number(n) => n.as_u64().and_then(format_log_ts_hms),
            zenpie_x::json::Value::String(s) => parse_iso8601_unix_secs(s)
                .and_then(format_log_ts_hms)
                .or_else(|| extract_hms_slice(s)),
            _ => None,
        });
    let (level, level_badge) = obj
        .get("level")
        .and_then(zenpie_x::json::Value::as_str)
        .and_then(parse_level_token)
        .map_or((ParsedLogLevel::Other, None), |(l, b)| {
            (l, Some(b.to_string()))
        });
    let source = combine_plugin_and_target(
        obj.get("plugin").and_then(zenpie_x::json::Value::as_str),
        obj.get("target").and_then(zenpie_x::json::Value::as_str),
    );
    let message = obj
        .get("message")
        .and_then(zenpie_x::json::Value::as_str)
        .or_else(|| {
            obj.get("fields")
                .and_then(|f| f.get("message"))
                .and_then(zenpie_x::json::Value::as_str)
        })
        .unwrap_or(trimmed)
        .to_string();
    Some(ParsedLogLine {
        ts_hms,
        level,
        level_badge,
        source,
        message,
    })
}

fn split_first_ws_token(s: &str) -> Option<(&str, &str)> {
    let t = s.trim_start();
    (!t.is_empty()).then(|| {
        t.find(char::is_whitespace)
            .map_or((t, ""), |i| (&t[..i], t[i..].trim_start()))
    })
}

pub fn parse_single_log_line(raw: &str, inherited_level: Option<ParsedLogLevel>) -> ParsedLogLine {
    let trimmed = raw.trim();
    if let Some(jsonl) = parse_jsonl_log_line(trimmed) {
        return jsonl;
    }
    if let Some(after) = trimmed.strip_prefix("[boot ")
        && let Some((secs_str, rest)) = after.split_once(']')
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
            level_badge: Some(badge.into()),
            source: Some("boot".into()),
            message: msg.into(),
        };
    }
    if let Some((tok1, rest1)) = split_first_ws_token(trimmed) {
        let (mut ts_hms, mut after_ts) = (None, trimmed);
        if let Some(secs) = parse_iso8601_unix_secs(tok1) {
            ts_hms = format_log_ts_hms(secs);
            after_ts = rest1;
        } else if let Some((tok2, rest2)) = split_first_ws_token(rest1)
            && let Some(secs) = parse_iso8601_unix_secs(&format!("{tok1}T{tok2}"))
        {
            ts_hms = format_log_ts_hms(secs);
            after_ts = rest2;
        }
        if let Some((lvl_tok, after_lvl)) = split_first_ws_token(after_ts)
            && let Some((level, badge)) = parse_level_token(lvl_tok)
        {
            let (source, message) = match after_lvl.split_once(": ") {
                Some((target, msg))
                    if !target.is_empty() && !target.contains(char::is_whitespace) =>
                {
                    (Some(target.into()), msg.into())
                }
                _ => (None, after_lvl.into()),
            };
            return ParsedLogLine {
                ts_hms,
                level,
                level_badge: Some(badge.into()),
                source,
                message,
            };
        }
    }
    let level = if raw.contains(" ERROR ") || raw.contains("ERROR:") {
        ParsedLogLevel::Error
    } else if raw.contains(" WARN ") || raw.contains("WARN:") {
        ParsedLogLevel::Warn
    } else if raw.contains(" INFO ") || raw.contains("INFO:") {
        ParsedLogLevel::Info
    } else if raw.starts_with([' ', '\t']) {
        inherited_level.unwrap_or(ParsedLogLevel::Other)
    } else {
        ParsedLogLevel::Other
    };
    ParsedLogLine {
        ts_hms: None,
        level,
        level_badge: None,
        source: None,
        message: raw.to_string(),
    }
}

pub fn parse_and_filter_log_tail(
    content: &str,
    level_filter: usize,
    query: &str,
) -> Vec<ParsedLogLine> {
    let q = query.trim().to_lowercase();
    let mut last_level = None;
    content
        .lines()
        .filter_map(|raw| {
            let parsed = parse_single_log_line(raw, last_level);
            if parsed.level_badge.is_some() {
                last_level = Some(parsed.level);
            }
            (parsed.level.matches_filter(level_filter) && parsed.matches_query(&q))
                .then_some(parsed)
        })
        .collect()
}
