pub const PROTOCOL_MATRIX_ROW_LABEL_W: f32 = 168.0;
use super::normalize_gateway_base_url;

pub fn expand_snippet_base_url(
    raw_snippet: &str,
    snippet_base: &str,
    live_base_url: &str,
) -> String {
    let target = normalize_gateway_base_url(live_base_url);
    let expanded = raw_snippet.replace("{base_url}", &target);
    let old_base = snippet_base.trim().trim_end_matches('/');
    if !old_base.is_empty() && old_base != target {
        expanded.replace(old_base, &target)
    } else {
        expanded
    }
}
