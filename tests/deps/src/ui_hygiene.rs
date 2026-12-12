//! Desktop UI/UX static hygiene rules enforced on every PR via `zenpie-deps-guard`.
//!
//! Pure functions over `(relative_path, file_bytes)` so every rule is unit-tested against
//! synthetic violating and clean inputs before running across `git ls-files` in `tests/workspace.rs`.
//!
//! Covered rules:
//! - E-01 `ui-no-raw-colors`
//! - E-02 `ui-forbidden-terminology-and-copy`
//! - E-03 `ui-native-cursor-hygiene`
//! - E-04a `ui-icon-stack-hygiene`
//! - E-07a `ui-motion-hygiene`
//! - E-08 `ui-typography-shape-elevation-hygiene`
//! - E-10 `ui-truncate-requires-min-w-0`
//! - B-01 `ui-no-border-on-overlay-shadows`
//! - B-04 `ui-popover-presence-should-render`
//! - `desktop-no-unwrap` (strict, no inline escape hatch)
//!
//! Inline auditable escape hatch for all line-scoped `ui-*` rules:
//! place `// ui-hygiene-ok: <non-empty reason>` on the violating line or the line immediately above it.

mod backfill;
mod lexer;

use crate::Violation;
use crate::hygiene::strip_rust_comments_and_strings;
use lexer::{
    StringLiteral, blank_spans, collect_ui_hygiene_exempt_lines, extract_prod_string_literals,
    find_inline_cfg_test_mod_spans, is_ident_continue, line_number_at, skip_balanced, skip_ws,
    starts_with_keyword,
};
use std::collections::BTreeSet;

const FORBIDDEN_TERMS: &[&str] = &["节点联邦", "对等节点", "联邦", "备援"];
const VAGUE_BUTTON_LABELS: &[&str] = &["确定", "好的", "提交", "OK", "Yes"];

const RAW_COLOR_FNS: &[&str] = &[
    "rgb",
    "rgba",
    "hsla",
    "hex_color",
    "white",
    "black",
    "red",
    "green",
    "blue",
    "yellow",
];

const HSLA_RAW_CTORS: &[&str] = &[
    "Hsla::white",
    "Hsla::black",
    "Hsla::transparent_black",
    "Hsla::new",
];

const THEME_CHROMATIC_FIELDS: &[&str] = &["red", "green", "blue", "yellow", "cyan", "magenta"];

const TAILWIND_TEXT_METHODS: &[&str] = &[
    ".text_2xs(",
    ".text_xs(",
    ".text_sm(",
    ".text_base(",
    ".text_lg(",
    ".text_xl(",
    ".text_2xl(",
    ".text_3xl(",
    ".text_size(",
];

const TAILWIND_ROUNDED_METHODS: &[&str] = &[
    ".rounded_none(",
    ".rounded_xs(",
    ".rounded_sm(",
    ".rounded_md(",
    ".rounded_lg(",
    ".rounded_xl(",
    ".rounded_2xl(",
    ".rounded_3xl(",
    ".rounded_full(",
];

const TAILWIND_SHADOW_METHODS: &[&str] = &[
    ".shadow_xs(",
    ".shadow_sm(",
    ".shadow_md(",
    ".shadow_lg(",
    ".shadow_xl(",
    ".shadow_2xl(",
];

pub(super) struct UiViolationSink<'a> {
    out: &'a mut Vec<Violation>,
    exempt_lines: &'a BTreeSet<usize>,
}

impl<'a> UiViolationSink<'a> {
    fn new(out: &'a mut Vec<Violation>, exempt_lines: &'a BTreeSet<usize>) -> Self {
        Self { out, exempt_lines }
    }

    pub(super) fn push(&mut self, line: usize, rule: &'static str, detail: String) {
        if !self.exempt_lines.contains(&line) {
            self.out.push(Violation { rule, detail });
        }
    }
}

fn is_test_rs_file(normalized: &str) -> bool {
    let file_name = normalized.rsplit('/').next().unwrap_or(normalized);
    file_name == "tests.rs" || file_name.starts_with("tests_") || file_name.ends_with("_tests.rs")
}

fn is_desktop_src_prod_rs(normalized: &str) -> bool {
    normalized.starts_with("crates/zenpie-desktop/src/")
        && normalized.ends_with(".rs")
        && !is_test_rs_file(normalized)
}

