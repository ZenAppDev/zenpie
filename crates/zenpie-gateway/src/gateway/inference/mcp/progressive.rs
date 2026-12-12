//! Progressive-disclosure catalog summaries, MCP `initialize.instructions`, dynamic
//! `zenpie_find_tools` metadata, bilingual/stemmed search ranking, and forgiving tool-name resolution
//! modeled on `yetone/magpie`'s MCP router patterns (`hub_mcp.go` / `hub_ondemand.go`).

use std::collections::BTreeMap;

use serde_json::{Value, json};
use zenpie_decl::LoadMode;

use super::CatalogEntry;

/// Pi's `MAX_SERVER_DESCRIPTION_CHARS` (250 chars) for the opening single-line capability summary.
pub(super) const HUB_LINE_MAX_CHARS: usize = 250;
/// Maximum character budget for `zenpie_find_tools` description (`magpie` `hubFindSayMax`).
pub(super) const FIND_TOOLS_DESC_MAX_CHARS: usize = 1_200;
/// Maximum character budget for MCP `initialize` `instructions` (half of Claude Code's 4096 cap).
pub(super) const INSTRUCTIONS_MAX_CHARS: usize = 2_000;
/// Maximum full-schema results returned inline by `zenpie_find_tools` (top ranked).
pub(super) const MAX_FULL_SCHEMA_HITS: usize = 8;

/// Common English stop words ignored when tokenizing natural-language `zenpie_find_tools` queries.
const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "any", "are", "as", "at", "be", "by", "can", "do", "for", "from", "get",
    "help", "how", "i", "in", "into", "is", "it", "mcp", "me", "my", "of", "on", "or", "please",
    "some", "that", "the", "this", "to", "tool", "tools", "use", "using", "want", "with", "you",
];

/// Bilingual CJK -> English capability synonym pairs so Chinese queries (e.g. `"生图"`, `"图片生成"`,
/// `"联网搜索"`) reliably discover English-described tools.
const CJK_SYNONYMS: &[(&str, &[&str])] = &[
    ("生图", &["image", "generate", "generate_image"]),
    ("画图", &["image", "generate", "generate_image"]),
    ("绘图", &["image", "generate", "generate_image"]),
    ("作图", &["image", "generate", "generate_image"]),
    ("出图", &["image", "generate", "generate_image"]),
    ("图片", &["image", "generate_image"]),
    ("图像", &["image", "generate_image"]),
    ("插画", &["image", "generate_image"]),
    ("海报", &["image", "generate_image"]),
    ("修图", &["image", "edit", "generate_image"]),
    ("视频", &["video", "generate_video"]),
    ("生视频", &["video", "generate_video"]),
    ("动画", &["video", "generate_video"]),
    ("结果", &["result", "generation_result", "poll"]),
    ("进度", &["result", "generation_result", "poll"]),
    ("搜索", &["search", "web", "web_search"]),
    ("联网", &["search", "web", "web_search"]),
    ("检索", &["search", "web", "query"]),
    ("网页", &["fetch", "web", "page", "url"]),
    ("抓取", &["fetch", "web", "url"]),
    ("文档", &["docs", "documentation", "context7"]),
    ("代码库", &["github", "repo", "repository"]),
    ("仓库", &["github", "repo", "repository"]),
];

/// Truncate `s` cleanly to at most `max_chars` Unicode scalar values, appending `…` when cut.
pub(super) fn truncate_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let head: String = s.chars().take(max_chars - 1).collect();
    let trimmed =
        head.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':'));
    format!("{trimmed}…")
}

/// Extract the concise first clause of a tool/server description for compact catalog summaries.
pub(super) fn first_clause(desc: &str, max_chars: usize) -> String {
    let trimmed = desc.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let first_line = trimmed.lines().next().unwrap_or(trimmed).trim();
    let cut = first_line
        .find(". ")
        .or_else(|| first_line.find('。'))
        .or_else(|| first_line.find(';'))
        .or_else(|| first_line.find('；'))
        .map(|idx| &first_line[..idx])
        .unwrap_or(first_line)
        .trim()
        .trim_end_matches('.');
    truncate_chars(cut, max_chars)
}

/// Friendly group key for summarizing entries in `initialize.instructions` and `zenpie_find_tools`.
fn entry_group_label(entry: &CatalogEntry) -> String {
    if let Some((plugin_id, _)) = &entry.plugin_tool {
        return match plugin_id.as_str() {
            "tools-media-gen" => "media-gen".into(),
            "tools-web-search" => "web-search".into(),
            other => other.strip_prefix("tools-").unwrap_or(other).to_string(),
        };
    }
    if let Some((peer_id, _)) = &entry.peer {
        return format!("peer:{peer_id}");
    }
    if let Some((server, _)) = entry.id.split_once("::") {
        return server.strip_prefix("mcp-").unwrap_or(server).to_string();
    }
    entry.name.clone()
}

