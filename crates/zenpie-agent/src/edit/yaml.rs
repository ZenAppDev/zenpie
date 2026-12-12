//! 纯 Rust 零外部依赖的 YAML 块映射保格式编辑器。
//!
//! 专用于 Agent 本地配置文件（如 Oh My Pi 的 `~/.omp/agent/models.yml` 与 `config.yml`）：
//! - 保留未改动行的注释、缩进、键顺序、UTF-8 BOM、LF/CRLF 与尾换行；
//! - 兼容 JSON 形态的 YAML（YAML 1.2 超集）、文档分隔符 `---`/`...`、流式映射 `{...}` 与块级序列/标量；
//! - 严禁重复键、Tab 缩进、多文档流与非映射父节点类型冲突；
//! - 删除嵌套映射的最后一个子键时写回 `{}`，避免生成 `null` 破坏严格 Schema（如 `providers: {}`）。

mod format;
mod parse;

use serde_json::Value;
use thiserror::Error;

use self::format::{
    build_nested_value, format_comment_suffix, format_inline_value, format_yaml_key,
    is_inline_yaml_value, render_entry, render_entry_with_prefix, render_object_entries,
};
use self::parse::{
    check_no_tab_indent, flow_bracket_balance, is_blank_or_comment, is_block_scalar_header,
    is_sequence_item, parse_flow_mapping, parse_mapping_line, strip_inline_comment,
};
use super::edit_jsonc;

/// YAML 保格式编辑错误。
#[derive(Debug, Error)]
pub enum YamlEditError {
    #[error("无法解析 YAML 文档：{0}")]
    Parse(String),
    #[error("配置键路径为空")]
    EmptyPath,
    #[error("已有键 {0} 与计划期望的映射类型冲突")]
    Conflict(String),
    #[error("配置中存在重复键 {0}")]
    DuplicateKey(String),
}

/// 一个块映射条目在 `lines` 中的范围 `[start, end)`。
struct EntrySpan {
    key: String,
    start: usize,
    end: usize,
}

/// 当前递归遍历所在映射块的范围与缩进上下文。
struct MapScope {
    start: usize,
    end: usize,
    parent_line: Option<usize>,
    indent: usize,
    indent_step: usize,
}

/// 在内存中设置或删除一个 YAML 键。路径的每一段都是字面键名。
/// `None` 表示删除；缺失的父映射只在写入新值时创建。
pub fn edit_yaml(
    text: &str,
    keys: &[String],
    replacement: Option<&Value>,
) -> Result<String, YamlEditError> {
    if keys.is_empty() {
        return Err(YamlEditError::EmptyPath);
    }

    let has_bom = text.starts_with('\u{feff}');
    let without_bom = text.strip_prefix('\u{feff}').unwrap_or(text);
    let crlf = without_bom
        .split_once('\n')
        .is_some_and(|(line, _)| line.ends_with('\r'));
    let had_trailing_newline = without_bom.ends_with('\n');
    let normalized = without_bom.replace("\r\n", "\n");

    // YAML 1.2 是 JSON 的超集：若文档根本身为 JSON 对象，直接复用 JSONC CST 编辑以保原格式。
    if is_json_object_root(&normalized) {
        return edit_jsonc(text, keys, replacement)
            .map_err(|err| YamlEditError::Parse(err.to_string()));
    }

    let mut lines: Vec<String> = if normalized.is_empty() {
        Vec::new()
    } else {
        normalized.lines().map(ToString::to_string).collect()
    };

    let (doc_start, mut doc_end) = locate_single_document(&lines)?;
    // 兼容含 `#` 注释的根级空流式映射（如 `# header\n{}\n`）
    let mut non_comment = (doc_start..doc_end).filter(|&i| !is_blank_or_comment(&lines[i]));
    if let (Some(only_idx), None) = (non_comment.next(), non_comment.next()) {
        let stripped = strip_inline_comment(&lines[only_idx]).trim();
        if stripped.starts_with('{')
            && stripped.ends_with('}')
            && stripped[1..stripped.len() - 1].trim().is_empty()
        {
            if replacement.is_none() {
                return Ok(text.to_string());
            }
            lines.remove(only_idx);
            doc_end -= 1;
        }
    }
    let indent_step = detect_indent_step(&lines[doc_start..doc_end]);
    let root = MapScope {
        start: doc_start,
        end: doc_end,
        parent_line: None,
        indent: 0,
        indent_step,
    };

    let changed = edit_mapping_range(&mut lines, &root, keys, replacement)?;
    if !changed {
        return Ok(text.to_string());
    }

    let mut rendered = lines.join("\n");
    if !lines.is_empty() && (had_trailing_newline || normalized.is_empty()) {
        rendered.push('\n');
    }
    if crlf {
        rendered = rendered.replace('\n', "\r\n");
    }
    if has_bom {
        rendered.insert(0, '\u{feff}');
    }
    Ok(rendered)
}