fn is_desktop_ui_prod_rs(normalized: &str) -> bool {
    normalized.starts_with("crates/zenpie-desktop/src/ui/")
        && normalized.ends_with(".rs")
        && !is_test_rs_file(normalized)
}

/// Check a single tracked file against all Desktop UI/UX static hygiene redlines.
pub fn check_tracked_file(rel_path: &str, bytes: &[u8]) -> Vec<Violation> {
    let normalized = rel_path.replace('\\', "/");
    let mut out = Vec::new();

    // E-04a (part 1): repo-wide SVG asset allowlist (excluding vendored skills).
    if normalized.to_ascii_lowercase().ends_with(".svg")
        && !normalized.starts_with(".agents/skills/")
        && !normalized.starts_with("assets/brand/")
        && !normalized.starts_with("crates/zenpie-desktop/assets/icons/")
    {
        out.push(Violation {
            rule: "ui-icon-stack-hygiene",
            detail: format!(
                "`{normalized}` 位于允许目录之外；SVG 资产只允许放在 `assets/brand/` 或 `crates/zenpie-desktop/assets/icons/`"
            ),
        });
    }

    if !is_desktop_src_prod_rs(&normalized) {
        return out;
    }

    let Ok(text) = std::str::from_utf8(bytes) else {
        return out;
    };

    let stripped = strip_rust_comments_and_strings(text);
    let test_spans = find_inline_cfg_test_mod_spans(&stripped);
    let prod_code = blank_spans(&stripped, &test_spans);

    // Zero `.unwrap()` across all `crates/zenpie-desktop/src/**` production code.
    check_no_unwrap(&normalized, &prod_code, &mut out);

    if !is_desktop_ui_prod_rs(&normalized) {
        return out;
    }

    let strings = extract_prod_string_literals(text, &test_spans);
    let exempt_lines = collect_ui_hygiene_exempt_lines(text);
    let mut sink = UiViolationSink::new(&mut out, &exempt_lines);

    check_no_raw_colors(&normalized, &prod_code, &strings, &mut sink);
    check_terminology_and_copy(&normalized, &prod_code, &strings, &mut sink);
    check_native_cursor(&normalized, &prod_code, &mut sink);
    check_inline_svg(&normalized, &strings, &mut sink);
    check_motion_hygiene(&normalized, &prod_code, &mut sink);
    check_typography_shape_elevation(&normalized, &prod_code, &mut sink);
    check_truncate_requires_min_w_0(&normalized, &prod_code, &mut sink);
    backfill::check_backfill_rules(&normalized, &prod_code, &mut sink);

    out
}

// ---------------------------------------------------------------------------
// Desktop-wide: zero `.unwrap()` in production code
// ---------------------------------------------------------------------------

fn check_no_unwrap(rel_path: &str, prod_code: &str, out: &mut Vec<Violation>) {
    let bytes = prod_code.as_bytes();
    let needle = b".unwrap";
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let after = skip_ws(bytes, i + needle.len());
            if bytes.get(after) == Some(&b'(') {
                let line = line_number_at(prod_code, i);
                out.push(Violation {
                    rule: "desktop-no-unwrap",
                    detail: format!(
                        "`{rel_path}:{line}` 生产代码禁止调用 `.unwrap()`；请使用 `?`、模式匹配或带上下文的 `.expect(...)`"
                    ),
                });
            }
        }
        i += 1;
    }
}

// ---------------------------------------------------------------------------
// E-01: `ui-no-raw-colors`
// ---------------------------------------------------------------------------

