use std::collections::{BTreeMap, BTreeSet};

use zenpie_decl::LoadMode;
use zenpie_host::Slot;
use zenpie_x::json::{Value, json};

use super::CatalogEntry;
use crate::gateway::Shared;
use crate::gateway::inference::CONTROL_BUDGET;

const MAX_FULL_SCHEMA_HITS: usize = 8;

pub(super) struct ProgressiveFindPlan<'a> {
    pub(super) hits: Vec<&'a CatalogEntry>,
    pub(super) more: Vec<Value>,
    pub(super) available_catalog: Vec<Value>,
    pub(super) hint: Option<String>,
}

fn catalog_item_json(entry: &CatalogEntry) -> Value {
    let mut obj = json!({
        "id": entry.id,
        "name": entry.name,
        "description": entry.description,
        "load_mode": entry.load_mode.as_str(),
        "placeholder": entry.placeholder,
    });
    if let Some((pid, tool)) = &entry.plugin_tool {
        obj["plugin_tool"] = json!({"plugin_id": pid, "tool": tool});
    }
    if let Some((pid, tool)) = &entry.peer {
        obj["peer"] = json!({"id": pid, "tool": tool});
    }
    if !entry.keywords.is_empty() {
        obj["keywords"] = json!(entry.keywords);
    }
    obj
}

fn entries_json<'a>(entries: impl IntoIterator<Item = &'a CatalogEntry>) -> Vec<Value> {
    entries.into_iter().map(catalog_item_json).collect()
}

async fn invoke_progressive(s: &Shared, call: Value) -> Option<Value> {
    let plugin_id = s.bus.active(Slot::Mcp)?.plugin_id;
    let call_ctx = s.call_ctx_for_scope(
        CONTROL_BUDGET,
        zenpie_x::proxy::ProxyScope::McpAndTools {
            plugin_id: Some(&plugin_id),
        },
    );
    crate::gateway::tools_reflect::invoke_ui_action(
        s,
        Slot::Mcp,
        &plugin_id,
        "default",
        call,
        &call_ctx,
    )
    .await
    .ok()
}

fn summary_item(e: &CatalogEntry, custom: Option<&str>) -> Value {
    let summary = custom
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let first = e.description.trim().lines().next().unwrap_or("").trim();
            if first.chars().count() <= 88 {
                first.to_string()
            } else {
                format!("{}…", first.chars().take(87).collect::<String>())
            }
        });
    json!({"name": e.name, "summary": summary})
}

fn fallback_instructions(entries: &[CatalogEntry]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let names: Vec<&str> = entries.iter().take(6).map(|e| e.name.as_str()).collect();
    let suffix = if entries.len() > names.len() {
        format!(", and {} more", entries.len() - names.len())
    } else {
        String::new()
    };
    let guidance = if entries.iter().any(|e| e.load_mode == LoadMode::Dynamic) {
        "On-demand tools are hidden from tools/list until discovered: call zenpie_find_tools(query) (or query=\"\" to list all) to load input schemas, then invoke them with zenpie_call_tool(name, arguments)."
    } else {
        "All enabled tools are declared directly in tools/list."
    };
    Some(format!(
        "ZenPie MCP tools: {}{suffix}\n{guidance}",
        names.join(", ")
    ))
}

fn fallback_meta_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "zenpie_find_tools",
            "description": "Search on-demand tools by keyword (or pass empty query \"\" to list all) and retrieve their input schemas before calling zenpie_call_tool.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Keywords describing the capability you need, or empty string \"\" to list all available on-demand tools."
                    }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "zenpie_call_tool",
            "description": "Invoke an on-demand tool discovered via zenpie_find_tools by its tool name and JSON arguments.",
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

fn matches_query(query: &str, e: &CatalogEntry) -> bool {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    let hay = if e.keywords.is_empty() {
        format!("{} {}", e.name, e.description)
    } else {
        format!("{} {} {}", e.name, e.description, e.keywords.join(" "))
    }
    .to_ascii_lowercase();
    if hay.contains(&q) {
        return true;
    }
    let mut tokens = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .peekable();
    tokens.peek().is_some() && tokens.all(|tok| hay.contains(tok))
}

fn lookup_authorized_idx(
    item: &Value,
    by_id: &BTreeMap<&str, usize>,
    by_name: &BTreeMap<&str, Vec<usize>>,
) -> Option<usize> {
    if let Some(id) = item
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        && let Some(&idx) = by_id.get(id)
    {
        return Some(idx);
    }
    let name = item
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let idxs = by_name.get(name)?;
    (idxs.len() == 1).then(|| idxs[0])
}