/// Build the compact single-line capability digest (`<= 250` chars, matching Pi's prompt line limit).
pub(super) fn build_hub_summary_line(entries: &[CatalogEntry], max_chars: usize) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::new();
    for entry in entries {
        if entry.placeholder {
            let label = entry.description.trim();
            let item = if !label.is_empty() && !label.eq_ignore_ascii_case(&entry.name) {
                format!("{} ({})", entry.name, truncate_chars(label, 28))
            } else {
                entry.name.clone()
            };
            parts.push(item);
        } else {
            let clause = first_clause(&entry.description, 34);
            if clause.is_empty() {
                parts.push(entry.name.clone());
            } else {
                parts.push(format!("{} ({clause})", entry.name));
            }
        }
    }

    let prefix = "ZenPie MCP tools: ";
    let mut line = String::from(prefix);
    let mut included = 0usize;
    for (idx, part) in parts.iter().enumerate() {
        let sep = if idx == 0 { "" } else { ", " };
        let remaining_after = parts.len().saturating_sub(idx + 1);
        let tail_reserve = if remaining_after > 0 {
            format!(", and {remaining_after} more").chars().count()
        } else {
            0
        };
        let next_len = line.chars().count() + sep.chars().count() + part.chars().count();
        if next_len + tail_reserve <= max_chars {
            line.push_str(sep);
            line.push_str(part);
            included += 1;
        } else {
            // Try bare name without clause if still fits
            let bare = &entries[idx].name;
            let bare_len = line.chars().count() + sep.chars().count() + bare.chars().count();
            if bare_len + tail_reserve <= max_chars {
                line.push_str(sep);
                line.push_str(bare);
                included += 1;
            } else {
                break;
            }
        }
    }
    if included == 0 {
        return truncate_chars(&format!("{prefix}{}", parts[0]), max_chars);
    }
    let omitted = parts.len().saturating_sub(included);
    if omitted > 0 {
        line.push_str(&format!(", and {omitted} more"));
    }
    truncate_chars(&line, max_chars)
}

/// Build the structured multi-line breakdown of visible tools/servers within `max_chars`.
fn build_catalog_details(entries: &[CatalogEntry], max_chars: usize) -> String {
    if entries.is_empty() || max_chars == 0 {
        return String::new();
    }
    let mut groups: BTreeMap<String, Vec<&CatalogEntry>> = BTreeMap::new();
    for entry in entries {
        groups
            .entry(entry_group_label(entry))
            .or_default()
            .push(entry);
    }
    let mut lines: Vec<String> = Vec::new();
    for (group, items) in groups {
        let mut fragments = Vec::new();
        for item in items {
            if item.placeholder {
                let desc = first_clause(&item.description, 48);
                if desc.is_empty() {
                    fragments.push(format!("{} (dynamic MCP server)", item.name));
                } else {
                    fragments.push(format!("{} ({desc}, dynamic MCP server)", item.name));
                }
            } else {
                let clause = first_clause(&item.description, 56);
                let mode_tag = if item.load_mode == LoadMode::Dynamic {
                    " [on-demand]"
                } else {
                    ""
                };
                if clause.is_empty() {
                    fragments.push(format!("{}{mode_tag}", item.name));
                } else {
                    fragments.push(format!("{}{mode_tag}: {clause}", item.name));
                }
            }
        }
        lines.push(format!("- {group}: {}", fragments.join("; ")));
    }
    let mut out = String::new();
    for (idx, line) in lines.iter().enumerate() {
        let sep = if idx == 0 { "" } else { "\n" };
        if out.chars().count() + sep.chars().count() + line.chars().count() <= max_chars {
            out.push_str(sep);
            out.push_str(line);
        } else {
            let rem = lines.len().saturating_sub(idx);
            let note = format!("{sep}- ... and {rem} more groups");
            if out.chars().count() + note.chars().count() <= max_chars {
                out.push_str(&note);
            }
            break;
        }
    }
    out
}

/// Build MCP `initialize` `result.instructions` tailored to the caller's enabled catalog.
///
/// The first line stays within `HUB_LINE_MAX_CHARS` (250 chars) so clients like Pi that show only
/// the server's opening summary line in the system prompt immediately expose every capability
/// (e.g. `generate_image`, `generate_video`, `web_search`, `fetch`, GitHub, Context7).
pub(super) fn build_initialize_instructions(entries: &[CatalogEntry]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let summary_line = build_hub_summary_line(entries, HUB_LINE_MAX_CHARS);
    let has_dynamic = entries.iter().any(|e| e.load_mode == LoadMode::Dynamic);
    let guidance = if has_dynamic {
        "On-demand tools are hidden from tools/list until discovered: call zenpie_find_tools(query) (or query=\"\" to list all) to load input schemas, then invoke them with zenpie_call_tool(name, arguments)."
    } else {
        "All enabled tools are declared directly in tools/list."
    };

    let fixed_len = summary_line.chars().count() + guidance.chars().count() + 4;
    let detail_budget = INSTRUCTIONS_MAX_CHARS.saturating_sub(fixed_len);
    let details = build_catalog_details(entries, detail_budget);

    let full = if details.is_empty() {
        format!("{summary_line}\n{guidance}")
    } else {
        format!("{summary_line}\n{guidance}\n{details}")
    };
    Some(truncate_chars(&full, INSTRUCTIONS_MAX_CHARS))
}

