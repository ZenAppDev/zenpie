//! Plugin-boundary, frozen Core ABI, and gateway module architectural gates.
//!
//! Added per `.agents/skills/correct/SKILL.md` so recurring core/plugin boundary
//! violations (PR #120 hardcoded agent tool names, PR #121 MCP protocol details
//! leaking into `zenpie-host`, PR #123 `gateway/browser/*` + unreviewed ABI 1.2
//! + `browser-*` host imports) fail fast in CI via `cargo test -p zenpie-deps-guard`.

use std::collections::BTreeSet;

use crate::Violation;

/// Frozen Core WIT package declaration. Bumping the ABI version requires an ADR
/// per `AGENTS.md` and an explicit update here.
pub const APPROVED_WIT_PACKAGE: &str = "zenpie:plugin@1.1.0";

/// Approved business-agnostic host imports inside `interface host` of `wit/zenpie-plugin.wit`.
pub const APPROVED_HOST_IMPORTS: &[&str] = &[
    "log",
    "settings",
    "emit",
    "sleep-ms",
    "http-send",
    "mcp-stdio-call",
    "body-from-bytes",
    "body-read-chunk",
    "body-new-pipe",
    "body-write-chunk",
    "body-finish",
    "body-drop",
    "keypool-acquire",
    "keypool-report",
    "bus-invoke",
    "storage-read",
    "storage-write",
    "storage-delete",
];

/// Approved generic top-level modules directly under `crates/zenpie-gateway/src/gateway/`.
pub const APPROVED_GATEWAY_MODULES: &[&str] = &[
    "admin.rs",
    "discovery.rs",
    "federation.rs",
    "inference.rs",
    "ipc.rs",
    "logs.rs",
    "mcp_registry.rs",
    "mcp_servers.rs",
    "media.rs",
    "pipeline.rs",
    "protocol.rs",
    "provider_models.rs",
    "remote_agent.rs",
    "routing.rs",
    "state.rs",
    "sync.rs",
    "tools_reflect.rs",
    "trace.rs",
];

/// Single-plugin / browser-extension coupling markers forbidden in core production code.
pub const FORBIDDEN_CORE_PLUGIN_MARKERS: &[&str] = &[
    "\"tools-browser\"",
    "\"chrome-extension://\"",
    "\"moz-extension://\"",
    "\"zenpie-config.js\"",
    "\"browser-keys.json\"",
    "\"/v1/browser/\"",
    "\"/api/v1/browser\"",
];

/// MCP protocol markers forbidden inside `crates/zenpie-host/src/wasm/` production code.
pub const FORBIDDEN_HOST_WASM_MCP_MARKERS: &[&str] = &[
    "\"zenpie-mcp-hub\"",
    "\"protocolVersion\"",
    "\"notifications/initialized\"",
    "\"2025-06-18\"",
];

/// Agent-specific single-plugin markers forbidden across all `crates/*/src/**/*.rs` production code
/// once agent metadata decoupling is merged.
pub const FORBIDDEN_AGENT_PLUGIN_MARKERS: &[&str] = &["\"agent-omp\"", "\"oh-my-pi\""];

/// Hardcoded agent tool names forbidden inside generic probing / external-skills scanning code.
pub const FORBIDDEN_AGENT_TOOL_LITERALS: &[&str] = &[
    "\"omp\"",
    "\"claude\"",
    "\"codex\"",
    "\"opencode\"",
    "\"zed\"",
    "\"dsh\"",
];

/// Non-UI core crate source prefixes subject to Rule A4 (`plugin-boundary-official-id-hardcoding`).
pub const CORE_NON_UI_CRATE_PREFIXES: &[&str] = &[
    "crates/zenpie-gateway/src/",
    "crates/zenpie-host/src/",
    "crates/zenpie-core/src/",
    "crates/zenpie-agent/src/",
    "crates/zenpie-x/src/",
    "crates/zenpie/src/",
    "crates/zenpie-abi/src/",
    "crates/zenpie-decl/src/",
    "crates/zenpie-plugin/src/",
    "crates/zenpie-api/src/",
];

