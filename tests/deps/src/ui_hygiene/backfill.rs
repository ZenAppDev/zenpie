//! Structural bug-prevention backfill checks (B-01, B-04) for Desktop UI/UX hygiene.
//!
//! Deterministic, zero-false-positive static checks over stripped production Rust code:
//! - B-01 `ui-no-border-on-overlay-shadows`
//! - B-04 `ui-popover-presence-should-render`

use super::UiViolationSink;
use super::lexer::{
    is_ident_continue, line_number_at, skip_balanced, skip_ws, starts_with_keyword,
};

const FLUENT_MODIFIER_METHODS: &[&str] = &["when", "when_some", "when_none", "map"];

/// Run structural backfill checks on a single desktop UI production `.rs` file.
pub(super) fn check_backfill_rules(
    rel_path: &str,
    prod_code: &str,
    sink: &mut UiViolationSink<'_>,
) {
    check_no_border_on_overlay_shadows(rel_path, prod_code, sink);
    check_popover_presence_should_render(rel_path, prod_code, sink);
}

// ---------------------------------------------------------------------------
// B-01: `ui-no-border-on-overlay-shadows`
// ---------------------------------------------------------------------------

fn check_no_border_on_overlay_shadows(
    rel_path: &str,
    prod_code: &str,
    sink: &mut UiViolationSink<'_>,
) {
    if !contains_method_call(prod_code, "overlay_shadows") {
        return;
    }

    let events = collect_fn_and_let_events(prod_code);
    let shadow_calls = find_all_method_calls(prod_code, "shadow");
    if shadow_calls.is_empty() {
        return;
    }

    let mut overlay_vars: Vec<&str> = Vec::new();
    let mut ev_idx = 0usize;

    for call in shadow_calls {
        while ev_idx < events.len() && events[ev_idx].pos < call.dot_pos {
            match events[ev_idx].kind {
                ScopeEventKind::FnBoundary => overlay_vars.clear(),
                ScopeEventKind::LetBinding { name, rhs } => {
                    let is_overlay = contains_method_call(rhs, "overlay_shadows")
                        || overlay_vars.iter().any(|v| contains_ident(rhs, v));
                    update_var_set(&mut overlay_vars, name, is_overlay);
                }
            }
            ev_idx += 1;
        }

        let arg = &prod_code[call.open_paren + 1..call.close_paren.saturating_sub(1)];
        let uses_overlay = contains_method_call(arg, "overlay_shadows")
            || overlay_vars.iter().any(|v| contains_ident(arg, v));
        if !uses_overlay {
            continue;
        }

        let shadow_start_line = line_number_at(prod_code, call.dot_pos);
        let shadow_end_line = line_number_at(prod_code, call.close_paren.saturating_sub(1));
        let min_line = shadow_start_line.saturating_sub(10);
        let max_line = shadow_end_line + 10;

        let mut cur_dot = call.dot_pos;
        let mut reported_lines: Vec<usize> = Vec::new();
        for _ in 0..5 {
            let chain = parse_builder_chain(prod_code, cur_dot);
            for border_pos in find_method_on_builder(prod_code, &chain, "border_1") {
                let border_line = line_number_at(prod_code, border_pos);
                if (min_line..=max_line).contains(&border_line)
                    && !reported_lines.contains(&border_line)
                {
                    reported_lines.push(border_line);
                    sink.push(
                        border_line,
                        "ui-no-border-on-overlay-shadows",
                        format!(
                            "`{rel_path}:{border_line}` 禁止在已调用 `overlay_shadows()` 的浮层构建链上叠加 `.border_1()`（`overlay_shadows()` 已内置 1px `overlay_ring`，叠加会造成双层描边）"
                        ),
                    );
                }
            }
            let Some(parent_dot) = enclosing_fluent_modifier_dot(prod_code, chain.start) else {
                break;
            };
            cur_dot = parent_dot;
        }
    }
}

