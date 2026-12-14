//! 渐进式 MCP 工具披露的宿主薄调度与安全白名单校验层。
//!
//! 业务逻辑（双语同义词/词干检索排序、`initialize.instructions` 摘要拼接、元工具 Schema 合成、
//! 客户端前缀剥离解析）全部由活跃 `Slot::Mcp` 插件经 `ui-decl#invoke-action` 提供：
//! - `mcp-progressive-meta`
//! - `mcp-progressive-find`
//! - `mcp-progressive-resolve`
//!
//! 宿主严格保留安全边界：只向插件传递调用方已授权（`EffectiveScope` / zone-env 过滤）的
//! 工具目录视图，并强校验插件返回的所有工具 ID/名称必须落在该已授权集合内；若未激活
//! `Slot::Mcp` 或插件不支持对应动作，则平滑降级为极简本地兜底。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use zenpie_decl::LoadMode;
use zenpie_host::Slot;
use zenpie_host::wasm::unwrap_result;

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
    obj
}

fn entries_to_json(entries: &[CatalogEntry]) -> Vec<Value> {
    entries.iter().map(catalog_item_json).collect()
}

fn entry_refs_to_json(entries: &[&CatalogEntry]) -> Vec<Value> {
    entries.iter().map(|e| catalog_item_json(e)).collect()
}

async fn invoke_mcp_progressive_action(s: &Shared, call: Value) -> Option<Value> {
    let plugin_id = s.bus.active(Slot::Mcp)?.plugin_id;
    let call_ctx = s.call_ctx_for_scope(
        CONTROL_BUDGET,
        zenpie_x::proxy::ProxyScope::McpAndTools {
            plugin_id: Some(&plugin_id),
        },
    );
    let payload = serde_json::to_vec(&json!({
        "module": "default",
        "call": call,
    }))
    .ok()?;

    if let Ok(plugin) = s.loader.plugin(&plugin_id).await {
        let out = plugin
            .call(&call_ctx, "ui-decl", "invoke-action", payload)
            .await
            .ok()?;
        return unwrap_result(out.value.unwrap_or(Value::Null)).ok();
    }

    let raw = s
        .bus
        .invoke(&call_ctx, Slot::Mcp, "ui-decl#invoke-action", &payload)
        .await
        .ok()?;
    let val: Value = serde_json::from_slice(&raw).ok()?;
    unwrap_result(val).ok()
}

fn fallback_summary(desc: &str, max_chars: usize) -> String {
    let first = desc.trim().lines().next().unwrap_or("").trim();
    if first.chars().count() <= max_chars {
        first.to_string()
    } else {
        let head: String = first.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

pub(super) fn fallback_instructions(entries: &[CatalogEntry]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let has_dynamic = entries.iter().any(|e| e.load_mode == LoadMode::Dynamic);
    let names: Vec<&str> = entries.iter().take(6).map(|e| e.name.as_str()).collect();
    let suffix = if entries.len() > names.len() {
        format!(", and {} more", entries.len() - names.len())
    } else {
        String::new()
    };
    let guidance = if has_dynamic {
        "On-demand tools are hidden from tools/list until discovered: call zenpie_find_tools(query) (or query=\"\" to list all) to load input schemas, then invoke them with zenpie_call_tool(name, arguments)."
    } else {
        "All enabled tools are declared directly in tools/list."
    };
    Some(format!(
        "ZenPie MCP tools: {}{suffix}\n{guidance}",
        names.join(", ")
    ))
}

pub(super) fn fallback_meta_tools(dynamic_entries: &[&CatalogEntry]) -> Vec<Value> {
    if dynamic_entries.is_empty() {
        return Vec::new();
    }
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

fn fallback_matches_query(query: &str, name: &str, description: &str) -> bool {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    let hay = format!(
        "{} {}",
        name.to_ascii_lowercase(),
        description.to_ascii_lowercase()
    );
    if hay.contains(&q) {
        return true;
    }
    let tokens: Vec<&str> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    !tokens.is_empty() && tokens.iter().all(|tok| hay.contains(tok))
}

#[cfg(test)]
pub(in crate::gateway::inference) fn matches_find_tools_query(
    query: &str,
    name: &str,
    description: &str,
) -> bool {
    fallback_matches_query(query, name, description)
}

fn authorized_index<'a>(
    entries: &[&'a CatalogEntry],
) -> (BTreeMap<&'a str, usize>, BTreeMap<&'a str, Vec<usize>>) {
    let mut by_id = BTreeMap::new();
    let mut by_name: BTreeMap<&'a str, Vec<usize>> = BTreeMap::new();
    for (idx, e) in entries.iter().enumerate() {
        by_id.insert(e.id.as_str(), idx);
        by_name.entry(e.name.as_str()).or_default().push(idx);
    }
    (by_id, by_name)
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
    if let Some(name) = item
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        && let Some(idxs) = by_name.get(name)
        && idxs.len() == 1
    {
        return Some(idxs[0]);
    }
    None
}

/// 校验证明：仅放行属于调用方已授权 `dynamic_entries` 的工具条目，绝不信任插件越权注入。
pub(super) fn validate_find_response<'a>(
    resp: &Value,
    dynamic_entries: &[&'a CatalogEntry],
) -> ProgressiveFindPlan<'a> {
    let (by_id, by_name) = authorized_index(dynamic_entries);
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

    let collect_authorized_summaries = |field: &str| -> Vec<Value> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for item in resp
            .get(field)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(idx) = lookup_authorized_idx(item, &by_id, &by_name) else {
                continue;
            };
            if seen.insert(idx) {
                let e = dynamic_entries[idx];
                let summary = item
                    .get("summary")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| fallback_summary(&e.description, 88));
                out.push(json!({"name": e.name, "summary": summary}));
            }
        }
        out
    };

    ProgressiveFindPlan {
        hits,
        more: collect_authorized_summaries("more"),
        available_catalog: collect_authorized_summaries("available_catalog"),
        hint: resp
            .get("hint")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    }
}

