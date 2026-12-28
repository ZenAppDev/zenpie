use crate::model::federation::TraceRow;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelMismatch {
    pub expected: String,
    pub served: String,
}

pub fn is_real_model_id(raw: &str) -> bool {
    let s = raw.trim();
    !s.is_empty() && !matches!(s, "—" | "-") && !s.starts_with("tool:")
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

fn is_short_digits(s: &str, max_len: usize) -> bool {
    !s.is_empty() && s.len() <= max_len && s.bytes().all(|b| b.is_ascii_digit())
}

pub fn strip_cloud_version_suffix(model: &str) -> &str {
    model
        .rsplit_once("-v")
        .filter(|(base, tail)| {
            !base.is_empty()
                && tail
                    .split_once(':')
                    .is_some_and(|(ma, mi)| is_short_digits(ma, 2) && is_short_digits(mi, 2))
        })
        .map_or(model, |(base, _)| base)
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
    {
        let d = tag.strip_suffix(['k', 'K', 'm', 'M']).unwrap_or(tag);
        if !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()) {
            s = base;
        }
    }
    if let Some((base, tag)) = s.rsplit_once(':')
        && base.contains('/')
        && !tag.is_empty()
        && tag
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        && tag.bytes().any(|b| b.is_ascii_lowercase())
    {
        s = base;
    }
    s
}

pub fn canonicalize_model_id(raw: &str) -> String {
    let trimmed = strip_model_decorations(raw.trim());
    let lower = trimmed
        .rsplit_once('/')
        .map(|(_, t)| t.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    let stripped = strip_cloud_version_suffix(strip_dot_namespace_prefix(&lower));
    let bytes = stripped.as_bytes();
    stripped
        .char_indices()
        .map(|(i, ch)| {
            if ch == '.'
                && i > 0
                && i + 1 < bytes.len()
                && bytes[i - 1].is_ascii_digit()
                && bytes[i + 1].is_ascii_digit()
            {
                '-'
            } else {
                ch
            }
        })
        .collect()
}

pub fn strip_routing_modifier(model: &str) -> &str {
    model
        .rsplit_once(':')
        .filter(|(b, t)| {
            !b.is_empty()
                && matches!(
                    *t,
                    "free" | "online" | "nitro" | "floor" | "exacto" | "extended" | "thinking"
                )
        })
        .map_or(model, |(b, _)| b)
}

pub fn is_benign_snapshot_suffix(tag: &str) -> bool {
    if tag.is_empty() {
        return false;
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if digits(tag) && matches!(tag.len(), 3 | 4 | 6 | 8) {
        return true;
    }
    let parts: Vec<&str> = tag.split('-').collect();
    if (parts.len() == 3 && parts[0].len() == 4 && parts[1].len() == 2 && parts[2].len() == 2
        || parts.len() == 2 && parts[0].len() == 2 && parts[1].len() == 2)
        && parts.iter().all(|p| digits(p))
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
        let core = rev
            .split_once(':')
            .map_or(rev, |(a, b)| if digits(b) { a } else { "" });
        if is_short_digits(core, 2) {
            return true;
        }
    }
    tag.rsplit_once("-v").is_some_and(|(p, v)| {
        is_benign_snapshot_suffix(p) && is_benign_snapshot_suffix(&format!("v{v}"))
    })
}

fn squash_model(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '.' | '-' | '_' | ' '))
        .collect()
}

fn strip_tail(model: &str, match_tail: impl Fn(&str) -> bool) -> &str {
    model
        .rsplit_once(['-', '_'])
        .filter(|(b, t)| !b.is_empty() && match_tail(t))
        .map_or(model, |(b, _)| b)
}

fn eq_ignoring_one_tail(a: &str, b: &str, match_tail: impl Fn(&str) -> bool) -> bool {
    let (sa, sb) = (strip_tail(a, &match_tail), strip_tail(b, &match_tail));
    (sa != a) != (sb != b) && !sa.is_empty() && squash_model(sa) == squash_model(sb)
}

fn strip_vendor_build(model: &str) -> &str {
    if model.starts_with("grok-")
        && let Some((b, rest)) = model.split_once("-build")
        && (rest.is_empty() || rest.starts_with('-'))
    {
        return b;
    }
    model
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
    let (exp_norm, srv_norm) = (
        canonicalize_model_id(expected),
        canonicalize_model_id(served),
    );
    if exp_norm.is_empty() || srv_norm.is_empty() || exp_norm == "auto" || srv_norm == "auto" {
        return true;
    }
    let exp_mod = if !srv_norm.contains(':') {
        strip_routing_modifier(&exp_norm)
    } else {
        exp_norm.as_str()
    };
    let exp_b = strip_vendor_build(
        exp_mod
            .strip_suffix("-latest")
            .filter(|b| !b.is_empty())
            .unwrap_or(exp_mod),
    );
    let srv_b = strip_vendor_build(
        srv_norm
            .strip_suffix("-latest")
            .filter(|b| !b.is_empty())
            .unwrap_or(&srv_norm),
    );
    let (sq_e, sq_s) = (squash_model(exp_b), squash_model(srv_b));
    if exp_b == srv_b
        || sq_e == sq_s
        || has_benign_tail(srv_b, exp_b)
        || has_benign_tail(exp_b, srv_b)
    {
        return true;
    }
    if eq_ignoring_one_tail(exp_b, srv_b, |t| {
        matches!(t, "sg" | "us" | "eu" | "cn" | "intl" | "global")
    }) || eq_ignoring_one_tail(exp_b, srv_b, |t| t == "uncensored")
        || matches!(
            (sq_e.as_str(), sq_s.as_str()),
            ("deepseekflash", "deepseekv41flash") | ("deepseekv41flash", "deepseekflash")
        )
    {
        return true;
    }
    !sq_s.is_empty()
        && sq_s.contains(|c: char| c.is_ascii_digit())
        && sq_s.chars().any(char::is_alphabetic)
        && exp_b.char_indices().any(|(i, ch)| {
            ch == '-' && i + 1 < exp_b.len() && squash_model(&exp_b[i + 1..]) == sq_s
        })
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
            let s = t.target.trim();
            is_real_model_id(s).then_some(s)
        })?
    };
    (!models_equivalent_for_served(expected, served)).then(|| ModelMismatch {
        expected: expected.into(),
        served: served.into(),
    })
}

pub fn trace_route_alias(t: &TraceRow) -> Option<String> {
    let actual = t
        .actual_model
        .as_deref()
        .map(str::trim)
        .filter(|s| is_real_model_id(s))?;
    if t.kind == "mcp" {
        return Some(actual.into());
    }
    let target = t.target.trim();
    (is_real_model_id(target) && canonicalize_model_id(target) != canonicalize_model_id(actual))
        .then(|| actual.into())
}