/// Hardcoded official plugin IDs and vendor catalog markers forbidden in core non-UI production code.
pub const FORBIDDEN_OFFICIAL_PLUGIN_MARKERS: &[&str] = &[
    "\"router-core\"",
    "\"protocol-bridge\"",
    "\"mcp-hub\"",
    "\"skills-hub\"",
    "\"provider-std\"",
    "\"tools-media-gen\"",
    "\"tools-web-search\"",
    "\"tools-git-sync\"",
    "\"tools-model-catalog\"",
    "\"middleware-redact\"",
    "\"models.dev\"",
];

/// Returns `true` when `rel_path` is a production Rust source file under `crates/*/src/`.
pub fn is_core_production_rust(rel_path: &str) -> bool {
    let norm = rel_path.replace('\\', "/");
    if !norm.starts_with("crates/") || !norm.ends_with(".rs") || !norm.contains("/src/") {
        return false;
    }
    let file_name = norm.rsplit('/').next().unwrap_or("");
    !(file_name == "tests.rs"
        || file_name.starts_with("tests_")
        || file_name.ends_with("_tests.rs")
        || file_name == "test_driver.rs"
        || file_name == "preview_fixture.rs"
        || norm.contains("/tests/")
        || norm.contains("/preview_fixture/"))
}

/// Blank out Rust `//` and `/* ... */` comments while preserving string literals and `\n`
/// line numbers, and blank out `#[cfg(test)]`-annotated items (both `mod tests;` declarations
/// and `mod tests { ... }` / helper items) while keeping production code after `mod tests;` intact.
pub fn production_rust_code(src: &str) -> String {
    let no_comments = strip_rust_comments_keep_strings(src);
    strip_cfg_test_items(&no_comments)
}

/// Rule A1: Forbid single-plugin / browser-extension coupling markers in core production code.
pub fn check_core_plugin_coupling(rel_path: &str, src: &str) -> Vec<Violation> {
    if !is_core_production_rust(rel_path) {
        return Vec::new();
    }
    let norm = rel_path.replace('\\', "/");
    let prod = production_rust_code(src);
    let mut out = Vec::new();
    for marker in FORBIDDEN_CORE_PLUGIN_MARKERS {
        for (idx, line) in prod.lines().enumerate() {
            if line.contains(marker) {
                out.push(Violation {
                    rule: "plugin-boundary-core-coupling",
                    detail: format!(
                        "`{norm}:{}` contains forbidden plugin/extension coupling marker {marker}; plugin-specific logic belongs in `ZenAppDev/zenpie-plugins` or an external local MCP server",
                        idx + 1
                    ),
                });
            }
        }
    }
    out
}

/// Rule A2: Forbid MCP protocol details leaking into `crates/zenpie-host/src/wasm/` production code.
pub fn check_host_wasm_protocol_leak(rel_path: &str, src: &str) -> Vec<Violation> {
    let norm = rel_path.replace('\\', "/");
    if !is_core_production_rust(&norm) || !norm.starts_with("crates/zenpie-host/src/wasm/") {
        return Vec::new();
    }
    let prod = production_rust_code(src);
    let mut out = Vec::new();
    for marker in FORBIDDEN_HOST_WASM_MCP_MARKERS {
        for (idx, line) in prod.lines().enumerate() {
            if line.contains(marker) {
                out.push(Violation {
                    rule: "plugin-boundary-host-protocol",
                    detail: format!(
                        "`{norm}:{}` leaks MCP protocol marker {marker} into `zenpie-host`; keep host stdio primitives protocol-agnostic and implement MCP handshake in `ZenAppDev/zenpie-plugins` (`core/mcp-hub`)",
                        idx + 1
                    ),
                });
            }
        }
    }
    out
}