pub(super) fn fallback_find_tools<'a>(
    query: &str,
    dynamic_entries: &[&'a CatalogEntry],
) -> ProgressiveFindPlan<'a> {
    let matched: Vec<&CatalogEntry> = dynamic_entries
        .iter()
        .copied()
        .filter(|e| fallback_matches_query(query, &e.name, &e.description))
        .collect();
    let mut hits = Vec::new();
    let mut more = Vec::new();
    for (idx, e) in matched.into_iter().enumerate() {
        if query.trim().is_empty() || idx < MAX_FULL_SCHEMA_HITS {
            hits.push(e);
        } else {
            more.push(json!({
                "name": e.name,
                "summary": fallback_summary(&e.description, 88),
            }));
        }
    }
    let (available_catalog, hint) = if hits.is_empty()
        && !query.trim().is_empty()
        && !dynamic_entries.is_empty()
    {
        (
            dynamic_entries
                .iter()
                .take(24)
                .map(|e| json!({"name": e.name, "summary": fallback_summary(&e.description, 88)}))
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

/// 校验证明：仅当插件返回 `matched == true` 且 `id` 严格匹配当前授权目录中某一项时放行。
pub(super) fn validate_resolve_response<'a>(
    resp: &Value,
    entries: &'a [CatalogEntry],
) -> Option<&'a CatalogEntry> {
    if resp.get("matched").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    if let Some(id) = resp
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let found = entries.iter().find(|e| e.id == id);
        if found.is_none() {
            tracing::warn!(id, "mcp 插件 progressive-resolve 返回未授权工具 ID，已拦截");
        }
        return found;
    }
    None
}

pub(super) fn fallback_resolve_entry<'a>(
    entries: &'a [CatalogEntry],
    requested: &str,
) -> Option<&'a CatalogEntry> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return None;
    }
    entries
        .iter()
        .find(|e| e.name == trimmed)
        .or_else(|| entries.iter().find(|e| e.id == trimmed))
        .or_else(|| {
            entries
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(trimmed))
        })
}

pub(super) async fn progressive_instructions(
    s: &Shared,
    entries: &[CatalogEntry],
) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    if let Some(resp) = invoke_mcp_progressive_action(
        s,
        json!({
            "action": "mcp-progressive-meta",
            "mode": "initialize",
            "entries": entries_to_json(entries),
        }),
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
    if let Some(resp) = invoke_mcp_progressive_action(
        s,
        json!({
            "action": "mcp-progressive-meta",
            "mode": "tools_list",
            "entries": entry_refs_to_json(dynamic_entries),
        }),
    )
    .await
        && let Some(tools) = resp.get("meta_tools").and_then(Value::as_array)
        && !tools.is_empty()
    {
        return tools.clone();
    }
    fallback_meta_tools(dynamic_entries)
}

pub(super) async fn progressive_find<'a>(
    s: &Shared,
    query: &str,
    dynamic_entries: &[&'a CatalogEntry],
) -> ProgressiveFindPlan<'a> {
    if let Some(resp) = invoke_mcp_progressive_action(
        s,
        json!({
            "action": "mcp-progressive-find",
            "query": query,
            "max_full_hits": MAX_FULL_SCHEMA_HITS,
            "entries": entry_refs_to_json(dynamic_entries),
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
    if entries.is_empty() || requested.trim().is_empty() {
        return None;
    }
    if let Some(resp) = invoke_mcp_progressive_action(
        s,
        json!({
            "action": "mcp-progressive-resolve",
            "requested": requested,
            "entries": entries_to_json(entries),
        }),
    )
    .await
    {
        return validate_resolve_response(&resp, entries);
    }
    fallback_resolve_entry(entries, requested)
}