fn is_json_object_root(normalized: &str) -> bool {
    let trimmed = normalized.trim();
    trimmed.starts_with('{')
        && trimmed.ends_with('}')
        && serde_json::from_str::<Value>(trimmed).is_ok()
}

/// 定位单文档的起止行 `[start, end)`，跳过开头的 `---` 与结尾的 `...`，拒绝多文档流。
fn locate_single_document(lines: &[String]) -> Result<(usize, usize), YamlEditError> {
    let mut start = 0;
    let mut saw_doc_start = false;

    for (idx, line) in lines.iter().enumerate() {
        if is_blank_or_comment(line) {
            continue;
        }
        check_no_tab_indent(line, idx)?;
        if is_doc_start_marker(line) {
            if saw_doc_start {
                return Err(YamlEditError::Parse("不支持多文档 YAML 流".into()));
            }
            saw_doc_start = true;
            start = idx + 1;
            continue;
        }
        break;
    }

    let mut end = lines.len();
    for (idx, line) in lines.iter().enumerate().skip(start) {
        if is_blank_or_comment(line) {
            continue;
        }
        check_no_tab_indent(line, idx)?;
        if is_doc_start_marker(line) {
            return Err(YamlEditError::Parse("不支持多文档 YAML 流".into()));
        }
        if is_doc_end_marker(line) {
            end = idx;
            for tail in lines.iter().skip(idx + 1) {
                if !is_blank_or_comment(tail) {
                    return Err(YamlEditError::Parse(
                        "文档结束符 `...` 后存在多余内容".into(),
                    ));
                }
            }
            break;
        }
    }

    Ok((start, end))
}

fn is_doc_start_marker(line: &str) -> bool {
    strip_inline_comment(line).trim_end() == "---"
}

fn is_doc_end_marker(line: &str) -> bool {
    strip_inline_comment(line).trim_end() == "..."
}

fn detect_indent_step(lines: &[String]) -> usize {
    let mut prev_indent = 0usize;
    for line in lines {
        if is_blank_or_comment(line) {
            continue;
        }
        let spaces = line.bytes().take_while(|&b| b == b' ').count();
        if spaces > prev_indent {
            let diff = spaces - prev_indent;
            if (2..=4).contains(&diff) {
                return diff;
            }
        }
        prev_indent = spaces;
    }
    2
}