// ---------------------------------------------------------------------------
// B-04: `ui-popover-presence-should-render`
// ---------------------------------------------------------------------------

fn check_popover_presence_should_render(
    rel_path: &str,
    prod_code: &str,
    sink: &mut UiViolationSink<'_>,
) {
    if !contains_popover_new(prod_code) || !contains_ctor_call(prod_code, "Presence::new") {
        return;
    }

    let events = collect_fn_and_let_events(prod_code);
    let valid_exit_overlay_file = is_valid_exit_overlay_file(prod_code, &events);
    let open_calls = find_all_method_calls(prod_code, "open");
    if open_calls.is_empty() {
        return;
    }

    let mut popover_vars: Vec<&str> = Vec::new();
    let mut should_render_vars: Vec<&str> = Vec::new();
    let mut ev_idx = 0usize;

    for call in open_calls {
        while ev_idx < events.len() && events[ev_idx].pos < call.dot_pos {
            match events[ev_idx].kind {
                ScopeEventKind::FnBoundary => {
                    popover_vars.clear();
                    should_render_vars.clear();
                }
                ScopeEventKind::LetBinding { name, rhs } => {
                    let is_popover = contains_popover_new(rhs)
                        || popover_vars.iter().any(|v| contains_ident(rhs, v));
                    update_var_set(&mut popover_vars, name, is_popover);

                    let is_should_render = contains_method_call(rhs, "should_render")
                        || should_render_vars.iter().any(|v| contains_ident(rhs, v));
                    update_var_set(&mut should_render_vars, name, is_should_render);
                }
            }
            ev_idx += 1;
        }

        let chain = parse_builder_chain(prod_code, call.dot_pos);
        let root = strip_leading_return(prod_code[chain.start..chain.root_end].trim());
        let is_popover_chain = contains_popover_new(root) || popover_vars.contains(&root);
        if !is_popover_chain {
            continue;
        }

        let arg = prod_code[call.open_paren + 1..call.close_paren.saturating_sub(1)].trim();
        if contains_method_call(arg, "should_render")
            || should_render_vars.iter().any(|v| contains_ident(arg, v))
            || valid_exit_overlay_file
        {
            continue;
        }

        let line = line_number_at(prod_code, call.dot_pos);
        sink.push(
            line,
            "ui-popover-presence-should-render",
            format!(
                "`{rel_path}:{line}` 文件同时使用 `BasePopover::new` 与 `Presence::new` 时，`.open({arg})` 必须传入 `<presence>.should_render()`（或配对 `render_popover_exit_overlay`），避免关闭时 0ms 硬卸载跳变"
            ),
        );
    }
}

fn is_valid_exit_overlay_file(prod_code: &str, events: &[ScopeEvent<'_>]) -> bool {
    if !contains_fn_call(prod_code, "render_popover_exit_overlay") {
        return false;
    }
    let mut saw_presence = false;
    for ev in events {
        if let ScopeEventKind::LetBinding { name, rhs } = ev.kind
            && contains_ctor_call(rhs, "Presence::new")
        {
            saw_presence = true;
            if !contains_var_method_call(prod_code, name, "should_render") {
                return false;
            }
        }
    }
    saw_presence
}

// ---------------------------------------------------------------------------
// Shared builder-chain & scope-event helpers
// ---------------------------------------------------------------------------

struct MethodCall {
    dot_pos: usize,
    open_paren: usize,
    close_paren: usize,
}

struct ChainCall<'a> {
    dot_pos: usize,
    name: &'a str,
    open_paren: usize,
    close_paren: usize,
}

struct BuilderChain<'a> {
    start: usize,
    root_end: usize,
    calls: Vec<ChainCall<'a>>,
}

struct ScopeEvent<'a> {
    pos: usize,
    kind: ScopeEventKind<'a>,
}