/// Build the progressive-disclosure meta-tools (`zenpie_find_tools` + `zenpie_call_tool`) with
/// dynamically populated descriptions naming the caller's real on-demand tools and servers.
pub(super) fn build_meta_tools(dynamic_entries: &[&CatalogEntry]) -> Vec<Value> {
    let owned: Vec<CatalogEntry> = dynamic_entries.iter().map(|e| (*e).clone()).collect();
    let find_desc = if owned.is_empty() {
        "Search the progressively-loaded ZenPie tool catalog. Pass an empty query \"\" to list all available on-demand tools with their input schemas.".to_string()
    } else {
        let summary_line = build_hub_summary_line(&owned, HUB_LINE_MAX_CHARS);
        let usage = "Search on-demand tools by English keyword (or pass empty query \"\" to list all) and retrieve their input schemas before calling zenpie_call_tool.";
        let fixed_len = summary_line.chars().count() + usage.chars().count() + 4;
        let detail_budget = FIND_TOOLS_DESC_MAX_CHARS.saturating_sub(fixed_len);
        let details = build_catalog_details(&owned, detail_budget);
        let combined = if details.is_empty() {
            format!("{summary_line}\n{usage}")
        } else {
            format!("{summary_line}\n{usage}\n{details}")
        };
        truncate_chars(&combined, FIND_TOOLS_DESC_MAX_CHARS)
    };

    let example_names: Vec<&str> = dynamic_entries
        .iter()
        .filter(|e| !e.placeholder)
        .map(|e| e.name.as_str())
        .take(4)
        .collect();
    let call_desc = if example_names.is_empty() {
        "Invoke an on-demand tool discovered via zenpie_find_tools by its tool name and JSON arguments."
            .to_string()
    } else {
        format!(
            "Invoke an on-demand tool discovered via zenpie_find_tools (e.g. {}) with its JSON arguments.",
            example_names.join(", ")
        )
    };

    vec![
        json!({
            "name": "zenpie_find_tools",
            "description": find_desc,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Keywords describing the capability you need (e.g. \"image\", \"video\", \"web search\", \"github\"), or empty string \"\" to list all available on-demand tools."
                    }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "zenpie_call_tool",
            "description": call_desc,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Exact tool name returned by zenpie_find_tools."
                    },
                    "arguments": {
                        "type": "object",
                        "description": "JSON arguments matching the tool's inputSchema."
                    }
                },
                "required": ["name"]
            }
        }),
    ]
}

/// Lightweight English morphological stemmer (`generation` -> `generat`, `images` -> `imag`, etc.)
/// preserving at least 3 leading characters so short unrelated words never collide.
fn stem_ascii_word(word: &str) -> String {
    let w = word.to_ascii_lowercase();
    if !w.is_ascii() || w.len() < 4 {
        return w;
    }
    for suffix in ["ations", "ation", "itions", "ition", "ments", "ment"] {
        if let Some(stem) = w.strip_suffix(suffix)
            && stem.len() >= 3
        {
            return stem.to_string();
        }
    }
    for suffix in ["ating", "ting", "ing", "ates", "ated", "ate", "ies"] {
        if let Some(stem) = w.strip_suffix(suffix)
            && stem.len() >= 3
        {
            return stem.to_string();
        }
    }
    for suffix in ["es", "ed", "s", "e"] {
        if let Some(stem) = w.strip_suffix(suffix)
            && stem.len() >= 3
        {
            return stem.to_string();
        }
    }
    w
}

fn split_identifier_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn expand_query_terms(query: &str) -> Vec<String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut terms: Vec<String> = Vec::new();

    // Expand bilingual CJK keywords into English capability terms.
    for (cn, en_list) in CJK_SYNONYMS {
        if q.contains(cn) {
            for &en in *en_list {
                if !terms.iter().any(|t| t == en) {
                    terms.push(en.to_string());
                }
            }
        }
    }

    // Split ASCII/alphanumeric words, filtering stop words.
    for raw in q.split(|c: char| !c.is_alphanumeric()) {
        if raw.is_empty() {
            continue;
        }
        if raw.is_ascii() {
            if raw.len() == 1 || STOP_WORDS.contains(&raw) {
                continue;
            }
            if !terms.iter().any(|t| t == raw) {
                terms.push(raw.to_string());
            }
        } else if terms.is_empty() {
            // Preserve unmatched non-ASCII term so non-ASCII tools still match verbatim.
            terms.push(raw.to_string());
        }
    }
    terms
}