/// 在给定映射作用域内编辑指定键路径；返回 `Ok(true)` 表示 `lines` 发生了修改。
fn edit_mapping_range(
    lines: &mut Vec<String>,
    scope: &MapScope,
    keys: &[String],
    replacement: Option<&Value>,
) -> Result<bool, YamlEditError> {
    let (target_key, rest_keys) = keys.split_first().ok_or(YamlEditError::EmptyPath)?;
    let entries = scan_block_mapping(lines, scope.start, scope.end, scope.indent)?;

    let mut matched: Option<usize> = None;
    for (idx, entry) in entries.iter().enumerate() {
        if entry.key == *target_key {
            if matched.is_some() {
                return Err(YamlEditError::DuplicateKey(target_key.clone()));
            }
            matched = Some(idx);
        }
    }

    if rest_keys.is_empty() {
        return apply_leaf_edit(lines, scope, &entries, matched, target_key, replacement);
    }

    // 中间父键：缺失时按需创建嵌套映射
    let Some(entry_idx) = matched else {
        if replacement.is_none() {
            return Ok(false);
        }
        let nested = build_nested_value(rest_keys, replacement);
        let new_lines = render_entry(target_key, &nested, scope.indent, scope.indent_step);
        let insert_at = insertion_point(lines, scope.start, scope.end, &entries);
        lines.splice(insert_at..insert_at, new_lines);
        return Ok(true);
    };

    let entry = &entries[entry_idx];
    let parsed = parse_mapping_line(&lines[entry.start], entry.start)?;
    let inline = parsed.inline_value;

    // 情况 1：父键使用单行流式映射（如 `providers: {}` 或 `modelRoles: { smol: fast }`）
    if inline.starts_with('{') {
        return edit_flow_parent(lines, entry, scope, rest_keys, replacement);
    }

    // 情况 2：父键有非空行内值（标量 / 流式数组 / 块标量），除显式 null/~ 外均为类型冲突
    if !inline.is_empty() {
        if inline == "null" || inline == "~" {
            if replacement.is_none() {
                return Ok(false);
            }
            let header = format!(
                "{}{}",
                parsed.key_prefix,
                format_comment_suffix(parsed.trailing_comment)
            );
            let child_indent = scope.indent + scope.indent_step;
            let nested = build_nested_value(rest_keys, replacement);
            let mut block = Vec::new();
            block.push(header);
            block.extend(render_object_entries(
                nested.as_object(),
                child_indent,
                scope.indent_step,
            ));
            lines.splice(entry.start..entry.end, block);
            return Ok(true);
        }
        return Err(YamlEditError::Conflict(target_key.clone()));
    }

    // 情况 3：父键行内为空，检查其后续子块
    let child_start = entry.start + 1;
    let child_end = entry.end;
    let Some((first_idx, first_indent)) = first_content_line(lines, child_start, child_end)? else {
        if replacement.is_none() {
            return Ok(false);
        }
        let child_indent = scope.indent + scope.indent_step;
        let nested = build_nested_value(rest_keys, replacement);
        let new_lines = render_object_entries(nested.as_object(), child_indent, scope.indent_step);
        lines.splice(child_end..child_end, new_lines);
        return Ok(true);
    };

    if first_indent <= scope.indent || is_sequence_item(lines[first_idx].trim_start()) {
        return Err(YamlEditError::Conflict(target_key.clone()));
    }

    let child_scope = MapScope {
        start: child_start,
        end: child_end,
        parent_line: Some(entry.start),
        indent: first_indent,
        indent_step: scope.indent_step,
    };
    edit_mapping_range(lines, &child_scope, rest_keys, replacement)
}

fn edit_flow_parent(
    lines: &mut Vec<String>,
    entry: &EntrySpan,
    scope: &MapScope,
    rest_keys: &[String],
    replacement: Option<&Value>,
) -> Result<bool, YamlEditError> {
    let (header, flow_entries) = {
        let parsed = parse_mapping_line(&lines[entry.start], entry.start)?;
        let mut combined = parsed.inline_value.to_string();
        for extra in lines.iter().take(entry.end).skip(entry.start + 1) {
            let clean = strip_inline_comment(extra).trim();
            if !clean.is_empty() {
                combined.push(' ');
                combined.push_str(clean);
            }
        }
        if !combined.ends_with('}') {
            return Err(YamlEditError::Parse(format!(
                "第 {} 行流式映射未闭合",
                entry.start + 1
            )));
        }
        let header = format!(
            "{}{}",
            parsed.key_prefix,
            format_comment_suffix(parsed.trailing_comment)
        );
        let flow_entries = parse_flow_mapping(&combined, entry.start)?;
        (header, flow_entries)
    };
    let child_indent = scope.indent + scope.indent_step;

    if flow_entries.is_empty() {
        if replacement.is_none() {
            return Ok(false);
        }
        let nested = build_nested_value(rest_keys, replacement);
        let mut block = Vec::with_capacity(4);
        block.push(header);
        block.extend(render_object_entries(
            nested.as_object(),
            child_indent,
            scope.indent_step,
        ));
        lines.splice(entry.start..entry.end, block);
        return Ok(true);
    }

    if replacement.is_none() && !flow_entries.iter().any(|(k, _)| k == &rest_keys[0]) {
        return Ok(false);
    }
    let mut expanded = Vec::with_capacity(flow_entries.len() + 1);
    expanded.push(header);
    for (k, raw_v) in flow_entries {
        expanded.push(format!(
            "{}{}: {}",
            " ".repeat(child_indent),
            format_yaml_key(&k),
            raw_v.trim()
        ));
    }
    let new_end = entry.start + expanded.len();
    lines.splice(entry.start..entry.end, expanded);
    let child_scope = MapScope {
        start: entry.start + 1,
        end: new_end,
        parent_line: Some(entry.start),
        indent: child_indent,
        indent_step: scope.indent_step,
    };
    edit_mapping_range(lines, &child_scope, rest_keys, replacement)
}