/// Rule A3: Forbid hardcoded agent plugin IDs and per-agent tool name tables in core production code.
///
/// Covers PR #120 regressions (`"agent-omp"` / `"oh-my-pi"` anywhere in `crates/*/src/` and
/// hardcoded tool name tables in `local_probe.rs` / `skills_external.rs`).
pub fn check_agent_hardcoding(rel_path: &str, src: &str) -> Vec<Violation> {
    let norm = rel_path.replace('\\', "/");
    if !is_core_production_rust(&norm) {
        return Vec::new();
    }
    let prod = production_rust_code(src);
    let mut out = Vec::new();
    for marker in FORBIDDEN_AGENT_PLUGIN_MARKERS {
        for (idx, line) in prod.lines().enumerate() {
            if line.contains(marker) {
                out.push(Violation {
                    rule: "plugin-boundary-agent-hardcoding",
                    detail: format!(
                        "`{norm}:{}` hardcodes agent plugin marker {marker}; derive agent labels/aliases dynamically from `Slot::Agent` plugin metadata (`list-agents` / `manifest`)",
                        idx + 1
                    ),
                });
            }
        }
    }
    if norm == "crates/zenpie-host/src/wasm/services/local_probe.rs"
        || norm == "crates/zenpie-agent/src/skills_external.rs"
    {
        for marker in FORBIDDEN_AGENT_TOOL_LITERALS {
            for (idx, line) in prod.lines().enumerate() {
                if line.contains(marker) {
                    out.push(Violation {
                        rule: "plugin-boundary-agent-hardcoding",
                        detail: format!(
                            "`{norm}:{}` hardcodes agent tool name {marker}; use generic binary-probing conventions or dynamic `Slot::Agent` `manifest.capabilities.agent_paths`",
                            idx + 1
                        ),
                    });
                }
            }
        }
    }
    out
}

/// Rule A4: Forbid hardcoded official plugin IDs and `"models.dev"` in core non-UI production Rust files.
///
/// Exempts `crates/zenpie-abi/src/core.rs` for the frozen WIT export interface identifiers `"mcp-hub"`
/// and `"skills-hub"` declared in `wit/zenpie-plugin.wit`.
pub fn check_official_id_hardcoding(rel_path: &str, src: &str) -> Vec<Violation> {
    let norm = rel_path.replace('\\', "/");
    if !is_core_production_rust(&norm)
        || !CORE_NON_UI_CRATE_PREFIXES
            .iter()
            .any(|prefix| norm.starts_with(prefix))
    {
        return Vec::new();
    }
    let prod = production_rust_code(src);
    let mut out = Vec::new();
    for marker in FORBIDDEN_OFFICIAL_PLUGIN_MARKERS {
        if norm == "crates/zenpie-abi/src/core.rs"
            && (*marker == "\"mcp-hub\"" || *marker == "\"skills-hub\"")
        {
            continue;
        }
        for (idx, line) in prod.lines().enumerate() {
            if line.contains(marker) {
                out.push(Violation {
                    rule: "plugin-boundary-official-id-hardcoding",
                    detail: format!(
                        "`{norm}:{}` hardcodes official plugin/catalog marker {marker}; resolve plugins dynamically via `Slot` or capability metadata instead of hardcoding official IDs",
                        idx + 1
                    ),
                });
            }
        }
    }
    out
}

/// Rule B: Enforce frozen Core WIT package version and `interface host` import allowlist.
pub fn check_wit_contract(wit_src: &str) -> Vec<Violation> {
    let mut out = Vec::new();
    let cleaned = strip_wit_comments(wit_src);

    let pkg = cleaned.lines().find_map(|line| {
        let trimmed = line.trim();
        trimmed
            .strip_prefix("package ")
            .and_then(|rest| rest.strip_suffix(';'))
            .map(str::trim)
    });
    match pkg {
        Some(actual) if actual == APPROVED_WIT_PACKAGE => {}
        Some(actual) => out.push(Violation {
            rule: "frozen-abi-version",
            detail: format!(
                "`wit/zenpie-plugin.wit` declares `{actual}`, expected `{APPROVED_WIT_PACKAGE}`; new ABI versions or host imports require an ADR per `AGENTS.md` and must be business-agnostic generic primitives"
            ),
        }),
        None => out.push(Violation {
            rule: "frozen-abi-version",
            detail: "`wit/zenpie-plugin.wit` is missing a `package zenpie:plugin@<version>;` header"
                .to_string(),
        }),
    }

    let approved: BTreeSet<&str> = APPROVED_HOST_IMPORTS.iter().copied().collect();
    if let Some(host_body) = extract_wit_interface_body(&cleaned, "host") {
        for fn_name in extract_wit_interface_funcs(&host_body) {
            if !approved.contains(fn_name.as_str()) {
                out.push(Violation {
                    rule: "frozen-abi-host-imports",
                    detail: format!(
                        "`wit/zenpie-plugin.wit` adds unapproved `interface host` import `{fn_name}`; new ABI versions or host imports require an ADR per `AGENTS.md` and must be business-agnostic generic primitives"
                    ),
                });
            }
        }
    } else {
        out.push(Violation {
            rule: "frozen-abi-host-imports",
            detail: "`wit/zenpie-plugin.wit` is missing `interface host { ... }`".to_string(),
        });
    }

    out
}

