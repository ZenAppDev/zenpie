use crate::federation::TraceRow;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelMismatch {
    pub expected: String,
    pub served: String,
}

pub fn is_real_model_id(raw: &str) -> bool {
    let s = raw.trim();
    !s.is_empty() && s != "—" && s != "-" && !s.starts_with("tool:")
}

pub fn is_lower_alpha_seg(seg: &str) -> bool {
    !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_lowercase())
}

pub fn is_region_qualifier(seg: &str) -> bool {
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

pub fn strip_dot_namespace_prefix(model: &str) -> &str {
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

pub fn strip_cloud_version_suffix(model: &str) -> &str {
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

fn is_window_tag(tag: &str) -> bool {
    let digits = tag.strip_suffix(['k', 'K', 'm', 'M']).unwrap_or(tag);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn is_provider_slug_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && tag.bytes().any(|b| b.is_ascii_lowercase())
}

fn strip_model_decorations(raw: &str) -> &str {
    let mut s = raw;
    if s.ends_with(']')
        && let Some((base, _)) = s.rsplit_once('[')
    {
        s = base.trim_end();
    }
    if let Some((base, tag)) = s.rsplit_once('@')
        && !base.is_empty()
        && is_window_tag(tag)
    {
        s = base;
    }
    if let Some((base, tag)) = s.rsplit_once(':')
        && base.contains('/')
        && is_provider_slug_tag(tag)
    {
        s = base;
    }
    s
}

pub fn canonicalize_model_id(raw: &str) -> String {
    let trimmed = strip_model_decorations(raw.trim());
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

pub fn strip_routing_modifier(model: &str) -> &str {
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

pub fn is_benign_snapshot_suffix(tag: &str) -> bool {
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

fn squash_model(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '.' | '-' | '_' | ' '))
        .collect()
}

fn strip_region_tail(model: &str) -> &str {
    model
        .rsplit_once(['-', '_'])
        .filter(|(base, tail)| {
            !base.is_empty() && matches!(*tail, "sg" | "us" | "eu" | "cn" | "intl" | "global")
        })
        .map_or(model, |(base, _)| base)
}

fn strip_uncensored_tail(model: &str) -> &str {
    model
        .rsplit_once(['-', '_'])
        .filter(|(base, tail)| !base.is_empty() && *tail == "uncensored")
        .map_or(model, |(base, _)| base)
}

fn strip_vendor_build(model: &str) -> &str {
    if model.starts_with("grok-")
        && let Some((base, rest)) = model.split_once("-build")
        && (rest.is_empty() || rest.starts_with('-'))
    {
        return base;
    }
    model
}

fn squash_vendor_alias(exp: &str, srv: &str) -> bool {
    let a = squash_model(exp);
    let b = squash_model(srv);
    (a == "deepseekflash" && b == "deepseekv41flash")
        || (b == "deepseekflash" && a == "deepseekv41flash")
}

fn relay_renamed(exp: &str, srv: &str) -> bool {
    let b = squash_model(srv);
    if b.is_empty()
        || !b.contains(|c: char| c.is_ascii_digit())
        || !b.chars().any(|c| c.is_alphabetic())
    {
        return false;
    }
    exp.char_indices()
        .any(|(i, ch)| ch == '-' && i + 1 < exp.len() && squash_model(&exp[i + 1..]) == b)
}

fn has_benign_tail(longer: &str, shorter: &str) -> bool {
    longer
        .strip_prefix(shorter)
        .and_then(|rest| {
            rest.as_bytes()
                .first()
                .filter(|&&b| matches!(b, b'-' | b'@' | b'.' | b'_'))
                .map(|_| &rest[1..])
        })
        .is_some_and(is_benign_snapshot_suffix)
}

pub fn models_equivalent_for_served(expected: &str, served: &str) -> bool {
    let exp_norm = canonicalize_model_id(expected);
    let srv_norm = canonicalize_model_id(served);
    if exp_norm.is_empty() || srv_norm.is_empty() {
        return true;
    }
    if exp_norm == "auto" || srv_norm == "auto" {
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
    let srv_eff = srv_norm
        .strip_suffix("-latest")
        .filter(|base| !base.is_empty())
        .unwrap_or(&srv_norm);
    let exp_build = strip_vendor_build(exp_eff);
    let srv_build = strip_vendor_build(srv_eff);
    if exp_build == srv_build
        || squash_model(exp_build) == squash_model(srv_build)
        || has_benign_tail(srv_build, exp_build)
        || has_benign_tail(exp_build, srv_build)
    {
        return true;
    }
    let exp_region = strip_region_tail(exp_build);
    let srv_region = strip_region_tail(srv_build);
    if (exp_region != exp_build) != (srv_region != srv_build)
        && !exp_region.is_empty()
        && squash_model(exp_region) == squash_model(srv_region)
    {
        return true;
    }
    let exp_unc = strip_uncensored_tail(exp_build);
    let srv_unc = strip_uncensored_tail(srv_build);
    if (exp_unc != exp_build) != (srv_unc != srv_build)
        && !exp_unc.is_empty()
        && squash_model(exp_unc) == squash_model(srv_unc)
    {
        return true;
    }
    squash_vendor_alias(exp_build, srv_build) || relay_renamed(exp_build, srv_build)
}

pub fn trace_model_mismatch(t: &TraceRow) -> Option<ModelMismatch> {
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

pub fn trace_route_alias(t: &TraceRow) -> Option<String> {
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