fn word_matches_corpus(
    term: &str,
    corpus_words: &[String],
    corpus_stems: &[String],
    raw: &str,
) -> bool {
    if raw.contains(term) {
        return true;
    }
    let term_stem = stem_ascii_word(term);
    term_stem.len() >= 3
        && (corpus_stems.iter().any(|s| s == &term_stem)
            || corpus_words.iter().any(|w| {
                w.starts_with(&term_stem) || (w.len() >= 4 && term.starts_with(w.as_str()))
            }))
}

/// Score a catalog tool against `query`: `None` if unrelated, `Some(score)` with higher score = better.
pub(super) fn score_find_tools_query(query: &str, name: &str, description: &str) -> Option<u32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(1);
    }
    let name_low = name.to_lowercase();
    let desc_low = description.to_lowercase();
    if name_low == q {
        return Some(1_000);
    }
    let haystack = format!("{name_low} {desc_low}");
    if haystack.contains(&q) {
        return Some(if name_low.contains(&q) { 500 } else { 250 });
    }

    let terms = expand_query_terms(&q);
    if terms.is_empty() {
        return Some(1);
    }

    let name_words = split_identifier_words(&name_low);
    let name_stems: Vec<String> = name_words.iter().map(|w| stem_ascii_word(w)).collect();
    let desc_words = split_identifier_words(&desc_low);
    let desc_stems: Vec<String> = desc_words.iter().map(|w| stem_ascii_word(w)).collect();

    let mut matched_terms = 0usize;
    let mut name_hits = 0usize;
    let mut score = 0u32;

    for term in &terms {
        let in_name = word_matches_corpus(term, &name_words, &name_stems, &name_low);
        let in_desc = !in_name && word_matches_corpus(term, &desc_words, &desc_stems, &desc_low);
        if in_name {
            matched_terms += 1;
            name_hits += 1;
            score += 30;
        } else if in_desc {
            matched_terms += 1;
            score += 10;
        }
    }

    if matched_terms == 0 {
        return None;
    }

    // Require either:
    // - exact/all terms matched, OR
    // - at least 2/3 of query terms matched (or >=1 name hit when query has CJK-expanded synonyms)
    let has_non_ascii_query = !q.is_ascii();
    let clears = matched_terms == terms.len()
        || (matched_terms * 3 >= terms.len() * 2 && (name_hits > 0 || matched_terms >= 2))
        || (has_non_ascii_query && name_hits > 0);
    clears.then_some(score)
}

/// Public predicate matching `query` against a tool's `name` and `description`.
#[cfg(test)]
pub(in crate::gateway::inference) fn matches_find_tools_query(
    query: &str,
    name: &str,
    description: &str,
) -> bool {
    score_find_tools_query(query, name, description).is_some()
}

/// Build the compact fallback catalog index returned when `zenpie_find_tools` finds zero hits,
/// so models immediately see every available on-demand tool instead of giving up silently.
pub(super) fn build_zero_hit_catalog_summary(dynamic_entries: &[&CatalogEntry]) -> Vec<Value> {
    dynamic_entries
        .iter()
        .take(24)
        .map(|e| {
            json!({
                "name": e.name,
                "summary": first_clause(&e.description, 88),
            })
        })
        .collect()
}

/// Resolve a requested tool name forgivingly (exact match first, then case-insensitive, then
/// stripping common client prefixes like `mcp__zenpie__`, `zenpie__`, or `tool:<plugin>::`).
pub(super) fn resolve_callable_entry<'a>(
    entries: &'a [CatalogEntry],
    requested: &str,
) -> Option<&'a CatalogEntry> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(exact) = entries.iter().find(|e| e.name == trimmed) {
        return Some(exact);
    }
    if let Some(by_id) = entries.iter().find(|e| e.id == trimmed) {
        return Some(by_id);
    }
    if let Some(ci) = entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(trimmed))
    {
        return Some(ci);
    }
    let stripped = trimmed
        .strip_prefix("mcp__zenpie__")
        .or_else(|| trimmed.strip_prefix("zenpie__"))
        .or_else(|| {
            trimmed
                .strip_prefix("tool:")
                .and_then(|rest| rest.split_once("::").map(|(_, tool)| tool))
        })?;
    let mut matches = entries
        .iter()
        .filter(|e| e.name.eq_ignore_ascii_case(stripped));
    let first = matches.next()?;
    // Only resolve stripped alias when unambiguous.
    matches.next().is_none().then_some(first)
}