fn validate_find_response<'a>(
    resp: &Value,
    dynamic_entries: &[&'a CatalogEntry],
) -> ProgressiveFindPlan<'a> {
    let mut by_id = BTreeMap::new();
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (idx, e) in dynamic_entries.iter().enumerate() {
        by_id.insert(e.id.as_str(), idx);
        by_name.entry(e.name.as_str()).or_default().push(idx);
    }
    let mut seen_hits = BTreeSet::new();
    let mut hits = Vec::new();
    for item in resp
        .get("hits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(idx) = lookup_authorized_idx(item, &by_id, &by_name) else {
            tracing::warn!("mcp 插件 progressive-find 返回未授权工具条目，已拦截");
            continue;
        };
        if seen_hits.insert(idx) {
            hits.push(dynamic_entries[idx]);
        }
    }
    let collect = |field: &str| {
        let mut seen = BTreeSet::new();
        resp.get(field)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| {
                let idx = lookup_authorized_idx(item, &by_id, &by_name)?;
                seen.insert(idx).then(|| {
                    summary_item(
                        dynamic_entries[idx],
                        item.get("summary").and_then(Value::as_str),
                    )
                })
            })
            .collect()
    };
    ProgressiveFindPlan {
        hits,
        more: collect("more"),
        available_catalog: collect("available_catalog"),
        hint: resp
            .get("hint")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    }
}

fn fallback_find_tools<'a>(
    query: &str,
    dynamic_entries: &[&'a CatalogEntry],
) -> ProgressiveFindPlan<'a> {
    let empty_q = query.trim().is_empty();
    let (mut hits, mut more) = (Vec::new(), Vec::new());
    for (idx, &e) in dynamic_entries
        .iter()
        .filter(|e| matches_query(query, e))
        .enumerate()
    {
        if empty_q || idx < MAX_FULL_SCHEMA_HITS {
            hits.push(e);
        } else {
            more.push(summary_item(e, None));
        }
    }
    let (available_catalog, hint) = if hits.is_empty() && !empty_q && !dynamic_entries.is_empty() {
        (
            dynamic_entries
                .iter()
                .take(24)
                .map(|e| summary_item(e, None))
                .collect(),
            Some(format!(
                "No exact match for `{query}`. Available on-demand tools are listed in `available_catalog`; call zenpie_find_tools with an English keyword from `available_catalog` or empty query \"\" to load full schemas."
            )),
        )
    } else {
        (Vec::new(), None)
    };
    ProgressiveFindPlan {
        hits,
        more,
        available_catalog,
        hint,
    }
}

pub(super) async fn progressive_instructions(
    s: &Shared,
    entries: &[CatalogEntry],
) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    if let Some(resp) = invoke_progressive(
        s,
        json!({"action": "mcp-progressive-meta", "mode": "initialize", "entries": entries_json(entries)}),
    )
    .await
    {
        return resp
            .get("instructions")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_string);
    }
    fallback_instructions(entries)
}

pub(super) async fn progressive_meta_tools(
    s: &Shared,
    dynamic_entries: &[&CatalogEntry],
) -> Vec<Value> {
    if dynamic_entries.is_empty() {
        return Vec::new();
    }
    if let Some(resp) = invoke_progressive(
        s,
        json!({"action": "mcp-progressive-meta", "mode": "tools_list", "entries": entries_json(dynamic_entries.iter().copied())}),
    )
    .await
        && let Some(tools) = resp.get("meta_tools").and_then(Value::as_array)
        && !tools.is_empty()
    {
        return tools.clone();
    }
    fallback_meta_tools()
}

pub(super) async fn progressive_find<'a>(
    s: &Shared,
    query: &str,
    dynamic_entries: &[&'a CatalogEntry],
) -> ProgressiveFindPlan<'a> {
    if let Some(resp) = invoke_progressive(
        s,
        json!({
            "action": "mcp-progressive-find",
            "query": query,
            "max_full_hits": MAX_FULL_SCHEMA_HITS,
            "entries": entries_json(dynamic_entries.iter().copied()),
        }),
    )
    .await
    {
        return validate_find_response(&resp, dynamic_entries);
    }
    fallback_find_tools(query, dynamic_entries)
}

pub(super) async fn progressive_resolve<'a>(
    s: &Shared,
    entries: &'a [CatalogEntry],
    requested: &str,
) -> Option<&'a CatalogEntry> {
    let trimmed = requested.trim();
    if entries.is_empty() || trimmed.is_empty() {
        return None;
    }
    if let Some(exact) = entries
        .iter()
        .find(|e| e.name == trimmed)
        .or_else(|| entries.iter().find(|e| e.id == trimmed))
    {
        return Some(exact);
    }
    if let Some(resp) = invoke_progressive(
        s,
        json!({"action": "mcp-progressive-resolve", "requested": requested, "entries": entries_json(entries)}),
    )
    .await
    {
        if resp.get("matched").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        let id = resp.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())?;
        let found = entries.iter().find(|e| e.id == id);
        if found.is_none() {
            tracing::warn!(id, "mcp 插件 progressive-resolve 返回未授权工具 ID，已拦截");
        }
        return found;
    }
    entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(trimmed))
}
