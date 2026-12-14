//! Requested-vs-served model equivalence, mismatch detection, and route-alias classification.
//!
//! Strictly vendor-agnostic: strips generic `/`-separated paths, dot-prefixed region/namespace
//! qualifiers (e.g. `us.vendor.model-4-6-20250514-v1:0`), cloud revision tags (`-v1:0`),
//! routing modifiers (`:free`, `:thinking`), and strict snapshot/date suffixes while flagging
//! genuine upstream model substitutions or downgrades.

use crate::federation::TraceRow;

/// Confirmed mismatch between the routed/requested model sent to upstream and the
/// provider's actual returned `served_model`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ModelMismatch {
    pub(super) expected: String,
    pub(super) served: String,
}

fn is_real_model_id(raw: &str) -> bool {
    let s = raw.trim();
    !s.is_empty() && s != "—" && s != "-" && !s.starts_with("tool:")
}

fn is_lower_alpha_seg(seg: &str) -> bool {
    !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_lowercase())
}

fn is_region_qualifier(seg: &str) -> bool {
    matches!(
        seg,
        "us" | "eu"
            | "ap"
            | "apac"
            | "ca"
            | "sa"
            | "me"
            | "af"
            | "cn"
            | "jp"
            | "au"
            | "global"
            | "us-gov"
    )
}

/// Strip leading dot-prefixed cloud region/namespace qualifiers such as
/// `<region>.<namespace>.<model>` or `<namespace>.<model>` without disturbing version dots
/// (e.g. `model-4.5`, `v4.1`, `name.3-plus`).
fn strip_dot_namespace_prefix(model: &str) -> &str {
    let Some((seg1, after1)) = model.split_once('.') else {
        return model;
    };
    if is_region_qualifier(seg1)
        && let Some((seg2, after2)) = after1.split_once('.')
        && is_lower_alpha_seg(seg2)
        && !after2.is_empty()
        && !after2.starts_with(|c: char| c.is_ascii_digit())
    {
        return after2;
    }
    if is_lower_alpha_seg(seg1)
        && after1.contains('-')
        && !after1.starts_with(|c: char| c.is_ascii_digit())
    {
        return after1;
    }
    model
}

/// Strip cloud deployment revision suffixes of the form `-v<digits>:<digits>` (e.g. `-v1:0`).
/// Plain `-v<digits>` generation markers (like `model-v4`) are preserved intact.
fn strip_cloud_version_suffix(model: &str) -> &str {
    if let Some((base, tail)) = model.rsplit_once("-v")
        && !base.is_empty()
        && let Some((major, minor)) = tail.split_once(':')
        && !major.is_empty()
        && major.len() <= 2
        && major.bytes().all(|b| b.is_ascii_digit())
        && !minor.is_empty()
        && minor.len() <= 2
        && minor.bytes().all(|b| b.is_ascii_digit())
    {
        base
    } else {
        model
    }
}

