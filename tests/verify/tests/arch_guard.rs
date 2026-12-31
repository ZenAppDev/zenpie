#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn active_crate_names(extra_args: &[&str]) -> BTreeSet<String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let output = Command::new(cargo)
        .arg("tree")
        .arg("--locked")
        .arg("--edges=normal,build")
        .arg("--prefix=none")
        .args(extra_args)
        .current_dir(workspace_root())
        .output()
        .expect("run cargo tree");
    assert!(
        output.status.success(),
        "cargo tree {:?} failed: {}",
        extra_args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_string)
        .collect()
}

fn walk_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn walk_crate_production_rs_files() -> Vec<PathBuf> {
    let crates_dir = workspace_root().join("crates");
    let mut files = Vec::new();
    let mut stack = vec![crates_dir];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if path.file_name().and_then(|n| n.to_str()) == Some("gen") {
                continue;
            }
            let src_dir = path.join("src");
            if path.join("Cargo.toml").is_file() && src_dir.is_dir() {
                walk_rs_files(&src_dir, &mut files);
            } else {
                stack.push(path);
            }
        }
    }
    files.sort();
    files
}

fn rel_unix_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn line_number_at(src: &str, byte_offset: usize) -> usize {
    src[..byte_offset].bytes().filter(|&b| b == b'\n').count() + 1
}