enum ScopeEventKind<'a> {
    FnBoundary,
    LetBinding { name: &'a str, rhs: &'a str },
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn update_var_set<'a>(vars: &mut Vec<&'a str>, name: &'a str, active: bool) {
    if active {
        if !vars.contains(&name) {
            vars.push(name);
        }
    } else {
        vars.retain(|&v| v != name);
    }
}

fn find_all_method_calls(src: &str, method: &str) -> Vec<MethodCall> {
    let bytes = src.as_bytes();
    let mb = method.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b'.' && bytes.get(i + 1) != Some(&b'.') {
            let name_start = skip_ws(bytes, i + 1);
            if name_start + mb.len() <= len
                && &bytes[name_start..name_start + mb.len()] == mb
                && (name_start + mb.len() == len
                    || !is_ident_continue(bytes[name_start + mb.len()]))
            {
                let after = skip_ws(bytes, name_start + mb.len());
                if bytes.get(after) == Some(&b'(') {
                    let close = skip_balanced(bytes, after, b'(', b')');
                    out.push(MethodCall {
                        dot_pos: i,
                        open_paren: after,
                        close_paren: close,
                    });
                }
            }
        }
        i += 1;
    }

    out
}

fn contains_method_call(src: &str, method: &str) -> bool {
    !find_all_method_calls(src, method).is_empty()
}

fn contains_fn_call(src: &str, ident: &str) -> bool {
    let bytes = src.as_bytes();
    let ib = ident.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i + ib.len() <= len {
        if starts_with_keyword(bytes, i, ib)
            && bytes.get(skip_ws(bytes, i + ib.len())) == Some(&b'(')
        {
            return true;
        }
        i += 1;
    }
    false
}

fn contains_ctor_call(src: &str, ctor: &str) -> bool {
    let bytes = src.as_bytes();
    let cb = ctor.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i + cb.len() <= len {
        if &bytes[i..i + cb.len()] == cb
            && (i == 0 || !is_ident_continue(bytes[i - 1]))
            && bytes.get(skip_ws(bytes, i + cb.len())) == Some(&b'(')
        {
            return true;
        }
        i += 1;
    }
    false
}

fn contains_popover_new(src: &str) -> bool {
    contains_ctor_call(src, "BasePopover::new") || contains_ctor_call(src, "Popover::new")
}

fn contains_ident(src: &str, ident: &str) -> bool {
    let bytes = src.as_bytes();
    let ib = ident.as_bytes();
    let mut i = 0usize;
    while i + ib.len() <= bytes.len() {
        if starts_with_keyword(bytes, i, ib) {
            return true;
        }
        i += 1;
    }
    false
}