fn check_no_raw_colors(
    rel_path: &str,
    prod_code: &str,
    strings: &[StringLiteral],
    sink: &mut UiViolationSink<'_>,
) {
    let bytes = prod_code.as_bytes();
    let len = bytes.len();

    // 1. Standalone color constructors (`rgb(`, `rgba(`, `hsla(`, `hex_color(`, `white(`, ...)
    for &name in RAW_COLOR_FNS {
        let nb = name.as_bytes();
        let mut i = 0;
        while i + nb.len() <= len {
            if &bytes[i..i + nb.len()] == nb {
                let prev_ok = i == 0 || (!is_ident_continue(bytes[i - 1]) && bytes[i - 1] != b'.');
                let is_hsla_ctor = i >= 6 && &bytes[i - 6..i] == b"Hsla::";
                if prev_ok && !is_hsla_ctor {
                    let after = skip_ws(bytes, i + nb.len());
                    if bytes.get(after) == Some(&b'(') {
                        let line = line_number_at(prod_code, i);
                        sink.push(
                            line,
                            "ui-no-raw-colors",
                            format!(
                                "`{rel_path}:{line}` 禁止在 UI 视图中直接调用 `{name}(...)`；请从 `crate::tokens` / `zp_tokens(cx).colors` 读取"
                            ),
                        );
                    }
                }
            }
            i += 1;
        }
    }

    // 2. `Hsla::white(`, `Hsla::black(`, `Hsla::transparent_black(`, `Hsla::new(`
    for &ctor in HSLA_RAW_CTORS {
        let cb = ctor.as_bytes();
        let mut i = 0;
        while i + cb.len() <= len {
            if &bytes[i..i + cb.len()] == cb
                && (i == 0 || !is_ident_continue(bytes[i - 1]))
                && bytes.get(skip_ws(bytes, i + cb.len())) == Some(&b'(')
            {
                let line = line_number_at(prod_code, i);
                sink.push(
                    line,
                    "ui-no-raw-colors",
                    format!(
                        "`{rel_path}:{line}` 禁止在 UI 视图中直接调用 `{ctor}(...)`；请从 `ColorTokens` 或 `OrreryPalette` 读取"
                    ),
                );
            }
            i += 1;
        }
    }

    // 3. `Hsla::from(Rgba {` / `Hsla::from(gpui_kit::Rgba {`
    let hsla_from = b"Hsla::from";
    let mut i = 0;
    while i + hsla_from.len() <= len {
        if &bytes[i..i + hsla_from.len()] == hsla_from
            && (i == 0 || !is_ident_continue(bytes[i - 1]))
        {
            let mut k = skip_ws(bytes, i + hsla_from.len());
            if bytes.get(k) == Some(&b'(') {
                k = skip_ws(bytes, k + 1);
                if bytes[k..].starts_with(b"gpui_kit::") {
                    k = skip_ws(bytes, k + b"gpui_kit::".len());
                }
                if starts_with_keyword(bytes, k, b"Rgba") {
                    let after_rgba = skip_ws(bytes, k + 4);
                    if bytes.get(after_rgba) == Some(&b'{') {
                        let line = line_number_at(prod_code, i);
                        sink.push(
                            line,
                            "ui-no-raw-colors",
                            format!(
                                "`{rel_path}:{line}` 禁止在 UI 视图中构造 `Hsla::from(Rgba {{ ... }})`；请通过 `crate::tokens` 辅助函数转换"
                            ),
                        );
                    }
                }
            }
        }
        i += 1;
    }

    // 4. `0x[0-9a-fA-F]{6,8}` integer hex literals in UI code
    i = 0;
    while i + 2 < len {
        if bytes[i] == b'0'
            && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X')
            && (i == 0 || !is_ident_continue(bytes[i - 1]))
        {
            let mut j = i + 2;
            let mut hex_digits = 0usize;
            while j < len && (bytes[j].is_ascii_hexdigit() || bytes[j] == b'_') {
                if bytes[j].is_ascii_hexdigit() {
                    hex_digits += 1;
                }
                j += 1;
            }
            if matches!(hex_digits, 6..=8) && (j == len || !is_ident_continue(bytes[j])) {
                let line = line_number_at(prod_code, i);
                sink.push(
                    line,
                    "ui-no-raw-colors",
                    format!(
                        "`{rel_path}:{line}` 禁止在 UI 视图中使用裸十六进制色值字面量 `{}`",
                        &prod_code[i..j]
                    ),
                );
            }
            i = j;
            continue;
        }
        i += 1;
    }

    // 5. `cx.theme().red` / `green` / `blue` / `yellow` / `cyan` / `magenta`
    let theme_prefix = b"cx.theme()";
    i = 0;
    while i + theme_prefix.len() <= len {
        if &bytes[i..i + theme_prefix.len()] == theme_prefix
            && (i == 0 || !is_ident_continue(bytes[i - 1]))
        {
            let mut k = skip_ws(bytes, i + theme_prefix.len());
            if bytes.get(k) == Some(&b'.') {
                k = skip_ws(bytes, k + 1);
                for &field in THEME_CHROMATIC_FIELDS {
                    if starts_with_keyword(bytes, k, field.as_bytes()) {
                        let line = line_number_at(prod_code, i);
                        sink.push(
                            line,
                            "ui-no-raw-colors",
                            format!(
                                "`{rel_path}:{line}` 禁止绕过 `ColorTokens` 直接读取 `cx.theme().{field}`"
                            ),
                        );
                    }
                }
            }
        }
        i += 1;
    }

    // 6. Raw hex strings `"#[0-9a-fA-F]{3,8}"`
    for lit in strings {
        if let Some(hex) = find_hex_color_in_str(&lit.content) {
            sink.push(
                lit.line,
                "ui-no-raw-colors",
                format!(
                    "`{rel_path}:{}` 禁止在 UI 视图字符串中写裸色值 `{hex}`；请从 `ColorTokens` 读取",
                    lit.line
                ),
            );
        }
    }
}

