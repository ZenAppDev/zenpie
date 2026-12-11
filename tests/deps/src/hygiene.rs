//! Repository hygiene & file-size hard-gate rules (0 `mod.rs`, `<= 1100` LOC, 0 `allow(...)`).
//!
//! Pure functions over `(relative_path, file_bytes)` so every rule is unit-tested against
//! synthetic inputs before running across `git ls-files` in `tests/workspace.rs`.

use crate::Violation;

/// Hard maximum line count for any tracked text file (excluding `Cargo.lock` and binary assets).
pub const MAX_TRACKED_FILE_LINES: usize = 1100;

const BINARY_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "ico", "icns", "woff", "woff2", "ttf", "otf", "wasm",
    "zip", "gz", "exe", "dll", "so", "dylib", "pdf",
];

/// Returns `true` if `rel_path` is a vendored skill under `.agents/skills/`.
fn is_vendored_skill_path(normalized: &str) -> bool {
    normalized.starts_with(".agents/skills/")
}

/// Returns `true` if `rel_path` is excluded from the text line-count ceiling.
pub fn is_line_limit_excluded(rel_path: &str) -> bool {
    let normalized = rel_path.replace('\\', "/");
    if is_vendored_skill_path(&normalized) {
        return true;
    }
    let file_name = normalized.rsplit('/').next().unwrap_or(&normalized);
    if file_name == "Cargo.lock" {
        return true;
    }
    if let Some((_, ext)) = file_name.rsplit_once('.') {
        let lower = ext.to_ascii_lowercase();
        if BINARY_EXTENSIONS.iter().any(|b| *b == lower) {
            return true;
        }
    }
    false
}

/// Check a single tracked file against the repository hygiene hard redlines:
/// 1. `no-mod-rs`: 0 files named `mod.rs` anywhere in the repository.
/// 2. `file-line-limit`: 0 tracked text files exceeding [`MAX_TRACKED_FILE_LINES`] (`1100`) lines.
/// 3. `no-allow-attr`: 0 `.rs` files containing `#[allow(...)]`, `#![allow(...)]`, or
///    `#[cfg_attr(..., allow(...))]` attributes.
pub fn check_tracked_file(rel_path: &str, bytes: &[u8]) -> Vec<Violation> {
    let normalized = rel_path.replace('\\', "/");
    let file_name = normalized.rsplit('/').next().unwrap_or(&normalized);
    let mut out = Vec::new();

    if file_name == "mod.rs" {
        out.push(Violation {
            rule: "no-mod-rs",
            detail: format!(
                "`{normalized}` 使用了已禁用的 `mod.rs` 命名；请改为同名父模块文件 `foo.rs` + `foo/bar.rs`"
            ),
        });
    }

    let Ok(text) = std::str::from_utf8(bytes) else {
        return out;
    };

    if !is_line_limit_excluded(&normalized) {
        let line_count = text.lines().count();
        if line_count > MAX_TRACKED_FILE_LINES {
            out.push(Violation {
                rule: "file-line-limit",
                detail: format!(
                    "`{normalized}` 共 {line_count} 行，超过仓库硬上限 {MAX_TRACKED_FILE_LINES} 行"
                ),
            });
        }
    }

    if file_name.ends_with(".rs") {
        for line in find_forbidden_allow_attr_lines(text) {
            out.push(Violation {
                rule: "no-allow-attr",
                detail: format!(
                    "`{normalized}:{line}` 含有禁用的 `allow(...)` 属性；请修复根因或改用编译器校验的 `#[expect(..., reason = \"...\")]`"
                ),
            });
        }
    }

    out
}