fn contains_ident(haystack: &str, ident: &str) -> bool {
    let bytes = haystack.as_bytes();
    let needle = ident.as_bytes();
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(ident) {
        let start = offset + pos;
        let end = start + needle.len();
        let left_ok = start == 0 || !is_ident_byte(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}

fn raw_string_prefix_len(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
    if i > 0 && is_ident_byte(bytes[i - 1]) {
        return None;
    }
    let after_r = if bytes[i] == b'r' {
        i + 1
    } else if matches!(bytes[i], b'b' | b'c') && bytes.get(i + 1) == Some(&b'r') {
        i + 2
    } else {
        return None;
    };
    let mut j = after_r;
    while j < bytes.len() && bytes[j] == b'#' {
        j += 1;
    }
    if bytes.get(j) == Some(&b'"') {
        Some((j + 1 - i, j - after_r))
    } else {
        None
    }
}

fn char_literal_end(src: &str, i: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if bytes.get(i) != Some(&b'\'') {
        return None;
    }
    let next = *bytes.get(i + 1)?;
    if next == b'\\' {
        let mut j = i + 2;
        while j < bytes.len() {
            if bytes[j] == b'\n' {
                return None;
            }
            if bytes[j] == b'\\' {
                j = (j + 2).min(bytes.len());
                continue;
            }
            if bytes[j] == b'\'' {
                return Some(j + 1);
            }
            j += 1;
        }
        return None;
    }
    let ch = src[i + 1..].chars().next()?;
    if ch == '\n' || ch == '\'' {
        return None;
    }
    let close = i + 1 + ch.len_utf8();
    if bytes.get(close) == Some(&b'\'') {
        Some(close + 1)
    } else {
        None
    }
}

fn scan_string_or_char_end(src: &str, i: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if let Some((prefix_len, hashes)) = raw_string_prefix_len(bytes, i) {
        let mut j = i + prefix_len;
        while j < bytes.len() {
            if bytes[j] == b'"' {
                let mut k = 0;
                while k < hashes && bytes.get(j + 1 + k) == Some(&b'#') {
                    k += 1;
                }
                if k == hashes {
                    return Some(j + 1 + hashes);
                }
            }
            j += 1;
        }
        return Some(bytes.len());
    }
    if bytes[i] == b'"' {
        let mut j = i + 1;
        while j < bytes.len() {
            if bytes[j] == b'\\' {
                j = (j + 2).min(bytes.len());
                continue;
            }
            if bytes[j] == b'"' {
                return Some(j + 1);
            }
            j += 1;
        }
        return Some(bytes.len());
    }
    if bytes[i] == b'\'' {
        return char_literal_end(src, i);
    }
    None
}

fn push_blank_preserving_newlines(out: &mut String, slice: &str) {
    for b in slice.bytes() {
        if b == b'\n' {
            out.push('\n');
        } else {
            out.push(' ');
        }
    }
}

fn strip_rust_lexical(src: &str, keep_strings: bool) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let mut depth = 1usize;
            i += 2;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            continue;
        }
        if let Some(end) = scan_string_or_char_end(src, i) {
            if keep_strings {
                out.push_str(&src[i..end]);
            } else {
                let delim = if bytes[i] == b'\'' { '\'' } else { '"' };
                out.push(delim);
                for b in src[i..end].bytes() {
                    if b == b'\n' {
                        out.push('\n');
                    }
                }
                out.push(delim);
            }
            i = end;
            continue;
        }
        if bytes[i] < 0x80 {
            out.push(bytes[i] as char);
            i += 1;
        } else if let Some(ch) = src[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn strip_rust_comments_and_strings(src: &str) -> String {
    strip_rust_lexical(src, false)
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, b) in s.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                parts.push(&s[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

fn is_cfg_test_attribute(attr_body: &str) -> bool {
    let compact: String = attr_body
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let Some(inner) = compact
        .strip_prefix("cfg(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    if inner == "test" {
        return true;
    }
    if inner.starts_with("not(") {
        return false;
    }
    if let Some(args) = inner
        .strip_prefix("all(")
        .or_else(|| inner.strip_prefix("any("))
        .and_then(|s| s.strip_suffix(')'))
    {
        return split_top_level_commas(args).contains(&"test");
    }
    false
}

fn scan_attr_end(code: &str, hash_pos: usize, has_strings: bool) -> Option<usize> {
    let bytes = code.as_bytes();
    if bytes.get(hash_pos) != Some(&b'#') || bytes.get(hash_pos + 1) != Some(&b'[') {
        return None;
    }
    let mut j = hash_pos + 2;
    let mut bracket_depth = 1usize;
    while j < bytes.len() && bracket_depth > 0 {
        if has_strings && let Some(end) = scan_string_or_char_end(code, j) {
            j = end;
            continue;
        }
        match bytes[j] {
            b'[' => bracket_depth += 1,
            b']' => bracket_depth -= 1,
            _ => {}
        }
        j += 1;
    }
    (bracket_depth == 0).then_some(j)
}

fn strip_cfg_test_items(code: &str, has_strings: bool) -> String {
    let bytes = code.as_bytes();
    let mut out = String::with_capacity(code.len());
    let mut i = 0;
    while i < bytes.len() {
        if has_strings && let Some(end) = scan_string_or_char_end(code, i) {
            out.push_str(&code[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'#'
            && bytes.get(i + 1) == Some(&b'[')
            && let Some(attr_end) = scan_attr_end(code, i, has_strings)
            && is_cfg_test_attribute(&code[i + 2..attr_end - 1])
        {
            push_blank_preserving_newlines(&mut out, &code[i..attr_end]);
            i = attr_end;

            loop {
                let ws_start = i;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                push_blank_preserving_newlines(&mut out, &code[ws_start..i]);
                if i < bytes.len()
                    && bytes[i] == b'#'
                    && bytes.get(i + 1) == Some(&b'[')
                    && let Some(next_attr_end) = scan_attr_end(code, i, has_strings)
                {
                    push_blank_preserving_newlines(&mut out, &code[i..next_attr_end]);
                    i = next_attr_end;
                } else {
                    break;
                }
            }

            let mut brace_depth = 0usize;
            let mut paren_depth = 0usize;
            let mut bracket_depth = 0usize;
            while i < bytes.len() {
                if has_strings && let Some(end) = scan_string_or_char_end(code, i) {
                    push_blank_preserving_newlines(&mut out, &code[i..end]);
                    i = end;
                    continue;
                }
                let b = bytes[i];
                if b == b'}' && brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
                    break;
                }
                if b == b'\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
                i += 1;
                match b {
                    b'(' => paren_depth += 1,
                    b')' => paren_depth = paren_depth.saturating_sub(1),
                    b'[' => bracket_depth += 1,
                    b']' => bracket_depth = bracket_depth.saturating_sub(1),
                    b'{' => brace_depth += 1,
                    b'}' => {
                        brace_depth = brace_depth.saturating_sub(1);
                        if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
                            break;
                        }
                    }
                    b';' if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                        break;
                    }
                    _ => {}
                }
            }
            continue;
        }
        if bytes[i] < 0x80 {
            out.push(bytes[i] as char);
            i += 1;
        } else if let Some(ch) = code[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn production_code_no_strings(raw: &str) -> String {
    strip_cfg_test_items(&strip_rust_lexical(raw, false), false)
}

fn production_code_with_strings(raw: &str) -> String {
    strip_cfg_test_items(&strip_rust_lexical(raw, true), true)
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn find_dot_call_await_lines(code: &str, method: &str) -> Vec<usize> {
    let bytes = code.as_bytes();
    let method_bytes = method.as_bytes();
    let mut lines = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'.' {
            i += 1;
            continue;
        }
        let m_start = skip_ws(bytes, i + 1);
        let m_end = m_start + method_bytes.len();
        if m_end > bytes.len() || &bytes[m_start..m_end] != method_bytes {
            i += 1;
            continue;
        }
        if m_end < bytes.len() && is_ident_byte(bytes[m_end]) {
            i += 1;
            continue;
        }
        let open = skip_ws(bytes, m_end);
        if bytes.get(open) != Some(&b'(') {
            i += 1;
            continue;
        }
        let close = skip_ws(bytes, open + 1);
        if bytes.get(close) != Some(&b')') {
            i += 1;
            continue;
        }
        let dot2 = skip_ws(bytes, close + 1);
        if bytes.get(dot2) != Some(&b'.') {
            i += 1;
            continue;
        }
        let await_start = skip_ws(bytes, dot2 + 1);
        let await_end = await_start + 5;
        if await_end <= bytes.len()
            && &bytes[await_start..await_end] == b"await"
            && (await_end == bytes.len() || !is_ident_byte(bytes[await_end]))
        {
            lines.push(line_number_at(code, i));
            i = await_end;
            continue;
        }
        i += 1;
    }
    lines
}

fn find_cmd_start_spawn_lines(code: &str) -> Vec<usize> {
    let bytes = code.as_bytes();
    let lines_vec: Vec<&str> = code.lines().collect();
    let mut hits = Vec::new();
    let mut offset = 0;
    while let Some(pos) = code[offset..].find("Command::new") {
        let start = offset + pos;
        let after = start + "Command::new".len();
        offset = after;
        if start > 0 && is_ident_byte(bytes[start - 1]) {
            continue;
        }
        let open = skip_ws(bytes, after);
        if bytes.get(open) != Some(&b'(') {
            continue;
        }
        let arg_start = skip_ws(bytes, open + 1);
        let Some(arg_end) = scan_string_or_char_end(code, arg_start) else {
            continue;
        };
        let literal = code[arg_start..arg_end].to_ascii_lowercase();
        let is_cmd = literal == "\"cmd\"" || literal == "\"cmd.exe\"";
        if !is_cmd {
            continue;
        }
        let line_no = line_number_at(code, start);
        let lo = line_no.saturating_sub(16);
        let hi = (line_no + 15).min(lines_vec.len());
        let window_lower = lines_vec[lo..hi].join("\n").to_ascii_lowercase();
        if window_lower.contains("\"/c\"") || window_lower.contains("\"start\"") {
            hits.push(line_no);
        }
    }
    hits
}

fn find_bare_pipe_create_lines(code: &str) -> Vec<usize> {
    let bytes = code.as_bytes();
    let mut hits = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'.' {
            i += 1;
            continue;
        }
        let m_start = skip_ws(bytes, i + 1);
        let m_end = m_start + "create".len();
        if m_end <= bytes.len()
            && &bytes[m_start..m_end] == b"create"
            && (m_end == bytes.len() || !is_ident_byte(bytes[m_end]))
        {
            let open = skip_ws(bytes, m_end);
            if bytes.get(open) == Some(&b'(') {
                hits.push(line_number_at(code, i));
                i = open + 1;
                continue;
            }
        }
        i += 1;
    }
    hits
}

fn find_cfg_router_assign_lines(code: &str) -> Vec<usize> {
    let bytes = code.as_bytes();
    let mut hits = Vec::new();
    let mut offset = 0;
    while let Some(pos) = code[offset..].find("cfg") {
        let start = offset + pos;
        let after_cfg = start + 3;
        offset = after_cfg;
        if start > 0 && is_ident_byte(bytes[start - 1]) {
            continue;
        }
        let dot = skip_ws(bytes, after_cfg);
        if bytes.get(dot) != Some(&b'.') {
            continue;
        }
        let r_start = skip_ws(bytes, dot + 1);
        let r_end = r_start + "router".len();
        if r_end > bytes.len()
            || &bytes[r_start..r_end] != b"router"
            || (r_end < bytes.len() && is_ident_byte(bytes[r_end]))
        {
            continue;
        }
        let eq = skip_ws(bytes, r_end);
        if bytes.get(eq) == Some(&b'=') && bytes.get(eq + 1) != Some(&b'=') {
            hits.push(line_number_at(code, start));
        }
    }
    hits
}

fn find_granted_hosts_mutation_lines(code: &str) -> Vec<(usize, &'static str)> {
    const MUTATORS: [&str; 8] = [
        "insert", "entry", "get_mut", "remove", "clear", "retain", "append", "extend",
    ];
    let bytes = code.as_bytes();
    let mut hits = Vec::new();
    let mut offset = 0;
    while let Some(pos) = code[offset..].find("granted_hosts") {
        let start = offset + pos;
        let after_field = start + "granted_hosts".len();
        offset = after_field;
        if start > 0 && is_ident_byte(bytes[start - 1]) {
            continue;
        }
        if after_field < bytes.len() && is_ident_byte(bytes[after_field]) {
            continue;
        }
        let dot = skip_ws(bytes, after_field);
        if bytes.get(dot) != Some(&b'.') {
            continue;
        }
        let m_start = skip_ws(bytes, dot + 1);
        for &method in &MUTATORS {
            let m_end = m_start + method.len();
            if m_end <= bytes.len()
                && &bytes[m_start..m_end] == method.as_bytes()
                && (m_end == bytes.len() || !is_ident_byte(bytes[m_end]))
            {
                let open = skip_ws(bytes, m_end);
                if bytes.get(open) == Some(&b'(') {
                    hits.push((line_number_at(code, start), method));
                    break;
                }
            }
        }
    }
    hits
}

#[test]
fn headless_gateway_has_zero_banned_c_and_zero_gui_deps_across_targets() {
    let banned_c_crates = [
        "openssl-sys",
        "ring",
        "aws-lc-sys",
        "aws-lc-fips-sys",
        "libsqlite3-sys",
        "zstd-sys",
    ];
    let gui_crates = [
        "cpui",
        "cpui-desktop",
        "cpui-icons",
        "winit",
        "tray-icon",
        "objc2-app-kit",
        "tauri",
        "wry",
        "tao",
        "zenpie-gui",
        "zenpie-gui-model",
        "zenpie-client",
    ];
    let gateway_banned_legacy = ["deser", "deser-json", "h2", "reqwest", "tokio-tungstenite"];
    let gui_banned_gateway = [
        "zenpie-gateway",
        "zenpie-core",
        "zenpie-host",
        "zenpie-agent",
        "wasmi",
        "axum",
        "deser",
        "deser-json",
        "hyper",
        "hyper-util",
        "h2",
        "reqwest",
        "tokio-tungstenite",
    ];

    for target in [
        "aarch64-apple-darwin",
        "x86_64-unknown-linux-musl",
        "x86_64-pc-windows-msvc",
    ] {
        let headless_deps = active_crate_names(&["--target", target, "-p", "zenpie-gateway"]);
        for banned in banned_c_crates {
            assert!(
                !headless_deps.contains(banned),
                "banned C/FFI crate `{banned}` compiled into headless `zenpie-gateway` on `{target}`"
            );
        }
        for gui in gui_crates {
            assert!(
                !headless_deps.contains(gui),
                "GUI crate `{gui}` leaked into headless `zenpie-gateway` on `{target}`"
            );
        }
        for legacy in gateway_banned_legacy {
            assert!(
                !headless_deps.contains(legacy),
                "legacy crate `{legacy}` leaked into `zenpie-gateway` on `{target}`"
            );
        }
        // Core library crates must remain free of C compiler / native allocator sys crates
        // (unlike the `zenpie-gateway` binary crate which intentionally links `mimalloc`).
        for pure_rust_lib in ["zenpie-core", "zenpie-host", "zenpie-agent"] {
            let lib_deps = active_crate_names(&["--target", target, "-p", pure_rust_lib]);
            for native_build in ["cc", "cmake", "bindgen", "libmimalloc-sys"] {
                assert!(
                    !lib_deps.contains(native_build),
                    "pure-Rust library `{pure_rust_lib}` pulled native build crate `{native_build}` on `{target}`"
                );
            }
        }
    }

    for target in [
        "aarch64-apple-darwin",
        "x86_64-unknown-linux-gnu",
        "x86_64-pc-windows-msvc",
    ] {
        let gui_deps = active_crate_names(&["--target", target, "-p", "zenpie-gui"]);
        for banned in gui_banned_gateway {
            assert!(
                !gui_deps.contains(banned),
                "gateway/legacy crate `{banned}` leaked into `zenpie-gui` on `{target}`"
            );
        }
    }

    let abi_deps = active_crate_names(&["-p", "zenpie-abi"]);
    for forbidden in [
        "deser",
        "deser-json",
        "reqwest",
        "tokio",
        "axum",
        "wasmi",
        "tauri",
        "openssl-sys",
        "ring",
    ] {
        assert!(
            !abi_deps.contains(forbidden),
            "zenpie-abi must stay a minimal serde-only leaf crate, found forbidden `{forbidden}` in {abi_deps:?}"
        );
    }
}

#[test]
fn crates_have_no_mod_rs_files() {
    let mut files = Vec::new();
    walk_rs_files(&workspace_root().join("crates"), &mut files);
    let mod_files: Vec<PathBuf> = files
        .into_iter()
        .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some("mod.rs"))
        .collect();
    assert!(
        mod_files.is_empty(),
        "mod.rs files violate clippy::mod_module_files policy: {mod_files:?}"
    );
}

#[test]
fn production_crates_have_no_bare_allow_attributes() {
    let mut files = Vec::new();
    walk_rs_files(&workspace_root().join("crates"), &mut files);
    let mut violations = Vec::new();
    for path in files {
        let content = fs::read_to_string(&path).expect("read rust source");
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("#[allow(") || trimmed.starts_with("#![allow(") {
                violations.push(format!("{}:{}: {}", path.display(), idx + 1, trimmed));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "bare #[allow(...)] attributes found (use #[expect(..., reason = ...)] instead):\n{}",
        violations.join("\n")
    );
}

#[test]
fn tray_module_has_zero_tauri_or_webview_imports() {
    let desktop_src = workspace_root().join("crates/gui/zenpie-gui/src");
    let mut tray_files = Vec::new();
    let tray_rs = desktop_src.join("tray.rs");
    if tray_rs.is_file() {
        tray_files.push(tray_rs);
    }
    let tray_dir = desktop_src.join("tray");
    if tray_dir.is_dir() {
        walk_rs_files(&tray_dir, &mut tray_files);
    }
    let win_tray = desktop_src.join("host/win_tray.rs");
    if win_tray.is_file() {
        tray_files.push(win_tray);
    }
    assert!(
        !tray_files.is_empty(),
        "expected tray source files under crates/gui/zenpie-gui/src"
    );

    let forbidden = [
        "tauri",
        "wry",
        "tao",
        "objc2_web_kit",
        "WKWebView",
        "WebviewWindow",
    ];
    let mut violations = Vec::new();
    for path in tray_files {
        let raw = fs::read_to_string(&path).expect("read tray source");
        let code = strip_rust_comments_and_strings(&raw);
        for (idx, line) in code.lines().enumerate() {
            for kw in forbidden {
                if line.contains(kw) {
                    violations.push(format!(
                        "{}:{}: forbidden `{kw}` token in native tray module: {}",
                        path.display(),
                        idx + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "C2 architecture violation: native tray module must stay free of Tauri/WebView imports:\n{}",
        violations.join("\n")
    );
}

#[test]
fn production_crates_have_no_unbounded_body_collect_await() {
    let root = workspace_root();
    let mut violations = Vec::new();
    for path in walk_crate_production_rs_files() {
        let raw = fs::read_to_string(&path).expect("read rust source");
        let code = production_code_no_strings(&raw);
        for line in find_dot_call_await_lines(&code, "collect") {
            violations.push(format!(
                "{}:{}: unbounded `.collect().await` (use `collect_limited(max_bytes)` instead)",
                rel_unix_path(&root, &path),
                line
            ));
        }
    }
    assert!(
        violations.is_empty(),
        "F3 regression: unbounded `.collect().await` found in production code:\n{}",
        violations.join("\n")
    );
}

#[test]
fn production_crates_have_no_unbounded_http_bytes_or_text_await() {
    let root = workspace_root();
    let mut violations = Vec::new();
    for path in walk_crate_production_rs_files() {
        let rel = rel_unix_path(&root, &path);
        if rel == "crates/shared/zenpie-x/src/http.rs" {
            continue;
        }
        let raw = fs::read_to_string(&path).expect("read rust source");
        let code = production_code_no_strings(&raw);
        for method in ["bytes", "text"] {
            for line in find_dot_call_await_lines(&code, method) {
                violations.push(format!(
                    "{rel}:{line}: unbounded `.{method}().await` outside `crates/shared/zenpie-x/src/http.rs` (use `read_bounded_bytes` / `read_bounded_prefix`)"
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "F4 regression: unbounded HTTP `.bytes().await`/`.text().await` found in production code:\n{}",
        violations.join("\n")
    );
}

#[test]
fn production_crates_have_no_direct_gzip_or_deflate_decoder() {
    let root = workspace_root();
    let allowed = [
        "crates/shared/zenpie-x/src/archive.rs",
        "crates/shared/zenpie-x/src/ws_rpc.rs",
    ];
    let mut violations = Vec::new();
    for path in walk_crate_production_rs_files() {
        let rel = rel_unix_path(&root, &path);
        if allowed.contains(&rel.as_str()) {
            continue;
        }
        let raw = fs::read_to_string(&path).expect("read rust source");
        let code = production_code_no_strings(&raw);
        for (idx, line) in code.lines().enumerate() {
            for token in ["GzDecoder", "DeflateDecoder"] {
                if contains_ident(line, token) {
                    violations.push(format!(
                        "{rel}:{}: direct `{token}` outside bounded decompression modules ({allowed:?})",
                        idx + 1
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "F5 regression: direct `GzDecoder`/`DeflateDecoder` found outside bounded modules:\n{}",
        violations.join("\n")
    );
}

#[test]
fn production_crates_forbid_windows_cmd_start_launcher() {
    let root = workspace_root();
    let mut violations = Vec::new();
    for path in walk_crate_production_rs_files() {
        let raw = fs::read_to_string(&path).expect("read rust source");
        let code = production_code_with_strings(&raw);
        for line in find_cmd_start_spawn_lines(&code) {
            violations.push(format!(
                "{}:{line}: forbidden `Command::new(\"cmd\")` with `/C` or `start` (use `ShellExecuteW`)",
                rel_unix_path(&root, &path)
            ));
        }
    }
    assert!(
        violations.is_empty(),
        "E1 regression: Windows cmd.exe launcher found in production code:\n{}",
        violations.join("\n")
    );
}

#[test]
fn windows_ipc_pipe_requires_explicit_security_attributes() {
    let ipc_path = workspace_root().join("crates/shared/zenpie-x/src/ipc.rs");
    let raw = fs::read_to_string(&ipc_path).expect("read crates/shared/zenpie-x/src/ipc.rs");
    let code_no_str = production_code_no_strings(&raw);
    let code_with_str = production_code_with_strings(&raw);

    assert!(
        code_no_str.contains("ServerOptions::new")
            && code_no_str.contains("create_with_security_attributes_raw"),
        "E4 regression: crates/shared/zenpie-x/src/ipc.rs must create Windows named pipes via `ServerOptions::new` + `create_with_security_attributes_raw`"
    );
    assert!(
        code_with_str.contains("D:P(A;;GA;;;OW)(A;;GA;;;SY)"),
        "E4 regression: crates/shared/zenpie-x/src/ipc.rs must keep owner-only SDDL `D:P(A;;GA;;;OW)(A;;GA;;;SY)`"
    );

    let bare_creates = find_bare_pipe_create_lines(&code_no_str);
    assert!(
        bare_creates.is_empty(),
        "E4 regression: bare `.create(...)` without explicit security attributes in crates/shared/zenpie-x/src/ipc.rs at lines {bare_creates:?}"
    );
}

#[test]
fn sync_install_never_auto_confirms_or_applies_plugins() {
    let root = workspace_root();
    let targets = [
        "crates/gateway/zenpie-gateway/src/gateway/sync/install.rs",
        "crates/gui/zenpie-gui-model/src/session/commands_sync.rs",
    ];
    let forbidden = [
        "confirm_plugin",
        "apply_staged",
        "install_recommended_plugins",
    ];
    let mut violations = Vec::new();
    for rel in targets {
        let path = root.join(rel);
        let raw = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
        let code = production_code_no_strings(&raw);
        for (idx, line) in code.lines().enumerate() {
            for kw in forbidden {
                if line.contains(kw) {
                    violations.push(format!(
                        "{rel}:{}: forbidden auto-trust/auto-install token `{kw}` in sync path",
                        idx + 1
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "A1 regression: sync path must never auto-confirm or auto-apply plugins:\n{}",
        violations.join("\n")
    );
}

#[test]
fn gateway_router_assignment_stays_centralized() {
    let root = workspace_root();
    // `state.rs` owns `apply_router_config`, which delegates persistence/mirroring to
    // `provider_models/routes_sync.rs` (`store_router_config` / `store_router_settings_view`).
    let allowed = [
        "crates/gateway/zenpie-gateway/src/gateway/state.rs",
        "crates/gateway/zenpie-gateway/src/gateway/provider_models/routes_sync.rs",
    ];
    let mut violations = Vec::new();
    for path in walk_crate_production_rs_files() {
        let rel = rel_unix_path(&root, &path);
        if allowed.contains(&rel.as_str()) {
            continue;
        }
        let raw = fs::read_to_string(&path).expect("read rust source");
        let code = production_code_no_strings(&raw);
        for line in find_cfg_router_assign_lines(&code) {
            violations.push(format!(
                "{rel}:{line}: direct `cfg.router =` outside centralized router setter (`state::apply_router_config`)"
            ));
        }
    }
    assert!(
        violations.is_empty(),
        "B3 regression: direct `cfg.router =` assignment found outside centralized router helpers:\n{}",
        violations.join("\n")
    );
}

#[test]
fn gateway_granted_hosts_mutations_stay_centralized() {
    let root = workspace_root();
    let mut violations = Vec::new();
    for path in walk_crate_production_rs_files() {
        let rel = rel_unix_path(&root, &path);
        if rel == "crates/gateway/zenpie-gateway/src/gateway/state.rs" {
            continue;
        }
        let raw = fs::read_to_string(&path).expect("read rust source");
        let code = production_code_no_strings(&raw);
        for (line, method) in find_granted_hosts_mutation_lines(&code) {
            // Plugin uninstall cleanup only removes a plugin's grants.
            if rel == "crates/gateway/zenpie-gateway/src/gateway/discovery/stage.rs"
                && method == "remove"
            {
                continue;
            }
            violations.push(format!(
                "{rel}:{line}: direct `.granted_hosts.{method}(...)` mutation outside `state::set_granted_hosts` / `state::grant_host`"
            ));
        }
    }
    assert!(
        violations.is_empty(),
        "B4 regression: direct `.granted_hosts.` mutation found outside `state.rs`:\n{}",
        violations.join("\n")
    );
}

#[test]
fn local_ops_api_forbids_client_controlled_import_paths() {
    let rel = "crates/shared/zenpie-api/src/local_ops.rs";
    let raw = fs::read_to_string(workspace_root().join(rel)).expect("read local_ops.rs");
    let code = production_code_no_strings(&raw);
    let mut violations = Vec::new();
    for (idx, line) in code.lines().enumerate() {
        for forbidden in ["allowed_paths", "detected_path"] {
            if contains_ident(line, forbidden) {
                violations.push(format!(
                    "{rel}:{}: forbidden client-controlled field `{forbidden}`",
                    idx + 1
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "B1 regression: client-controlled import path fields leaked back into `local_ops.rs`:\n{}",
        violations.join("\n")
    );
}

fn walk_ui_source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_ui_source_files(&path, out);
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("ts" | "tsx" | "js" | "jsx")
        ) {
            out.push(path);
        }
    }
}

#[test]
fn desktop_ui_forbids_dangerously_set_inner_html() {
    let root = workspace_root();
    let mut files = Vec::new();
    walk_ui_source_files(&root.join("apps/desktop-ui/src"), &mut files);
    files.sort();
    assert!(!files.is_empty(), "expected desktop UI source files");
    let mut violations = Vec::new();
    for path in files {
        let raw = fs::read_to_string(&path).expect("read ui source");
        for (idx, line) in raw.lines().enumerate() {
            if line.contains("dangerouslySetInnerHTML") {
                violations.push(format!(
                    "{}:{}: forbidden `dangerouslySetInnerHTML` (render sanitized SVG via <img src=\"data:image/svg+xml,...\">)",
                    rel_unix_path(&root, &path),
                    idx + 1
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "E2 regression: `dangerouslySetInnerHTML` found in desktop UI:\n{}",
        violations.join("\n")
    );
}

#[test]
fn background_autosync_strips_keychain_before_apply() {
    let rel = "crates/gateway/zenpie-gateway/src/gateway/agents/autosync.rs";
    let raw = fs::read_to_string(workspace_root().join(rel)).expect("read autosync.rs");
    let code = production_code_no_strings(&raw);
    let strip_pos = code.find(".without_keychain()");
    let apply_pos = code.find("host.apply(");
    assert!(
        strip_pos.is_some() && apply_pos.is_some() && strip_pos < apply_pos,
        "autosync must call `.without_keychain()` before `host.apply(...)` in `{rel}`"
    );
}

#[test]
fn arch_guard_helpers_catch_synthetic_regressions_and_ignore_cfg_test() {
    // 1. cfg(test) stripping ignores test blocks & test helpers while keeping #[cfg(not(test))].
    let sample = r#"
#[cfg(test)]
use flate2::read::GzDecoder;

#[cfg(not(test))]
fn prod_only() {
    let _ = body.collect().await;
}

#[cfg(all(test, debug_assertions))]
mod tests {
    fn ignored() {
        let _ = resp.bytes().await;
        let _ = resp.text().await;
        let _ = std::process::Command::new("cmd").args(["/C", "start", "", "https://x"]);
        cfg.router = next;
        cfg.granted_hosts.insert("p".into(), vec![]);
    }
}
"#;
    let prod_no_str = production_code_no_strings(sample);
    let prod_with_str = production_code_with_strings(sample);
    assert_eq!(find_dot_call_await_lines(&prod_no_str, "collect"), vec![7]);
    assert!(find_dot_call_await_lines(&prod_no_str, "bytes").is_empty());
    assert!(find_dot_call_await_lines(&prod_no_str, "text").is_empty());
    assert!(!contains_ident(&prod_no_str, "GzDecoder"));
    assert!(find_cmd_start_spawn_lines(&prod_with_str).is_empty());
    assert!(find_cfg_router_assign_lines(&prod_no_str).is_empty());
    assert!(find_granted_hosts_mutation_lines(&prod_no_str).is_empty());

    // 2. Positive detection for multiline calls & every guard family.
    let f3_f4 = "let a = body\n    .collect()\n    .await;\nlet b = r.bytes()\n    .await;\nlet c = r.text().await;\nlet ok = body.collect_limited(10).await;\n";
    let f3_f4_clean = production_code_no_strings(f3_f4);
    assert_eq!(find_dot_call_await_lines(&f3_f4_clean, "collect"), vec![2]);
    assert_eq!(find_dot_call_await_lines(&f3_f4_clean, "bytes"), vec![4]);
    assert_eq!(find_dot_call_await_lines(&f3_f4_clean, "text"), vec![6]);

    let e1 = r#"fn bad(u: &str) { let _ = Command::new("cmd").args(["/C", "start", "", u]); }"#;
    assert_eq!(
        find_cmd_start_spawn_lines(&production_code_with_strings(e1)),
        vec![1]
    );
    let e1_comment = r#"// Command::new("cmd").args(["/C", "start", "", u])"#;
    assert!(find_cmd_start_spawn_lines(&production_code_with_strings(e1_comment)).is_empty());

    let e4_bad = "let s = ServerOptions::new().create(&name)?;";
    assert_eq!(
        find_bare_pipe_create_lines(&production_code_no_strings(e4_bad)),
        vec![1]
    );
    let e4_good = "let s = opts.create_with_security_attributes_raw(name, ptr)?;";
    assert!(find_bare_pipe_create_lines(&production_code_no_strings(e4_good)).is_empty());

    let b3_b4 = "if cfg.router == other {}\ncfg.router = next;\ncfg.granted_hosts.get(\"p\");\ncfg.granted_hosts\n    .insert(\"p\".into(), vec![]);\n";
    let b3_b4_clean = production_code_no_strings(b3_b4);
    assert_eq!(find_cfg_router_assign_lines(&b3_b4_clean), vec![2]);
    assert_eq!(
        find_granted_hosts_mutation_lines(&b3_b4_clean),
        vec![(4, "insert")]
    );

    let f5_a1_b1 = "let d = GzDecoder::new(r); let d2 = DeflateDecoder::new(r);\napply_staged_unified();\nstruct Req { allowed_paths: Vec<String>, detected_path: Option<String> }\n";
    let f5_a1_b1_clean = production_code_no_strings(f5_a1_b1);
    assert!(contains_ident(&f5_a1_b1_clean, "GzDecoder"));
    assert!(contains_ident(&f5_a1_b1_clean, "DeflateDecoder"));
    assert!(f5_a1_b1_clean.contains("apply_staged"));
    assert!(contains_ident(&f5_a1_b1_clean, "allowed_paths"));
    assert!(contains_ident(&f5_a1_b1_clean, "detected_path"));

    // 3. IPC closure helper catches orphan Rust commands and broken TS bridge calls.
    let fake_gui = r#"
        fn dispatch_sync(cmd: &str) -> Option<()> {
            match cmd {
                "ui_ready" => Some(()),
                "orphan_rust_cmd" => Some(()),
                "get_snapshot" => Some(()),
                _ => None,
            }
        }
        fn dispatch_async(cmd: String) -> Result<(), String> {
            match cmd.as_str() {
                "verify_capture_png" => Ok(()),
                _ => Err(format!("unknown command: {cmd}")),
            }
        }
        .invoke_handler(tauri::generate_handler![dispatch])
    "#;
    let fake_bridge = r#"
        async function ask<T>(command: string, args: Record<string, unknown>, otherwise: T): Promise<T> {
          return inApp ? invoke<T>('dispatch', { cmd: command, args }) : otherwise;
        }
        export const bridge = {
          uiReady: () => act('ui_ready'),
          broken: () => ask<void>('missing_in_rust', {}, undefined),
        };
    "#;
    let gui_cmds = extract_gui_registered_commands(fake_gui);
    let ts_cmds = extract_bridge_commands(fake_bridge);
    assert!(gui_cmds.contains("orphan_rust_cmd"));
    assert!(!gui_cmds.contains("verify_capture_png"));
    assert!(ts_cmds.contains("missing_in_rust"));
    assert!(!ts_cmds.contains("dispatch"));
    assert!(
        gui_cmds
            .difference(&ts_cmds)
            .any(|c| c == "orphan_rust_cmd")
    );
    assert!(
        ts_cmds
            .difference(&gui_cmds)
            .any(|c| c == "missing_in_rust")
    );
}

fn extract_gui_registered_commands(gui_src: &str) -> BTreeSet<String> {
    let code = strip_rust_lexical(gui_src, true);
    assert!(
        code.contains("tauri::generate_handler![dispatch]"),
        "gui.rs must register the single `dispatch` command"
    );
    let mut out = BTreeSet::new();
    for header in ["fn dispatch_sync", "fn dispatch_async"] {
        let start = code
            .find(header)
            .unwrap_or_else(|| panic!("could not find `{header}` in gui.rs"));
        let rest = &code[start..];
        let open = rest
            .find('{')
            .unwrap_or_else(|| panic!("missing body for `{header}` in gui.rs"));
        let bytes = rest.as_bytes();
        let mut depth = 0usize;
        let mut close = None;
        let mut i = open;
        while i < bytes.len() {
            match bytes[i] {
                b'"' => {
                    i += 1;
                    while i < bytes.len() && bytes[i] != b'"' {
                        if bytes[i] == b'\\' {
                            i += 1;
                        }
                        i += 1;
                    }
                }
                b'{' => depth += 1,
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        close = Some(i);
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        let end = close.unwrap_or_else(|| panic!("unterminated body for `{header}` in gui.rs"));
        let body = &rest[open..=end];
        let body_bytes = body.as_bytes();
        let mut k = 0;
        while k < body_bytes.len() {
            if body_bytes[k] != b'"' {
                k += 1;
                continue;
            }
            let str_start = k + 1;
            let mut j = str_start;
            while j < body_bytes.len() && body_bytes[j] != b'"' {
                if body_bytes[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            let content = &body[str_start..j.min(body.len())];
            let after = skip_ws(body_bytes, j + 1);
            if body[after..].starts_with("=>")
                && !content.is_empty()
                && content.bytes().all(is_ident_byte)
                && !content.starts_with("verify_")
                && content != "get_snapshot"
            {
                out.insert(content.to_string());
            }
            k = j + 1;
        }
    }
    out
}

fn extract_bridge_commands(bridge_src: &str) -> BTreeSet<String> {
    let bytes = bridge_src.as_bytes();
    let mut out = BTreeSet::new();
    for needle in ["act(", "ask<", "ask(", "invoke<", "invoke("] {
        let mut offset = 0;
        while let Some(pos) = bridge_src[offset..].find(needle) {
            let start = offset + pos;
            offset = start + needle.len();
            if start > 0 && is_ident_byte(bytes[start - 1]) {
                continue;
            }
            let mut i = offset;
            if needle.ends_with('<') {
                // Skip balanced generic type parameters `<...>` before `(`.
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    match bytes[i] {
                        b'<' => depth += 1,
                        b'>' => depth = depth.saturating_sub(1),
                        _ => {}
                    }
                    i += 1;
                }
                i = skip_ws(bytes, i);
                if bytes.get(i) != Some(&b'(') {
                    continue;
                }
                i += 1;
            }
            i = skip_ws(bytes, i);
            let quote = match bytes.get(i) {
                Some(&b'\'') => b'\'',
                Some(&b'"') => b'"',
                _ => continue,
            };
            let str_start = i + 1;
            let mut j = str_start;
            while j < bytes.len() && bytes[j] != quote && bytes[j] != b'\n' {
                j += 1;
            }
            if bytes.get(j) == Some(&quote) {
                let cmd = &bridge_src[str_start..j];
                if !cmd.is_empty() && cmd.bytes().all(is_ident_byte) && cmd != "dispatch" {
                    out.insert(cmd.to_string());
                }
            }
        }
    }
    out
}

#[test]
fn gui_commands_match_frontend_bridge() {
    let root = workspace_root();
    let gui_src =
        fs::read_to_string(root.join("crates/gui/zenpie-gui/src/gui.rs")).expect("read gui.rs");
    let bridge_src =
        fs::read_to_string(root.join("apps/desktop-ui/src/bridge.ts")).expect("read bridge.ts");

    let gui_cmds = extract_gui_registered_commands(&gui_src);
    let ts_cmds = extract_bridge_commands(&bridge_src);
    assert!(
        !gui_cmds.is_empty(),
        "expected non-empty gui.rs command set"
    );
    assert!(
        !ts_cmds.is_empty(),
        "expected non-empty bridge.ts command set"
    );

    let only_in_gui: Vec<_> = gui_cmds.difference(&ts_cmds).cloned().collect();
    let only_in_ts: Vec<_> = ts_cmds.difference(&gui_cmds).cloned().collect();
    assert!(
        only_in_gui.is_empty() && only_in_ts.is_empty(),
        "Tauri IPC drift between gui.rs and apps/desktop-ui/src/bridge.ts!\n  only in gui.rs (uncalled): {only_in_gui:?}\n  only in bridge.ts (missing handler): {only_in_ts:?}"
    );
}