fn find_hex_color_in_str(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i] == b'#' && (i == 0 || !is_ident_continue(bytes[i - 1])) {
            let mut j = i + 1;
            while j < len && bytes[j].is_ascii_hexdigit() {
                j += 1;
            }
            let hex_len = j - (i + 1);
            let next_ok = j == len || !bytes[j].is_ascii_alphanumeric();
            if matches!(hex_len, 3 | 4 | 6 | 8) && next_ok {
                return Some(&s[i..j]);
            }
            i = j;
            continue;
        }
        i += 1;
    }
    None
}

// ---------------------------------------------------------------------------
// E-02: `ui-forbidden-terminology-and-copy`
// ---------------------------------------------------------------------------

fn check_terminology_and_copy(
    rel_path: &str,
    prod_code: &str,
    strings: &[StringLiteral],
    sink: &mut UiViolationSink<'_>,
) {
    for lit in strings {
        // 1. Forbidden legacy terminology across all UI production string literals.
        for &term in FORBIDDEN_TERMS {
            if lit.content.contains(term) {
                sink.push(
                    lit.line,
                    "ui-forbidden-terminology-and-copy",
                    format!(
                        "`{rel_path}:{}` 生产文案禁止出现旧术语 `{term}`（统一使用「远程节点」/「备用」）",
                        lit.line
                    ),
                );
            }
        }

        // 2. Vague button labels `.label("确定" | "好的" | "提交" | "OK" | "Yes")`.
        if VAGUE_BUTTON_LABELS.contains(&lit.content.as_str())
            && preceding_code_ends_with_call(prod_code, lit.start_byte, ".label(")
        {
            sink.push(
                lit.line,
                "ui-forbidden-terminology-and-copy",
                format!(
                    "`{rel_path}:{}` 按钮文案禁止使用含糊的 `.label(\"{}\")`；请使用具体「动词+对象」命名",
                    lit.line, lit.content
                ),
            );
        }
    }
}

fn preceding_code_ends_with_call(prod_code: &str, start_byte: usize, suffix: &str) -> bool {
    let prefix = &prod_code[..start_byte.min(prod_code.len())];
    let trimmed = prefix.trim_end();
    trimmed.ends_with(suffix)
}

// ---------------------------------------------------------------------------
// E-03: `ui-native-cursor-hygiene`
// ---------------------------------------------------------------------------

fn check_native_cursor(rel_path: &str, prod_code: &str, sink: &mut UiViolationSink<'_>) {
    if rel_path == "crates/zenpie-desktop/src/ui/components/external_link.rs" {
        return;
    }
    let bytes = prod_code.as_bytes();
    let needle = b".cursor_pointer";
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle
            && bytes.get(skip_ws(bytes, i + needle.len())) == Some(&b'(')
        {
            let line = line_number_at(prod_code, i);
            sink.push(
                line,
                "ui-native-cursor-hygiene",
                format!(
                    "`{rel_path}:{line}` 禁止在应用内控件使用 `.cursor_pointer()`；原生桌面控件统一保持默认箭头光标，外部链接请走 `Link`/专用外部链接组件"
                ),
            );
        }
        i += 1;
    }
}

// ---------------------------------------------------------------------------
// E-04a (part 2): inline `<svg` in UI production strings
// ---------------------------------------------------------------------------