fn contains_var_method_call(src: &str, var: &str, method: &str) -> bool {
    let bytes = src.as_bytes();
    let vb = var.as_bytes();
    let mb = method.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i + vb.len() <= len {
        if starts_with_keyword(bytes, i, vb) {
            let dot = skip_ws(bytes, i + vb.len());
            if bytes.get(dot) == Some(&b'.') {
                let name_start = skip_ws(bytes, dot + 1);
                if name_start + mb.len() <= len
                    && &bytes[name_start..name_start + mb.len()] == mb
                    && (name_start + mb.len() == len
                        || !is_ident_continue(bytes[name_start + mb.len()]))
                    && bytes.get(skip_ws(bytes, name_start + mb.len())) == Some(&b'(')
                {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn find_chain_start(bytes: &[u8], anchor_dot: usize) -> usize {
    let mut depth = 0usize;
    let mut i = anchor_dot;

    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' | b']' | b'}' => depth += 1,
            b'(' | b'[' | b'{' => {
                if depth == 0 {
                    return i + 1;
                }
                depth -= 1;
            }
            b';' | b',' | b'|' if depth == 0 => return i + 1,
            b'=' if depth == 0 => {
                return if bytes.get(i + 1) == Some(&b'>') {
                    i + 2
                } else {
                    i + 1
                };
            }
            _ => {}
        }
    }

    0
}

fn parse_builder_chain(prod_code: &str, anchor_dot: usize) -> BuilderChain<'_> {
    let bytes = prod_code.as_bytes();
    let len = bytes.len();
    let start = skip_ws(bytes, find_chain_start(bytes, anchor_dot));
    let mut i = start;
    let mut depth = 0usize;
    let mut root_end = None;
    let mut calls = Vec::new();

    while i < len {
        let b = bytes[i];
        if b == b'(' || b == b'[' || b == b'{' {
            depth += 1;
            i += 1;
            continue;
        }
        if b == b')' || b == b']' || b == b'}' {
            if depth == 0 {
                break;
            }
            depth -= 1;
            i += 1;
            continue;
        }
        if depth == 0 && (b == b';' || b == b',') {
            break;
        }
        if depth == 0 && b == b'.' && bytes.get(i + 1) != Some(&b'.') {
            let name_start = skip_ws(bytes, i + 1);
            if name_start < len && is_ident_start(bytes[name_start]) {
                let mut name_end = name_start + 1;
                while name_end < len && is_ident_continue(bytes[name_end]) {
                    name_end += 1;
                }
                let mut after = skip_ws(bytes, name_end);
                if bytes[after..].starts_with(b"::<") {
                    after = skip_ws(bytes, skip_balanced(bytes, after + 2, b'<', b'>'));
                }
                if bytes.get(after) == Some(&b'(') {
                    let close_paren = skip_balanced(bytes, after, b'(', b')');
                    if root_end.is_none() {
                        root_end = Some(i);
                    }
                    calls.push(ChainCall {
                        dot_pos: i,
                        name: &prod_code[name_start..name_end],
                        open_paren: after,
                        close_paren,
                    });
                    i = close_paren;
                    continue;
                }
            }
        }
        i += 1;
    }

    BuilderChain {
        start,
        root_end: root_end.unwrap_or(i),
        calls,
    }
}

/// Find all positions of `.{target_method}(...)` on `chain` itself, including direct
/// depth-0 calls and fluent conditional modifier closures (`.when`, `.when_some`,
/// `.when_none`, `.map`) while ignoring nested `.child(...)` / `.children(...)` trees.
fn find_method_on_builder(prod_code: &str, chain: &BuilderChain<'_>, target: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    for call in &chain.calls {
        if call.name == target {
            hits.push(call.dot_pos);
        } else if FLUENT_MODIFIER_METHODS.contains(&call.name) {
            let arg_start = call.open_paren + 1;
            let arg_end = call.close_paren.saturating_sub(1);
            collect_method_ignoring_children(prod_code, arg_start, arg_end, target, &mut hits);
        }
    }
    hits
}

fn collect_method_ignoring_children(
    prod_code: &str,
    start: usize,
    end: usize,
    target: &str,
    hits: &mut Vec<usize>,
) {
    let bytes = prod_code.as_bytes();
    let tb = target.as_bytes();
    let limit = end.min(bytes.len());
    let mut i = start;

    while i < limit {
        if bytes[i] == b'.' && bytes.get(i + 1) != Some(&b'.') {
            let name_start = skip_ws(bytes, i + 1);
            if name_start < limit && is_ident_start(bytes[name_start]) {
                let mut name_end = name_start + 1;
                while name_end < limit && is_ident_continue(bytes[name_end]) {
                    name_end += 1;
                }
                let after = skip_ws(bytes, name_end);
                if after < limit && bytes[after] == b'(' {
                    let name = &bytes[name_start..name_end];
                    if name == b"child" || name == b"children" {
                        i = skip_balanced(bytes, after, b'(', b')').min(limit);
                        continue;
                    }
                    if name == tb {
                        hits.push(i);
                    }
                }
            }
        }
        i += 1;
    }
}