/// Rule C: Enforce frozen top-level module allowlist under `crates/zenpie-gateway/src/gateway/`.
pub fn check_gateway_modules(top_level_files: &[&str]) -> Vec<Violation> {
    let approved: BTreeSet<&str> = APPROVED_GATEWAY_MODULES.iter().copied().collect();
    let mut out = Vec::new();
    for file in top_level_files {
        let name = file.rsplit('/').next().unwrap_or(file);
        if !name.ends_with(".rs") || name.starts_with("tests_") || name.ends_with("_tests.rs") {
            continue;
        }
        if !approved.contains(name) {
            out.push(Violation {
                rule: "frozen-gateway-modules",
                detail: format!(
                    "`crates/zenpie-gateway/src/gateway/{name}` is not in `APPROVED_GATEWAY_MODULES`; plugin-specific features belong in `ZenAppDev/zenpie-plugins` or external local MCP servers; adding a new generic gateway module requires an ADR per `AGENTS.md`"
                ),
            });
        }
    }
    out
}

fn strip_wit_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let code = line.split("//").next().unwrap_or("");
        out.push_str(code);
        out.push('\n');
    }
    out
}

fn extract_wit_interface_body(cleaned: &str, name: &str) -> Option<String> {
    let needle = format!("interface {name}");
    let mut rest = cleaned;
    while let Some(idx) = rest.find(&needle) {
        let after = &rest[idx + needle.len()..];
        let trimmed = after.trim_start();
        if let Some(body_start) = trimmed.strip_prefix('{') {
            let mut depth = 1usize;
            for (offset, ch) in body_start.char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(body_start[..offset].to_string());
                        }
                    }
                    _ => {}
                }
            }
            return None;
        }
        rest = after;
    }
    None
}

fn extract_wit_interface_funcs(body: &str) -> Vec<String> {
    let mut funcs = Vec::new();
    for stmt in body.split(';') {
        let stmt = stmt.trim();
        if let Some((lhs, rhs)) = stmt.split_once(':') {
            let name = lhs.trim();
            let rhs = rhs.trim();
            if rhs.starts_with("func(")
                && !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                funcs.push(name.to_string());
            }
        }
    }
    funcs
}

/// Strip Rust `//` and nested `/* ... */` comments while leaving string/char literals intact.
fn strip_rust_comments_keep_strings(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0;

    while i < len {
        let b = bytes[i];

        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
            continue;
        }

        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            out.extend_from_slice(b"  ");
            i += 2;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    out.extend_from_slice(b"  ");
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    out.extend_from_slice(b"  ");
                    i += 2;
                } else {
                    out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                    i += 1;
                }
            }
            continue;
        }

        if let Some((prefix_len, hashes)) = detect_raw_string_start(bytes, i) {
            out.extend_from_slice(&bytes[i..i + prefix_len]);
            i += prefix_len;
            while i < len {
                if bytes[i] == b'"' && has_n_hashes(bytes, i + 1, hashes) {
                    out.extend_from_slice(&bytes[i..i + 1 + hashes]);
                    i += 1 + hashes;
                    break;
                }
                out.push(bytes[i]);
                i += 1;
            }
            continue;
        }

        if let Some(lit_len) = detect_char_literal(bytes, i) {
            out.extend_from_slice(&bytes[i..i + lit_len]);
            i += lit_len;
            continue;
        }

        if b == b'"' {
            out.push(b'"');
            i += 1;
            while i < len {
                let c = bytes[i];
                out.push(c);
                i += 1;
                if c == b'\\' && i < len {
                    out.push(bytes[i]);
                    i += 1;
                    continue;
                }
                if c == b'"' {
                    break;
                }
            }
            continue;
        }

        out.push(b);
        i += 1;
    }

    String::from_utf8(out).unwrap_or_default()
}