fn apply_leaf_edit(
    lines: &mut Vec<String>,
    scope: &MapScope,
    entries: &[EntrySpan],
    matched: Option<usize>,
    target_key: &str,
    replacement: Option<&Value>,
) -> Result<bool, YamlEditError> {
    match (matched, replacement) {
        (None, None) => Ok(false),
        (None, Some(value)) => {
            let new_lines = render_entry(target_key, value, scope.indent, scope.indent_step);
            let insert_at = insertion_point(lines, scope.start, scope.end, entries);
            lines.splice(insert_at..insert_at, new_lines);
            Ok(true)
        }
        (Some(idx), None) => {
            let entry = &entries[idx];
            lines.splice(entry.start..entry.end, std::iter::empty::<String>());
            // 若删空了某个嵌套父映射，把父键写为 `parent: {}` 以保持 Schema 合法（避免变成 null）。
            if entries.len() == 1
                && let Some(parent_idx) = scope.parent_line
            {
                let parsed = parse_mapping_line(&lines[parent_idx], parent_idx)?;
                lines[parent_idx] = format!(
                    "{} {{}}{}",
                    parsed.key_prefix,
                    format_comment_suffix(parsed.trailing_comment)
                );
            }
            Ok(true)
        }
        (Some(idx), Some(value)) => {
            let entry = &entries[idx];
            let parsed = parse_mapping_line(&lines[entry.start], entry.start)?;
            let new_lines = if entry.end == entry.start + 1 && is_inline_yaml_value(value) {
                let ws = if parsed.after_colon_ws.is_empty() {
                    " "
                } else {
                    parsed.after_colon_ws
                };
                vec![format!(
                    "{}{}{}{}",
                    parsed.key_prefix,
                    ws,
                    format_inline_value(value),
                    format_comment_suffix(parsed.trailing_comment)
                )]
            } else {
                let mut rendered = render_entry_with_prefix(
                    parsed.key_prefix,
                    parsed.trailing_comment,
                    value,
                    scope.indent,
                    scope.indent_step,
                );
                if rendered.is_empty() {
                    rendered.push(format!("{} {{}}", parsed.key_prefix));
                }
                rendered
            };

            if lines[entry.start..entry.end] == new_lines[..] {
                return Ok(false);
            }
            lines.splice(entry.start..entry.end, new_lines);
            Ok(true)
        }
    }
}

/// 扫描 `[range_start, range_end)` 内位于 `map_indent` 的全部块映射条目及其行区间。
fn scan_block_mapping(
    lines: &[String],
    range_start: usize,
    range_end: usize,
    map_indent: usize,
) -> Result<Vec<EntrySpan>, YamlEditError> {
    let mut entries = Vec::new();
    let mut i = range_start;

    while i < range_end {
        if is_blank_or_comment(&lines[i]) {
            i += 1;
            continue;
        }
        let indent = check_no_tab_indent(&lines[i], i)?;
        if indent < map_indent {
            return Err(YamlEditError::Parse(format!(
                "第 {} 行缩进小于当前映射层级 {}",
                i + 1,
                map_indent
            )));
        }
        if indent > map_indent {
            return Err(YamlEditError::Parse(format!(
                "第 {} 行出现意外缩进（期望 {} 空格，实际 {} 空格）",
                i + 1,
                map_indent,
                indent
            )));
        }

        let trimmed = &lines[i][indent..];
        if is_sequence_item(trimmed) || trimmed.starts_with('[') {
            return Err(YamlEditError::Conflict("根节点或父映射实为序列".into()));
        }

        let parsed = parse_mapping_line(&lines[i], i)?;
        let entry_end = find_entry_end(lines, i, range_end, map_indent, parsed.inline_value)?;
        entries.push(EntrySpan {
            key: parsed.key,
            start: i,
            end: entry_end,
        });
        i = entry_end;
    }

    Ok(entries)
}