/// If `chain_start` sits inside a fluent modifier call (`.when(...)`, `.when_some(...)`,
/// `.when_none(...)`, `.map(...)`), return that enclosing modifier's `.` byte offset.
fn enclosing_fluent_modifier_dot(prod_code: &str, chain_start: usize) -> Option<usize> {
    let bytes = prod_code.as_bytes();
    let mut depth = 0usize;
    let mut i = chain_start;

    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' | b']' | b'}' => depth += 1,
            b'[' | b'{' => {
                depth = depth.saturating_sub(1);
            }
            b'(' => {
                if depth > 0 {
                    depth -= 1;
                } else {
                    let mut k = i;
                    while k > 0 && bytes[k - 1].is_ascii_whitespace() {
                        k -= 1;
                    }
                    let name_end = k;
                    while k > 0 && is_ident_continue(bytes[k - 1]) {
                        k -= 1;
                    }
                    let name = &prod_code[k..name_end];
                    if !FLUENT_MODIFIER_METHODS.contains(&name) {
                        return None;
                    }
                    while k > 0 && bytes[k - 1].is_ascii_whitespace() {
                        k -= 1;
                    }
                    if k > 0 && bytes[k - 1] == b'.' {
                        return Some(k - 1);
                    }
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

fn strip_leading_return(s: &str) -> &str {
    if let Some(rest) = s.strip_prefix("return")
        && rest.starts_with(|c: char| c.is_ascii_whitespace())
    {
        return rest.trim_start();
    }
    s
}

fn collect_fn_and_let_events(prod_code: &str) -> Vec<ScopeEvent<'_>> {
    let bytes = prod_code.as_bytes();
    let len = bytes.len();
    let mut events = Vec::new();
    let mut i = 0usize;

    while i < len {
        if starts_with_keyword(bytes, i, b"fn") {
            let after_fn = skip_ws(bytes, i + 2);
            if after_fn < len && is_ident_start(bytes[after_fn]) {
                events.push(ScopeEvent {
                    pos: i,
                    kind: ScopeEventKind::FnBoundary,
                });
                i = after_fn;
                continue;
            }
        }

        if starts_with_keyword(bytes, i, b"let") {
            let mut k = skip_ws(bytes, i + 3);
            if starts_with_keyword(bytes, k, b"mut") {
                k = skip_ws(bytes, k + 3);
            }
            if k < len && is_ident_start(bytes[k]) {
                let name_start = k;
                while k < len && is_ident_continue(bytes[k]) {
                    k += 1;
                }
                let name = &prod_code[name_start..k];
                k = skip_ws(bytes, k);

                // Skip optional `: Type` annotation at depth 0.
                if bytes.get(k) == Some(&b':') {
                    k += 1;
                    let mut depth = 0usize;
                    while k < len {
                        match bytes[k] {
                            b'(' | b'[' | b'{' | b'<' => depth += 1,
                            b')' | b']' | b'}' | b'>' => depth = depth.saturating_sub(1),
                            b'=' | b';' if depth == 0 => break,
                            _ => {}
                        }
                        k += 1;
                    }
                }

                if bytes.get(k) == Some(&b'=') && bytes.get(k + 1) != Some(&b'=') {
                    let rhs_start = k + 1;
                    let mut j = rhs_start;
                    let mut depth = 0usize;
                    while j < len {
                        match bytes[j] {
                            b'(' | b'[' | b'{' => depth += 1,
                            b')' | b']' | b'}' => {
                                if depth == 0 {
                                    break;
                                }
                                depth -= 1;
                            }
                            b';' if depth == 0 => break,
                            _ => {}
                        }
                        j += 1;
                    }
                    events.push(ScopeEvent {
                        pos: i,
                        kind: ScopeEventKind::LetBinding {
                            name,
                            rhs: &prod_code[rhs_start..j],
                        },
                    });
                    i = rhs_start;
                    continue;
                }
            }
        }

        i += 1;
    }

    events
}