fn strip_cfg_test_items(no_comments: &str) -> String {
    let bytes = no_comments.as_bytes();
    let len = bytes.len();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    let mut brace_depth = 0usize;

    while i < len {
        if let Some(skip) = skip_literal_bytes(bytes, i) {
            i += skip;
            continue;
        }
        if bytes[i..].starts_with(b"#[cfg(test)]")
            && (i == 0 || bytes[i - 1] == b'\n' || bytes[i - 1].is_ascii_whitespace())
        {
            let item_start = i;
            let mut j = i + b"#[cfg(test)]".len();
            let mut rel_depth = 0usize;
            while j < len {
                if let Some(skip) = skip_literal_bytes(bytes, j) {
                    j += skip;
                    continue;
                }
                match bytes[j] {
                    b'{' => {
                        rel_depth += 1;
                        j += 1;
                    }
                    b'}' => {
                        rel_depth = rel_depth.saturating_sub(1);
                        j += 1;
                        if rel_depth == 0 {
                            break;
                        }
                    }
                    b';' if rel_depth == 0 => {
                        j += 1;
                        break;
                    }
                    _ => j += 1,
                }
            }
            for slot in &mut out[item_start..j] {
                if *slot != b'\n' {
                    *slot = b' ';
                }
            }
            i = j;
            continue;
        }
        match bytes[i] {
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            _ => {}
        }
        let _ = brace_depth;
        i += 1;
    }

    String::from_utf8(out).unwrap_or_default()
}

fn skip_literal_bytes(bytes: &[u8], i: usize) -> Option<usize> {
    if let Some((prefix_len, hashes)) = detect_raw_string_start(bytes, i) {
        let mut j = i + prefix_len;
        while j < bytes.len() {
            if bytes[j] == b'"' && has_n_hashes(bytes, j + 1, hashes) {
                return Some(j + 1 + hashes - i);
            }
            j += 1;
        }
        return Some(bytes.len() - i);
    }
    if let Some(lit_len) = detect_char_literal(bytes, i) {
        return Some(lit_len);
    }
    if bytes[i] == b'"' {
        let mut j = i + 1;
        while j < bytes.len() {
            let c = bytes[j];
            j += 1;
            if c == b'\\' && j < bytes.len() {
                j += 1;
                continue;
            }
            if c == b'"' {
                break;
            }
        }
        return Some(j - i);
    }
    None
}

fn detect_char_literal(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    let quote_pos = if bytes[start] == b'\'' {
        start
    } else if bytes[start] == b'b' && start + 1 < len && bytes[start + 1] == b'\'' {
        if start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
            return None;
        }
        start + 1
    } else {
        return None;
    };
    let k = quote_pos + 1;
    if k >= len {
        return None;
    }
    if bytes[k] == b'\\' {
        let mut j = k + 1;
        if j < len {
            j += 1;
        }
        let limit = len.min(quote_pos + 12);
        while j < limit && bytes[j] != b'\n' {
            if bytes[j] == b'\'' {
                return Some(j + 1 - start);
            }
            j += 1;
        }
        return None;
    }
    if bytes[k] == b'\'' || bytes[k] == b'\n' {
        return None;
    }
    let ch_len = if bytes[k] < 0x80 {
        1
    } else if bytes[k] & 0xE0 == 0xC0 {
        2
    } else if bytes[k] & 0xF0 == 0xE0 {
        3
    } else if bytes[k] & 0xF8 == 0xF0 {
        4
    } else {
        return None;
    };
    if k + ch_len < len && bytes[k + ch_len] == b'\'' {
        Some(k + ch_len + 1 - start)
    } else {
        None
    }
}

fn detect_raw_string_start(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let len = bytes.len();
    let r_pos = if bytes[start] == b'r' {
        start
    } else if (bytes[start] == b'b' || bytes[start] == b'c')
        && start + 1 < len
        && bytes[start + 1] == b'r'
    {
        start + 1
    } else {
        return None;
    };
    if start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
        return None;
    }
    let mut j = r_pos + 1;
    let mut hashes = 0usize;
    while j < len && bytes[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if j < len && bytes[j] == b'"' {
        Some((j + 1 - start, hashes))
    } else {
        None
    }
}