/// 计算起始于 `start` 的单个映射条目的结束行（不包含属于后续兄弟条目的尾随空行/同级注释）。
fn find_entry_end(
    lines: &[String],
    start: usize,
    range_end: usize,
    map_indent: usize,
    inline_value: &str,
) -> Result<usize, YamlEditError> {
    let mut j = start + 1;
    let is_block_scalar = is_block_scalar_header(inline_value);
    let allow_same_indent_seq = inline_value.is_empty();
    let mut saw_same_indent_seq = false;
    let mut flow_balance = if !is_block_scalar {
        flow_bracket_balance(inline_value)
    } else {
        0
    };

    while j < range_end {
        let line = &lines[j];
        if line.trim().is_empty() {
            j += 1;
            continue;
        }
        let indent = check_no_tab_indent(line, j)?;
        let trimmed = &line[indent..];

        if flow_balance > 0 {
            flow_balance = (flow_balance + flow_bracket_balance(trimmed)).max(0);
            j += 1;
            continue;
        }
        if is_block_scalar {
            if indent > map_indent {
                j += 1;
                continue;
            }
            break;
        }
        if indent > map_indent {
            j += 1;
            continue;
        }
        if indent == map_indent && allow_same_indent_seq && is_sequence_item(trimmed) {
            saw_same_indent_seq = true;
            j += 1;
            continue;
        }
        if indent == map_indent && trimmed.starts_with('#') && !saw_same_indent_seq {
            break;
        }
        break;
    }

    // 剥离尾部不属于本条目的空行和 `<= map_indent` 注释行
    let mut end = j;
    while end > start + 1 {
        let prev = &lines[end - 1];
        if prev.trim().is_empty() {
            end -= 1;
            continue;
        }
        let indent = prev.bytes().take_while(|&b| b == b' ').count();
        if indent <= map_indent && prev[indent..].starts_with('#') {
            end -= 1;
            continue;
        }
        break;
    }

    Ok(end)
}

fn first_content_line(
    lines: &[String],
    start: usize,
    end: usize,
) -> Result<Option<(usize, usize)>, YamlEditError> {
    for (idx, line) in lines.iter().enumerate().take(end).skip(start) {
        if is_blank_or_comment(line) {
            continue;
        }
        let indent = check_no_tab_indent(line, idx)?;
        return Ok(Some((idx, indent)));
    }
    Ok(None)
}