/// Strip leading path/dot namespaces, cloud `-vN:N` suffixes, lowercase ASCII, and normalize
/// `digit.digit` -> `digit-digit` so `4.5` and `4-5` compare equal while preserving UTF-8.
fn canonicalize_model_id(raw: &str) -> String {
    let trimmed = raw.trim();
    let base = trimmed
        .rsplit_once('/')
        .map(|(_, tail)| tail.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed);
    let lower = base.to_ascii_lowercase();
    let unprefixed = strip_dot_namespace_prefix(&lower);
    let stripped = strip_cloud_version_suffix(unprefixed);
    let bytes = stripped.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    for (i, ch) in stripped.char_indices() {
        if ch == '.'
            && i > 0
            && i + 1 < bytes.len()
            && bytes[i - 1].is_ascii_digit()
            && bytes[i + 1].is_ascii_digit()
        {
            out.push('-');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Strip optional gateway/aggregator routing modifiers (`:free`, `:online`, `:nitro`, `:floor`,
/// `:exacto`, `:extended`, `:thinking`) from the expected model when the upstream model ID carries
/// no colon modifier.
fn strip_routing_modifier(model: &str) -> &str {
    if let Some((base, tag)) = model.rsplit_once(':')
        && !base.is_empty()
        && matches!(
            tag,
            "free" | "online" | "nitro" | "floor" | "exacto" | "extended" | "thinking"
        )
    {
        base
    } else {
        model
    }
}

/// Returns `true` when `tag` is strictly a date, revision, or preview/latest snapshot suffix
/// (e.g. `20250514`, `2024-11-20`, `202612`, `0125`, `001`, `latest`, `preview`,
/// `preview-05-06`, `preview-20250514`, `v1`, `v1:0`).
fn is_benign_snapshot_suffix(tag: &str) -> bool {
    if tag.is_empty() {
        return false;
    }
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if all_digits(tag) && matches!(tag.len(), 3 | 4 | 6 | 8) {
        return true;
    }
    let parts: Vec<&str> = tag.split('-').collect();
    if parts.len() == 3
        && parts[0].len() == 4
        && parts[1].len() == 2
        && parts[2].len() == 2
        && parts.iter().all(|p| all_digits(p))
    {
        return true;
    }
    if parts.len() == 2
        && parts[0].len() == 2
        && parts[1].len() == 2
        && parts.iter().all(|p| all_digits(p))
    {
        return true;
    }
    if matches!(tag, "latest" | "preview" | "exp") {
        return true;
    }
    if let Some(rest) = tag
        .strip_prefix("preview-")
        .or_else(|| tag.strip_prefix("exp-"))
    {
        return is_benign_snapshot_suffix(rest);
    }
    if let Some(rev) = tag.strip_prefix('v') {
        let rev_core = rev
            .split_once(':')
            .map_or(rev, |(a, b)| if all_digits(b) { a } else { "" });
        if all_digits(rev_core) && rev_core.len() <= 2 {
            return true;
        }
    }
    if let Some((prefix, v_tail)) = tag.rsplit_once("-v")
        && is_benign_snapshot_suffix(prefix)
        && is_benign_snapshot_suffix(&format!("v{v_tail}"))
    {
        return true;
    }
    false
}

/// Returns `true` when `served` represents the same model as `expected`, allowing benign
/// provider/region namespace stripping, cloud revision stripping, case normalization, dot/dash
/// version notation, and alias-to-dated/versioned snapshot resolution while flagging any real
/// model substitution or downgrade.
pub(super) fn models_equivalent_for_served(expected: &str, served: &str) -> bool {
    let exp_norm = canonicalize_model_id(expected);
    let srv_norm = canonicalize_model_id(served);
    if exp_norm.is_empty() || srv_norm.is_empty() {
        return true;
    }
    let exp_mod = if !srv_norm.contains(':') {
        strip_routing_modifier(&exp_norm)
    } else {
        exp_norm.as_str()
    };
    let exp_eff = exp_mod
        .strip_suffix("-latest")
        .filter(|base| !base.is_empty())
        .unwrap_or(exp_mod);
    if exp_eff == srv_norm {
        return true;
    }
    if let Some(rest) = srv_norm.strip_prefix(exp_eff)
        && let Some(first) = rest.as_bytes().first().copied()
        && matches!(first, b'-' | b'@' | b'.')
    {
        let suffix = &rest[1..];
        if is_benign_snapshot_suffix(suffix) {
            return true;
        }
    }
    false
}

/// Detect a genuine mismatch between the routed/requested model sent to upstream and the
/// provider's actual returned `served_model`.
pub(super) fn trace_model_mismatch(t: &TraceRow) -> Option<ModelMismatch> {
    let served = t
        .served_model
        .as_deref()
        .map(str::trim)
        .filter(|s| is_real_model_id(s))?;
    let actual = t
        .actual_model
        .as_deref()
        .map(str::trim)
        .filter(|s| is_real_model_id(s));
    let expected = if t.kind == "mcp" {
        actual?
    } else {
        actual.or_else(|| {
            let target = t.target.trim();
            is_real_model_id(target).then_some(target)
        })?
    };
    if models_equivalent_for_served(expected, served) {
        None
    } else {
        Some(ModelMismatch {
            expected: expected.to_string(),
            served: served.to_string(),
        })
    }
}

/// Detect an intentional route-alias / target mapping (e.g. route group -> concrete model, or
/// MCP tool invoking a backing model) to display as a neutral informational badge. Suppresses
/// redundant badges when `actual_model` merely strips a provider/region prefix or differs by case.
pub(super) fn trace_route_alias(t: &TraceRow) -> Option<String> {
    let actual = t
        .actual_model
        .as_deref()
        .map(str::trim)
        .filter(|s| is_real_model_id(s))?;
    if t.kind == "mcp" {
        return Some(actual.to_string());
    }
    let target = t.target.trim();
    if !is_real_model_id(target) {
        return None;
    }
    if canonicalize_model_id(target) == canonicalize_model_id(actual) {
        return None;
    }
    Some(actual.to_string())
}