fn check_inline_svg(rel_path: &str, strings: &[StringLiteral], sink: &mut UiViolationSink<'_>) {
    for lit in strings {
        if lit.content.to_ascii_lowercase().contains("<svg") {
            sink.push(
                lit.line,
                "ui-icon-stack-hygiene",
                format!(
                    "`{rel_path}:{}` 禁止在 UI 生产代码中内联 `<svg` 字符串；请使用 `crate::icons` 三层图标栈",
                    lit.line
                ),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// E-07a: `ui-motion-hygiene`
// ---------------------------------------------------------------------------

fn check_motion_hygiene(rel_path: &str, prod_code: &str, sink: &mut UiViolationSink<'_>) {
    let bytes = prod_code.as_bytes();
    let len = bytes.len();

    for forbidden in ["Easing::Linear", "Easing::EaseIn"] {
        let fb = forbidden.as_bytes();
        let mut i = 0;
        while i + fb.len() <= len {
            if &bytes[i..i + fb.len()] == fb
                && (i == 0 || !is_ident_continue(bytes[i - 1]))
                && (i + fb.len() == len || !is_ident_continue(bytes[i + fb.len()]))
            {
                let line = line_number_at(prod_code, i);
                sink.push(
                    line,
                    "ui-motion-hygiene",
                    format!(
                        "`{rel_path}:{line}` 禁止在 UI 动效中使用 `{forbidden}`；请使用 `tokens.motion.gpui_ease_out()` 或 `gpui_ease_drawer()`"
                    ),
                );
            }
            i += 1;
        }
    }

    let needle = b"Transition::new";
    let mut i = 0;
    while i + needle.len() <= len {
        if &bytes[i..i + needle.len()] == needle && (i == 0 || !is_ident_continue(bytes[i - 1])) {
            let mut k = skip_ws(bytes, i + needle.len());
            if bytes.get(k) == Some(&b'(') {
                k = skip_ws(bytes, k + 1);
                if bytes[k..].starts_with(b"std::time::") {
                    k = skip_ws(bytes, k + b"std::time::".len());
                }
                if bytes[k..].starts_with(b"Duration::from_millis")
                    && bytes.get(skip_ws(bytes, k + b"Duration::from_millis".len())) == Some(&b'(')
                {
                    let line = line_number_at(prod_code, i);
                    sink.push(
                        line,
                        "ui-motion-hygiene",
                        format!(
                            "`{rel_path}:{line}` 禁止在 `Transition::new(...)` 中硬编码 `Duration::from_millis(...)`；请读取 `tokens.motion.*` 或 `Duration::ZERO`"
                        ),
                    );
                }
            }
        }
        i += 1;
    }
}

// ---------------------------------------------------------------------------
// E-08: `ui-typography-shape-elevation-hygiene`
// ---------------------------------------------------------------------------

fn check_typography_shape_elevation(
    rel_path: &str,
    prod_code: &str,
    sink: &mut UiViolationSink<'_>,
) {
    let bytes = prod_code.as_bytes();
    let len = bytes.len();

    // 1. Typography: ban Tailwind `.text_xs()` etc. & raw `.text_size(...)`
    for &pat in TAILWIND_TEXT_METHODS {
        for pos in find_method_call_positions(prod_code, pat) {
            let line = line_number_at(prod_code, pos);
            sink.push(
                line,
                "ui-typography-shape-elevation-hygiene",
                format!(
                    "`{rel_path}:{line}` 禁止使用 `{pat})`；请改用 `.zp_text(tokens.typography.*, &fonts)` 以守住 11px 字号底线与角色刻度"
                ),
            );
        }
    }

    // 2. Finite radius: ban Tailwind `.rounded_*()` and raw `.rounded(px(...))`
    for &pat in TAILWIND_ROUNDED_METHODS {
        for pos in find_method_call_positions(prod_code, pat) {
            let line = line_number_at(prod_code, pos);
            sink.push(
                line,
                "ui-typography-shape-elevation-hygiene",
                format!(
                    "`{rel_path}:{line}` 禁止使用 `{pat})`；请使用 `.rounded(tokens.radius.*)` 或 `concentric_inner_radius`"
                ),
            );
        }
    }
    let rounded_needle = b".rounded";
    let mut i = 0;
    while i + rounded_needle.len() <= len {
        if &bytes[i..i + rounded_needle.len()] == rounded_needle {
            let mut k = skip_ws(bytes, i + rounded_needle.len());
            if bytes.get(k) == Some(&b'(') {
                k = skip_ws(bytes, k + 1);
                if starts_with_keyword(bytes, k, b"px")
                    && bytes.get(skip_ws(bytes, k + 2)) == Some(&b'(')
                {
                    let line = line_number_at(prod_code, i);
                    sink.push(
                        line,
                        "ui-typography-shape-elevation-hygiene",
                        format!(
                            "`{rel_path}:{line}` 禁止使用裸 `.rounded(px(...))`；请使用 `tokens.radius.*` 或 `concentric_inner_radius`"
                        ),
                    );
                }
            }
        }
        i += 1;
    }

    // 3. Elevation & No Glow: ban `.shadow_xs()`..`.shadow_2xl()`, `backdrop_blur`, non-zero `.blur_radius(...)`
    for &pat in TAILWIND_SHADOW_METHODS {
        for pos in find_method_call_positions(prod_code, pat) {
            let line = line_number_at(prod_code, pos);
            sink.push(
                line,
                "ui-typography-shape-elevation-hygiene",
                format!(
                    "`{rel_path}:{line}` 禁止使用 `{pat})`；投影仅允许通过 `tokens.shadow.*` 词汇表施加在浮层或抽屉上"
                ),
            );
        }
    }
    let blur_kw = b"backdrop_blur";
    i = 0;
    while i + blur_kw.len() <= len {
        if starts_with_keyword(bytes, i, blur_kw) {
            let line = line_number_at(prod_code, i);
            sink.push(
                line,
                "ui-typography-shape-elevation-hygiene",
                format!("`{rel_path}:{line}` 禁止使用 `backdrop_blur`（The No Glow Rule）"),
            );
        }
        i += 1;
    }
    let blur_radius_needle = b".blur_radius";
    i = 0;
    while i + blur_radius_needle.len() <= len {
        if &bytes[i..i + blur_radius_needle.len()] == blur_radius_needle {
            let k = skip_ws(bytes, i + blur_radius_needle.len());
            if bytes.get(k) == Some(&b'(') {
                let end = skip_balanced(bytes, k, b'(', b')');
                let arg = prod_code[k + 1..end.saturating_sub(1)].trim();
                let compact_arg: String =
                    arg.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                if compact_arg != "px(0.0)" && compact_arg != "px(0)" {
                    let line = line_number_at(prod_code, i);
                    sink.push(
                        line,
                        "ui-typography-shape-elevation-hygiene",
                        format!(
                            "`{rel_path}:{line}` 禁止非零 `.blur_radius({arg})`；模糊投影必须统一经 `tokens.shadow.*` 提供"
                        ),
                    );
                }
            }
        }
        i += 1;
    }
}

fn find_method_call_positions(prod_code: &str, pat: &str) -> Vec<usize> {
    let bytes = prod_code.as_bytes();
    let method = pat.trim_end_matches('(').as_bytes();
    let mut positions = Vec::new();
    let mut i = 0;
    while i + method.len() <= bytes.len() {
        if &bytes[i..i + method.len()] == method {
            let after = skip_ws(bytes, i + method.len());
            if bytes.get(after) == Some(&b'(') {
                positions.push(i);
            }
        }
        i += 1;
    }
    positions
}

// ---------------------------------------------------------------------------
// E-10: `ui-truncate-requires-min-w-0`
// ---------------------------------------------------------------------------

fn check_truncate_requires_min_w_0(
    rel_path: &str,
    prod_code: &str,
    sink: &mut UiViolationSink<'_>,
) {
    let lines: Vec<&str> = prod_code.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        let bytes = line.as_bytes();
        let needle = b".truncate";
        let mut col = 0;
        while col + needle.len() <= bytes.len() {
            if &bytes[col..col + needle.len()] == needle {
                let open = skip_ws(bytes, col + needle.len());
                if bytes.get(open) == Some(&b'(') {
                    let after_open = skip_ws(bytes, open + 1);
                    // Only GPUI element `.truncate()` (empty parens), NOT `Vec::truncate(n)`.
                    if bytes.get(after_open) == Some(&b')') {
                        let same_line_has = line[..col].contains(".min_w_0()");
                        let prev_start = idx.saturating_sub(8);
                        let prev_has = lines[prev_start..idx]
                            .iter()
                            .any(|prev| prev.contains(".min_w_0()"));
                        if !same_line_has && !prev_has {
                            let line_no = idx + 1;
                            sink.push(
                                line_no,
                                "ui-truncate-requires-min-w-0",
                                format!(
                                    "`{rel_path}:{line_no}` 使用 `.truncate()` 时必须在当前链或其前 8 行内显式配对 `.min_w_0()`"
                                ),
                            );
                        }
                    }
                }
            }
            col += 1;
        }
    }
}

#[cfg(test)]
mod tests;