/// Blank out Rust comments, string literals, raw strings, and char literals while preserving `\n`
/// so attribute scanning is immune to comments and test string literals while keeping line numbers.
pub fn strip_rust_comments_and_strings(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0;

    while i < len {
        let b = bytes[i];

        // Line comment `//...`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
            continue;
        }

        // Nested block comment `/* ... */`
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

        // Raw string `r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`
        if let Some((prefix_len, hashes)) = detect_raw_string_start(bytes, i) {
            out.extend(std::iter::repeat_n(b' ', prefix_len));
            i += prefix_len;
            while i < len {
                if bytes[i] == b'"' && has_n_hashes(bytes, i + 1, hashes) {
                    out.extend(std::iter::repeat_n(b' ', hashes + 1));
                    i += 1 + hashes;
                    break;
                }
                out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                i += 1;
            }
            continue;
        }

        // Normal string `"..."` (or `b"..."` / `c"..."`)
        if b == b'"' {
            out.push(b' ');
            i += 1;
            while i < len {
                let c = bytes[i];
                if c == b'\\' && i + 1 < len {
                    out.push(b' ');
                    out.push(if bytes[i + 1] == b'\n' { b'\n' } else { b' ' });
                    i += 2;
                    continue;
                }
                out.push(if c == b'\n' { b'\n' } else { b' ' });
                i += 1;
                if c == b'"' {
                    break;
                }
            }
            continue;
        }

        // Char literal `'x'` / `'\''` (do not consume lifetimes like `'static` or `'a`)
        if b == b'\''
            && let Some(end) = detect_char_literal_end(bytes, i)
        {
            out.extend(std::iter::repeat_n(b' ', end - i));
            i = end;
            continue;
        }

        out.push(b);
        i += 1;
    }

    String::from_utf8(out).unwrap_or_default()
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

fn detect_char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    if start + 2 >= len {
        return None;
    }
    if bytes[start + 1] == b'\\' {
        let mut j = start + 2;
        while j < len && bytes[j] != b'\'' && bytes[j] != b'\n' && j - start <= 12 {
            j += 1;
        }
        if j < len && bytes[j] == b'\'' {
            return Some(j + 1);
        }
        None
    } else if bytes[start + 1] != b'\'' && bytes[start + 1] != b'\n' {
        // Multi-byte UTF-8 char literal or single ASCII char followed immediately by `'`
        let s = std::str::from_utf8(&bytes[start + 1..]).ok()?;
        let ch = s.chars().next()?;
        let close = start + 1 + ch.len_utf8();
        if close < len && bytes[close] == b'\'' {
            Some(close + 1)
        } else {
            None
        }
    } else {
        None
    }
}