fn insertion_point(
    lines: &[String],
    range_start: usize,
    range_end: usize,
    entries: &[EntrySpan],
) -> usize {
    if let Some(last) = entries.last() {
        return last.end;
    }
    let mut pos = range_end;
    while pos > range_start && lines[pos - 1].trim().is_empty() {
        pos -= 1;
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn updates_scalar_preserving_comments_bom_and_crlf() {
        let source = "\u{feff}# OMP 全局配置\r\nmodelRoles:\r\n  smol: openai/gpt-4o-mini\r\n  default: openai/gpt-5  # 保留注释\r\ntheme: dark";
        let keys = ["modelRoles".into(), "default".into()];
        let edited = edit_yaml(source, &keys, Some(&json!("zenpie/claude-sonnet"))).expect("edit");
        assert_eq!(
            edited,
            source.replace("openai/gpt-5", "zenpie/claude-sonnet")
        );
        // 幂等
        assert_eq!(
            edit_yaml(&edited, &keys, Some(&json!("zenpie/claude-sonnet"))).expect("repeat"),
            edited
        );
    }

    #[test]
    fn creates_nested_models_yml_and_preserves_siblings() {
        let source = "# 自定义供应商\nproviders:\n  existing:\n    baseUrl: https://api.example.com/v1\n    api: openai-completions\n    auth: none\n";
        let provider = json!({
            "baseUrl": "http://127.0.0.1:3625/v1",
            "api": "openai-completions",
            "apiKey": "zpk_secret",
            "auth": "apiKey",
            "compat": {
                "supportsReasoningEffort": true,
            },
            "models": [
                {
                    "id": "claude-sonnet-4",
                    "name": "Claude Sonnet 4 (Anthropic)",
                    "reasoning": true,
                    "thinking": {
                        "mode": "effort",
                        "efforts": ["low", "medium", "high"],
                    },
                    "input": ["text", "image"],
                    "contextWindow": 200_000,
                    "maxTokens": 16_384,
                }
            ],
        });
        let keys = ["providers".into(), "zenpie".into()];
        let edited = edit_yaml(source, &keys, Some(&provider)).expect("insert zenpie");
        assert!(
            edited.starts_with(source),
            "原有供应商与注释原样保留：\n{edited}"
        );
        assert!(edited.contains("  zenpie:\n"));
        assert!(edited.contains("    baseUrl: http://127.0.0.1:3625/v1\n"));
        assert!(edited.contains("      - id: claude-sonnet-4\n"));
        assert!(edited.contains("        contextWindow: 200000\n"));

        // 幂等再写
        assert_eq!(
            edit_yaml(&edited, &keys, Some(&provider)).expect("idempotent"),
            edited
        );

        // 删除 zenpie 后完整恢复原文件
        let removed = edit_yaml(&edited, &keys, None).expect("remove zenpie");
        assert_eq!(removed, source);
    }

    #[test]
    fn deleting_last_child_keeps_parent_as_empty_mapping_and_re_inserts() {
        let keys = ["providers".into(), "zenpie".into()];
        let val = json!({"baseUrl": "http://127.0.0.1:3625/v1", "api": "openai-completions", "auth": "none"});
        let created = edit_yaml("", &keys, Some(&val)).expect("create");
        assert!(created.starts_with("providers:\n  zenpie:\n"));

        let removed = edit_yaml(&created, &keys, None).expect("remove");
        assert_eq!(removed, "providers: {}\n");

        // 从 `providers: {}` 再次写入也能正常升级回块映射
        let recreated = edit_yaml(&removed, &keys, Some(&val)).expect("recreate");
        assert_eq!(recreated, created);
    }

    #[test]
    fn handles_flow_mapping_parents_and_document_markers() {
        let source = "---\n# header\nmodelRoles: { smol: openai/gpt-4o-mini }\n...\n";
        let keys = ["modelRoles".into(), "default".into()];
        let edited = edit_yaml(source, &keys, Some(&json!("zenpie/gpt-5"))).expect("edit");
        assert!(
            edited.starts_with(
                "---\n# header\nmodelRoles:\n  smol: openai/gpt-4o-mini\n  default: zenpie/gpt-5\n...\n"
            ),
            "{edited:?}"
        );

        let deleted = edit_yaml(&edited, &keys, None).expect("delete");
        assert!(deleted.contains("smol: openai/gpt-4o-mini"));
        assert!(!deleted.contains("zenpie/gpt-5"));
        assert!(deleted.ends_with("...\n"));
    }

    #[test]
    fn detects_conflicts_duplicates_and_quotes_unsafe_scalars() {
        let keys = ["modelRoles".into(), "default".into()];
        assert!(matches!(
            edit_yaml("modelRoles: true\n", &keys, Some(&json!("zenpie/a"))),
            Err(YamlEditError::Conflict(_))
        ));
        assert!(matches!(
            edit_yaml(
                "modelRoles:\n  - a\n  - b\n",
                &keys,
                Some(&json!("zenpie/a"))
            ),
            Err(YamlEditError::Conflict(_))
        ));
        assert!(matches!(
            edit_yaml(
                "modelRoles:\n  default: a\n  default: b\n",
                &keys,
                Some(&json!("zenpie/c"))
            ),
            Err(YamlEditError::DuplicateKey(_))
        ));
        assert_eq!(
            edit_yaml("# untouched\n", &keys, None).expect("absent delete"),
            "# untouched\n"
        );

        let tricky =
            edit_yaml("", &["apiKey".into()], Some(&json!("!cmd: # special true"))).expect("quote");
        assert_eq!(tricky, "apiKey: \"!cmd: # special true\"\n");
    }

    #[test]
    fn edits_json_formatted_yaml_cleanly() {
        let json_yaml = "{\n  \"modelRoles\": {\n    \"smol\": \"openai/gpt-4o-mini\"\n  }\n}\n";
        let keys = ["modelRoles".into(), "default".into()];
        let edited = edit_yaml(json_yaml, &keys, Some(&json!("zenpie/gpt-5"))).expect("json yaml");
        assert!(edited.contains("\"smol\": \"openai/gpt-4o-mini\""));
        assert!(edited.contains("\"default\": \"zenpie/gpt-5\""));

        // 含 YAML 注释的根级 `{}`、跨行流式父映射与 `...` 字面量转义
        let commented_empty = "# header\n{}\n";
        let from_empty =
            edit_yaml(commented_empty, &keys, Some(&json!("..."))).expect("commented empty");
        assert_eq!(from_empty, "# header\nmodelRoles:\n  default: \"...\"\n");

        let multiline_flow = "modelRoles: {\n  smol: openai/gpt-4o-mini\n}\n";
        let expanded =
            edit_yaml(multiline_flow, &keys, Some(&json!("zenpie/gpt-5"))).expect("multiline flow");
        assert_eq!(
            expanded,
            "modelRoles:\n  smol: openai/gpt-4o-mini\n  default: zenpie/gpt-5\n"
        );
    }
}