fn has_n_hashes(bytes: &[u8], pos: usize, hashes: usize) -> bool {
    pos + hashes <= bytes.len() && bytes[pos..pos + hashes].iter().all(|b| *b == b'#')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PR #120 regression: hardcoded `"omp"` / `"agent-omp"` in `local_probe.rs`, `skills_external.rs`, and desktop.
    #[test]
    fn regression_pr120_flags_agent_tool_hardcoding() {
        let local_probe_bad = r#"
fn extra_binary_candidates(binary: &str) {
    match binary {
        "omp" => {}
        "claude" => {}
        _ => {}
    }
}
"#;
        let v = check_agent_hardcoding(
            "crates/zenpie-host/src/wasm/services/local_probe.rs",
            local_probe_bad,
        );
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(
            v.iter()
                .all(|x| x.rule == "plugin-boundary-agent-hardcoding")
        );
        assert!(v[0].detail.contains("\"omp\""));

        let skills_ext_bad = r#"
fn roots() {
    let agent_id = Some("agent-omp");
    let _ = ("codex", agent_id);
}
"#;
        let v2 =
            check_agent_hardcoding("crates/zenpie-agent/src/skills_external.rs", skills_ext_bad);
        assert_eq!(v2.len(), 2, "{v2:?}");

        let desktop_bad = r#"
fn label(id: &str) -> &str {
    match id {
        "oh-my-pi" => "Oh My Pi",
        _ => id,
    }
}
"#;
        let v3 = check_agent_hardcoding("crates/zenpie-desktop/src/ui/agents.rs", desktop_bad);
        assert_eq!(v3.len(), 1, "{v3:?}");

        // Comments and #[cfg(test)] blocks must not false-positive.
        let clean = r#"
// Previously matched "omp" and "agent-omp" here.
fn probe(binary: &str) -> String { format!(".{binary}/bin") }

#[cfg(test)]
mod tests {
    #[test]
    fn fixture() { let _ = ("omp", "agent-omp"); }
}
"#;
        assert!(
            check_agent_hardcoding("crates/zenpie-host/src/wasm/services/local_probe.rs", clean)
                .is_empty()
        );
    }

    /// PR #121 regression: MCP protocol details (`protocolVersion`, `zenpie-mcp-hub`, etc.) in `mcp_stdio.rs`.
    #[test]
    fn regression_pr121_flags_mcp_protocol_leak_in_host_wasm() {
        let bad = r#"
fn handshake() {
    let _ = ("protocolVersion", "2025-06-18", "zenpie-mcp-hub", "notifications/initialized");
}
"#;
        let v = check_host_wasm_protocol_leak("crates/zenpie-host/src/wasm/mcp_stdio.rs", bad);
        assert_eq!(v.len(), 4, "{v:?}");
        assert!(v.iter().all(|x| x.rule == "plugin-boundary-host-protocol"));
        assert!(v[0].detail.contains("core/mcp-hub"));

        // Comments & test fixtures do not trigger.
        let clean = r#"
//! Does not hardcode "protocolVersion" or "zenpie-mcp-hub".
fn step_exchange() {}

#[cfg(test)]
mod tests {
    const _TEST_PROTO: &str = "2025-06-18";
}
"#;
        assert!(
            check_host_wasm_protocol_leak("crates/zenpie-host/src/wasm/mcp_stdio.rs", clean)
                .is_empty()
        );
    }

    /// PR #123 regression: `gateway/browser.rs`, unreviewed ABI 1.2 + `browser-*` host imports,
    /// and `"tools-browser"` / `"chrome-extension://"` / `"/api/v1/browser"` in core production code.
    #[test]
    fn regression_pr123_flags_browser_module_abi_bump_and_coupling_markers() {
        let gw_v = check_gateway_modules(&["admin.rs", "browser.rs", "tests_api.rs"]);
        assert_eq!(gw_v.len(), 1, "{gw_v:?}");
        assert_eq!(gw_v[0].rule, "frozen-gateway-modules");
        assert!(gw_v[0].detail.contains("browser.rs"));
        assert!(gw_v[0].detail.contains("ADR"));

        let wit_bad = r#"
package zenpie:plugin@1.2.0;

interface host {
    log: func(level: u8);
    browser-list: func() -> result<json-bytes, plugin-error>;
    browser-call: func(req: json-bytes) -> result<json-bytes, plugin-error>;
    browser-ext-control: func(req: json-bytes) -> result<json-bytes, plugin-error>;
}
"#;
        let wit_v = check_wit_contract(wit_bad);
        assert_eq!(wit_v.len(), 4, "{wit_v:?}");
        assert_eq!(wit_v[0].rule, "frozen-abi-version");
        assert!(wit_v[0].detail.contains("1.2.0"));
        assert!(
            wit_v[1..]
                .iter()
                .all(|x| x.rule == "frozen-abi-host-imports")
        );
        assert!(wit_v[1].detail.contains("browser-list"));

        let core_bad = r#"
const DEFAULT_BROWSER_PLUGIN_ID: &str = "tools-browser";
const EXT: &str = "chrome-extension://";
const ROUTE: &str = "/api/v1/browser";
"#;
        let core_v =
            check_core_plugin_coupling("crates/zenpie-gateway/src/gateway/admin.rs", core_bad);
        assert_eq!(core_v.len(), 3, "{core_v:?}");
        assert!(
            core_v
                .iter()
                .all(|x| x.rule == "plugin-boundary-core-coupling")
        );
    }

    #[test]
    fn rule_a4_flags_official_plugin_ids_and_models_dev_in_non_ui_core_production_code() {
        let gw_bad = r#"
const FALLBACK_ROUTER: &str = "router-core";
const CATALOG_SOURCE: &str = "models.dev";
"#;
        let v1 = check_official_id_hardcoding(
            "crates/zenpie-gateway/src/gateway/provider_models/catalog_plugin.rs",
            gw_bad,
        );
        assert_eq!(v1.len(), 2, "{v1:?}");
        assert!(
            v1.iter()
                .all(|x| x.rule == "plugin-boundary-official-id-hardcoding")
        );
        assert!(v1[0].detail.contains("\"router-core\""));
        assert!(v1[1].detail.contains("\"models.dev\""));

        let multi_bad = r#"
const IDS: &[&str] = &[
    "protocol-bridge",
    "mcp-hub",
    "skills-hub",
    "provider-std",
    "tools-media-gen",
    "tools-web-search",
    "tools-git-sync",
    "tools-model-catalog",
    "middleware-redact",
];
"#;
        for path in [
            "crates/zenpie-host/src/loader.rs",
            "crates/zenpie-core/src/router.rs",
            "crates/zenpie-agent/src/host.rs",
            "crates/zenpie-x/src/sync.rs",
            "crates/zenpie/src/cli.rs",
            "crates/zenpie-decl/src/schema.rs",
            "crates/zenpie-plugin/src/lib.rs",
            "crates/zenpie-api/src/models.rs",
        ] {
            let v = check_official_id_hardcoding(path, multi_bad);
            assert_eq!(v.len(), 9, "expected 9 hits for {path}: {v:?}");
        }

        // `zenpie-abi/src/core.rs` permits WIT interface names `"mcp-hub"` / `"skills-hub"` but still rejects plugin IDs.
        let abi_src = r#"
pub const MCP_NAME: &str = "mcp-hub";
pub const SKILLS_NAME: &str = "skills-hub";
pub const BAD_ID: &str = "tools-model-catalog";
"#;
        let v_abi = check_official_id_hardcoding("crates/zenpie-abi/src/core.rs", abi_src);
        assert_eq!(v_abi.len(), 1, "{v_abi:?}");
        assert!(v_abi[0].detail.contains("\"tools-model-catalog\""));

        // UI crate (`zenpie-desktop`), test files, comments, and #[cfg(test)] blocks are excluded.
        assert!(
            check_official_id_hardcoding("crates/zenpie-desktop/src/app.rs", gw_bad).is_empty()
        );
        assert!(
            check_official_id_hardcoding("crates/zenpie-gateway/src/gateway/tests_api.rs", gw_bad)
                .is_empty()
        );
        let clean = r#"
// Formerly defaulted to "router-core" and "models.dev".
pub fn slot_name() -> &'static str { "router" }

#[cfg(test)]
mod tests {
    const FIXTURE: &str = "provider-std";
}
"#;
        assert!(
            check_official_id_hardcoding("crates/zenpie-gateway/src/gateway/state.rs", clean)
                .is_empty()
        );

        // Out-of-line `#[cfg(test)] mod tests;` at the top must not hide production code below it.
        let out_of_line_mod = r#"
#[cfg(test)]
mod tests;

pub fn real_code<'a>(ch: char) -> &'a str {
    let _q = '"';
    if ch == '"' { "router-core" } else { "ok" }
}

#[cfg(test)]
fn test_helper() -> &'static str { "models.dev" }
"#;
        let v_out_of_line = check_official_id_hardcoding(
            "crates/zenpie-gateway/src/gateway/state.rs",
            out_of_line_mod,
        );
        assert_eq!(v_out_of_line.len(), 1, "{v_out_of_line:?}");
        assert!(v_out_of_line[0].detail.contains("\"router-core\""));
    }
}