/// Return 1-based line numbers of every Rust attribute (`#[...]` / `#![...]`) containing `allow(`.
pub fn find_forbidden_allow_attr_lines(src: &str) -> Vec<usize> {
    let cleaned = strip_rust_comments_and_strings(src);
    let bytes = cleaned.as_bytes();
    let len = bytes.len();
    let mut lines = Vec::new();
    let mut line_no = 1usize;
    let mut i = 0;

    while i < len {
        if bytes[i] == b'\n' {
            line_no += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'#' {
            let attr_line = line_no;
            let mut j = i + 1;
            while j < len && bytes[j].is_ascii_whitespace() {
                if bytes[j] == b'\n' {
                    line_no += 1;
                }
                j += 1;
            }
            if j < len && bytes[j] == b'!' {
                j += 1;
                while j < len && bytes[j].is_ascii_whitespace() {
                    if bytes[j] == b'\n' {
                        line_no += 1;
                    }
                    j += 1;
                }
            }
            if j < len && bytes[j] == b'[' {
                let body_start = j + 1;
                let mut depth = 1usize;
                j += 1;
                while j < len && depth > 0 {
                    if bytes[j] == b'\n' {
                        line_no += 1;
                    } else if bytes[j] == b'[' {
                        depth += 1;
                    } else if bytes[j] == b']' {
                        depth -= 1;
                    }
                    j += 1;
                }
                let body_end = j.saturating_sub(1);
                if body_start <= body_end && attr_body_contains_allow(&bytes[body_start..body_end])
                {
                    lines.push(attr_line);
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }

    lines
}

fn attr_body_contains_allow(body: &[u8]) -> bool {
    let kw = b"allow";
    let mut i = 0;
    while i + kw.len() <= body.len() {
        if &body[i..i + kw.len()] == kw {
            let prev_ok = i == 0 || (!body[i - 1].is_ascii_alphanumeric() && body[i - 1] != b'_');
            if prev_ok {
                let mut k = i + kw.len();
                while k < body.len() && body[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < body.len() && body[k] == b'(' {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_mod_rs_anywhere() {
        let v = check_tracked_file("crates/zenpie-host/src/wasm/mod.rs", b"pub mod a;\n");
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].rule, "no-mod-rs");
    }

    #[test]
    fn flags_oversized_file_and_skips_cargo_lock_and_binaries() {
        let ok_1100 = "x\n".repeat(MAX_TRACKED_FILE_LINES);
        assert!(check_tracked_file("crates/foo/src/lib.rs", ok_1100.as_bytes()).is_empty());

        let bad_1101 = "x\n".repeat(MAX_TRACKED_FILE_LINES + 1);
        let v = check_tracked_file("crates/foo/src/lib.rs", bad_1101.as_bytes());
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].rule, "file-line-limit");

        assert!(check_tracked_file("Cargo.lock", bad_1101.as_bytes()).is_empty());
        assert!(check_tracked_file("assets/brand/icon.png", bad_1101.as_bytes()).is_empty());
    }

    #[test]
    fn flags_allow_variants_while_ignoring_strings_comments_and_expect() {
        let clean = concat!(
            "// #[",
            "allow(dead_code)] in comment\n",
            "/* #![",
            "allow(unsafe_code)] in block comment */\n",
            "#[expect(dead_code, reason = \"narrow compiler-verified suppression\")]\n",
            "fn demo() {\n",
            "    let s = \"#[",
            "allow(dead_code)]\";\n",
            "    let _ = s;\n",
            "}\n",
        );
        assert!(check_tracked_file("crates/foo/src/lib.rs", clean.as_bytes()).is_empty());

        let outer = concat!("fn a() {}\n#[", "allow(dead_code)]\nfn b() {}\n");
        let v1 = check_tracked_file("crates/foo/src/lib.rs", outer.as_bytes());
        assert_eq!(v1.len(), 1);
        assert_eq!(v1[0].rule, "no-allow-attr");
        assert!(v1[0].detail.contains(":2`"));

        let inner_multiline = concat!("#![\n    ", "allow(\n        unsafe_code\n    )\n]\n");
        let v2 = check_tracked_file("crates/foo/src/guest.rs", inner_multiline.as_bytes());
        assert_eq!(v2.len(), 1);
        assert!(v2[0].detail.contains(":1`"));

        let cfg_attr = concat!(
            "#[cfg_attr(not(target_os = \"macos\"), ",
            "allow(dead_code))]\nfn m() {}\n"
        );
        let v3 = check_tracked_file("crates/foo/src/mac.rs", cfg_attr.as_bytes());
        assert_eq!(v3.len(), 1);
    }

    #[test]
    fn enforces_line_limit_and_no_allow_on_zenpie_desktop() {
        let target = "crates/zenpie-desktop/src/ui/models.rs";

        let bad_1101 = "x\n".repeat(MAX_TRACKED_FILE_LINES + 1);
        let line_violations = check_tracked_file(target, bad_1101.as_bytes());
        assert_eq!(line_violations.len(), 1);
        assert_eq!(line_violations[0].rule, "file-line-limit");

        let allow_src = concat!("#[", "allow(dead_code)]\nfn desktop_item() {}\n");
        let allow_violations = check_tracked_file(target, allow_src.as_bytes());
        assert_eq!(allow_violations.len(), 1);
        assert_eq!(allow_violations[0].rule, "no-allow-attr");
    }
}
