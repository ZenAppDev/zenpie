//! 纯 Rust 零外部依赖的 `SKILL.md` YAML frontmatter 解析器。
//!
//! 专用于提取并校验 Agent Skills 规范中的 `name` 与 `description` 字段，
//! 支持单/双引号标量、转义序列、行内与整行 `#` 注释、多行纯标量续行以及 `|` / `>` 块标量，
//! 同时安全跳过其他未知顶层元数据键。

use super::{bad, portable_part};
use crate::HostError;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Frontmatter {
    pub(super) name: String,
    pub(super) description: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Chomping {
    Clip,
    Strip,
    Keep,
}

fn split_yaml_key_value(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b':'
            && idx > 0
            && (idx + 1 == bytes.len() || matches!(bytes[idx + 1], b' ' | b'\t'))
        {
            let key = line[..idx].trim();
            if !key.is_empty() && !key.starts_with('#') {
                return Some((key, &line[idx + 1..]));
            }
            return None;
        }
    }
    None
}

fn strip_yaml_inline_comment(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'#' && (idx == 0 || matches!(bytes[idx - 1], b' ' | b'\t')) {
            return raw[..idx].trim_end_matches([' ', '\t']);
        }
    }
    raw.trim_end_matches([' ', '\t'])
}

fn parse_single_quoted_yaml(raw: &str) -> Result<String, &'static str> {
    let rest = raw
        .strip_prefix('\'')
        .ok_or("missing opening single quote")?;
    let mut chars = rest.char_indices();
    let mut out = String::new();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\'' {
            if rest[idx + 1..].starts_with('\'') {
                let _ = chars.next();
                out.push('\'');
            } else {
                let tail = rest[idx + 1..].trim_start_matches([' ', '\t']);
                if tail.is_empty() || tail.starts_with('#') {
                    return Ok(out);
                }
                return Err("unexpected trailing characters after single-quoted scalar");
            }
        } else {
            out.push(ch);
        }
    }
    Err("unclosed single-quoted scalar")
}

fn parse_double_quoted_yaml(raw: &str) -> Result<String, &'static str> {
    let rest = raw
        .strip_prefix('"')
        .ok_or("missing opening double quote")?;
    let mut chars = rest.char_indices();
    let mut out = String::new();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' => {
                let tail = rest[idx + 1..].trim_start_matches([' ', '\t']);
                if tail.is_empty() || tail.starts_with('#') {
                    return Ok(out);
                }
                return Err("unexpected trailing characters after double-quoted scalar");
            }
            '\\' => {
                let (_, esc) = chars.next().ok_or("unterminated escape sequence")?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '0' => out.push('\0'),
                    ' ' => out.push(' '),
                    'u' => {
                        let mut hex = String::with_capacity(4);
                        for _ in 0..4 {
                            let (_, h) = chars.next().ok_or("incomplete unicode escape")?;
                            hex.push(h);
                        }
                        let code =
                            u32::from_str_radix(&hex, 16).map_err(|_| "invalid unicode escape")?;
                        out.push(char::from_u32(code).ok_or("invalid unicode scalar")?);
                    }
                    _ => return Err("unsupported escape sequence"),
                }
            }
            other => out.push(other),
        }
    }
    Err("unclosed double-quoted scalar")
}

fn parse_block_scalar(
    lines: &[&str],
    idx: &mut usize,
    header: &str,
) -> Result<String, &'static str> {
    let folded = header.starts_with('>');
    let rest_header = strip_yaml_inline_comment(&header[1..]);
    let mut chomping = Chomping::Clip;
    let mut explicit_indent: Option<usize> = None;
    for ch in rest_header.chars() {
        match ch {
            '-' if chomping == Chomping::Clip => chomping = Chomping::Strip,
            '+' if chomping == Chomping::Clip => chomping = Chomping::Keep,
            '1'..='9' if explicit_indent.is_none() => {
                explicit_indent = Some((ch as u8 - b'0') as usize);
            }
            ' ' | '\t' => {}
            _ => return Err("invalid block scalar header"),
        }
    }

    *idx += 1;
    let mut block_indent = explicit_indent.unwrap_or(0);
    let mut raw_lines: Vec<&str> = Vec::new();
    while *idx < lines.len() {
        let line = lines[*idx];
        if line.starts_with('\t') && block_indent == 0 {
            return Err("invalid tab indentation in block scalar");
        }
        let spaces = line.bytes().take_while(|&b| b == b' ').count();
        if spaces == line.len() {
            raw_lines.push("");
            *idx += 1;
            continue;
        }
        if spaces == 0 {
            break;
        }
        if block_indent == 0 {
            block_indent = spaces;
        }
        if spaces < block_indent {
            break;
        }
        raw_lines.push(&line[block_indent..]);
        *idx += 1;
    }

    let mut trailing_empty = 0usize;
    while raw_lines.last() == Some(&"") {
        raw_lines.pop();
        trailing_empty += 1;
    }
    if raw_lines.is_empty() {
        return Ok(match chomping {
            Chomping::Keep => "\n".repeat(trailing_empty),
            Chomping::Clip | Chomping::Strip => String::new(),
        });
    }

    let mut out = if !folded {
        raw_lines.join("\n")
    } else {
        let mut folded_out = String::new();
        let mut empty_run = 0usize;
        let mut prev_more = false;
        let mut has_prev = false;
        for seg in raw_lines {
            if seg.is_empty() {
                empty_run += 1;
                continue;
            }
            let curr_more = seg.starts_with([' ', '\t']);
            if has_prev {
                if empty_run > 0 {
                    if prev_more || curr_more {
                        folded_out.push('\n');
                    }
                    for _ in 0..empty_run {
                        folded_out.push('\n');
                    }
                } else if prev_more || curr_more {
                    folded_out.push('\n');
                } else {
                    folded_out.push(' ');
                }
            } else if empty_run > 0 {
                for _ in 0..empty_run {
                    folded_out.push('\n');
                }
            }
            folded_out.push_str(seg);
            empty_run = 0;
            prev_more = curr_more;
            has_prev = true;
        }
        folded_out
    };

    match chomping {
        Chomping::Strip => {}
        Chomping::Clip => out.push('\n'),
        Chomping::Keep => {
            out.push('\n');
            for _ in 0..trailing_empty {
                out.push('\n');
            }
        }
    }
    Ok(out)
}

fn parse_yaml_scalar(
    lines: &[&str],
    idx: &mut usize,
    val_head: &str,
) -> Result<String, &'static str> {
    if val_head.starts_with('|') || val_head.starts_with('>') {
        return parse_block_scalar(lines, idx, val_head);
    }
    if val_head.starts_with('\'') {
        *idx += 1;
        return parse_single_quoted_yaml(val_head);
    }
    if val_head.starts_with('"') {
        *idx += 1;
        return parse_double_quoted_yaml(val_head);
    }
    let first = strip_yaml_inline_comment(val_head);
    *idx += 1;
    let mut parts: Vec<&str> = Vec::new();
    if !first.is_empty() {
        parts.push(first);
    }
    while *idx < lines.len() {
        let next = lines[*idx];
        let trimmed = next.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            *idx += 1;
            continue;
        }
        if next.starts_with('\t') {
            return Err("invalid tab indentation");
        }
        let spaces = next.bytes().take_while(|&b| b == b' ').count();
        if spaces == 0 {
            break;
        }
        if parts.is_empty() && trimmed.starts_with('\'') {
            *idx += 1;
            return parse_single_quoted_yaml(trimmed);
        }
        if parts.is_empty() && trimmed.starts_with('"') {
            *idx += 1;
            return parse_double_quoted_yaml(trimmed);
        }
        let clean = strip_yaml_inline_comment(trimmed);
        if !clean.is_empty() {
            parts.push(clean);
        }
        *idx += 1;
    }
    Ok(parts.join(" "))
}

fn parse_frontmatter_fields(yaml: &str) -> Result<(Option<String>, Option<String>), &'static str> {
    let lines: Vec<&str> = yaml.lines().collect();
    let mut idx = 0usize;
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;

    while idx < lines.len() {
        let line = lines[idx];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            idx += 1;
            continue;
        }
        if line.starts_with([' ', '\t', '-']) {
            return Err("unexpected top-level structure");
        }
        let (key, after_colon) = split_yaml_key_value(line).ok_or("invalid YAML mapping entry")?;
        let val_head = after_colon.trim_start_matches([' ', '\t']);
        match key {
            "name" => {
                if name.is_some() {
                    return Err("duplicate name");
                }
                name = Some(parse_yaml_scalar(&lines, &mut idx, val_head)?);
            }
            "description" => {
                if description.is_some() {
                    return Err("duplicate description");
                }
                description = Some(parse_yaml_scalar(&lines, &mut idx, val_head)?);
            }
            _ => {
                idx += 1;
                while idx < lines.len() {
                    let sub = lines[idx];
                    let sub_trim = sub.trim();
                    if sub_trim.is_empty()
                        || sub_trim.starts_with('#')
                        || sub.starts_with(' ')
                        || sub == "-"
                        || sub.starts_with("- ")
                    {
                        idx += 1;
                    } else {
                        break;
                    }
                }
            }
        }
    }

    Ok((name, description))
}

fn parse_frontmatter_yaml(yaml: &str) -> Result<Frontmatter, &'static str> {
    let (name, description) = parse_frontmatter_fields(yaml)?;
    Ok(Frontmatter {
        name: name.ok_or("missing name")?,
        description: description.ok_or("missing description")?,
    })
}

/// 宽松解析得到的外部 `SKILL.md` frontmatter 字段。
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LenientFrontmatter {
    pub(crate) name: Option<String>,
    pub(crate) description: Option<String>,
}

/// 宽松解析外部本地 `SKILL.md` 的 YAML frontmatter（供外部技能发现与纳管使用）。
///
/// - 若文档不以 `---` 开头，返回 `Ok(None)`（允许纯 Markdown 本地技能回退到目录名）；
/// - 若以 `---` 开头但未闭合或 YAML 语法损坏，返回 `Err`；
/// - 合法 frontmatter 中 `name` 与 `description` 均可选。
pub(crate) fn parse_frontmatter_lenient(
    text: &str,
) -> Result<Option<LenientFrontmatter>, HostError> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Ok(None);
    }
    let mut yaml = String::new();
    for line in lines {
        if line.trim_end() == "---" {
            let (name, description) = parse_frontmatter_fields(&yaml)
                .map_err(|e| bad(format!("SKILL.md frontmatter 解析失败：{e}")))?;
            let clean_name = name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            let clean_desc = description
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            return Ok(Some(LenientFrontmatter {
                name: clean_name,
                description: clean_desc,
            }));
        }
        if yaml.len() + line.len() >= 32 * 1024 {
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    Err(bad("SKILL.md frontmatter 过长或缺少结束标记"))
}

pub(super) fn frontmatter(text: &str) -> Result<Frontmatter, HostError> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next() != Some("---") {
        return Err(bad("SKILL.md 缺少 YAML frontmatter"));
    }
    let mut yaml = String::new();
    for line in lines {
        if line == "---" {
            let data = parse_frontmatter_yaml(&yaml)
                .map_err(|_| bad("SKILL.md frontmatter 的 name 或 description 无效"))?;
            if data.name.len() <= 64
                && portable_part(&data.name)
                && data
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !data.name.starts_with('-')
                && !data.name.ends_with('-')
                && !data.name.contains("--")
                && !data.description.trim().is_empty()
                && data.description.chars().count() <= 1024
            {
                return Ok(data);
            }
            return Err(bad(
                "技能名须符合 Agent Skills 规范，且说明不能为空或超过 1024 字符",
            ));
        }
        if yaml.len() + line.len() >= 32 * 1024 {
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    Err(bad("SKILL.md frontmatter 过长或缺少结束标记"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_frontmatter_handles_quotes_comments_blocks_and_extra_keys() {
        let quoted = concat!(
            "\u{feff}---\n",
            "# Skill frontmatter comment\n",
            "name: 'rust-audit' # inline comment\n",
            "license: MIT\n",
            "allowed-tools:\n",
            "- Read\n",
            "- Grep\n",
            "metadata:\n",
            "  author: zenpie\n",
            "description: \"Clean #1: \\\"zero-C\\\" & \\u0041BI checks\"\n",
            "---\n# Body\n",
        );
        let fm = frontmatter(quoted).expect("quoted frontmatter");
        assert_eq!(fm.name, "rust-audit");
        assert_eq!(fm.description, "Clean #1: \"zero-C\" & ABI checks");

        let literal_block = concat!(
            "---\n",
            "name: \"skill-1\"\n",
            "description: |- # strip trailing newline\n",
            "  Line one: keep # literal\n",
            "  \n",
            "  Line two\n",
            "version: '1.0''s'\n",
            "---\n",
        );
        let fm_lit = frontmatter(literal_block).expect("literal block");
        assert_eq!(fm_lit.name, "skill-1");
        assert_eq!(fm_lit.description, "Line one: keep # literal\n\nLine two");

        let folded_block = concat!(
            "---\n",
            "name: folded-skill\n",
            "description: >\n",
            "  First sentence\n",
            "  continues here.\n",
            "\n",
            "  Second paragraph.\n",
            "---\n",
        );
        let fm_fold = frontmatter(folded_block).expect("folded block");
        assert_eq!(
            fm_fold.description,
            "First sentence continues here.\nSecond paragraph.\n"
        );

        let plain_multi = concat!(
            "---\n",
            "name: plain-skill # trailing comment\n",
            "description: Inspect http://example.com # url with colon\n",
            "  and summarize findings\n",
            "---\n",
        );
        let fm_plain = frontmatter(plain_multi).expect("plain multiline");
        assert_eq!(fm_plain.name, "plain-skill");
        assert_eq!(
            fm_plain.description,
            "Inspect http://example.com and summarize findings"
        );

        for invalid in [
            "# no frontmatter\n",
            "---\nname: unclosed\ndescription: ok\n",
            "---\nname: only-name\n---\n",
            "---\nname: empty-block\ndescription: |\nversion: 1\n---\n",
            "---\nname: dup\nname: dup\ndescription: ok\n---\n",
            "---\nname: 'unclosed\ndescription: ok\n---\n",
            "---\nname: \"unclosed\ndescription: ok\n---\n",
            "---\nname: Bad_Upper\ndescription: ok\n---\n",
            "---\nname: ok\ndescription: \"   \"\n---\n",
        ] {
            assert!(
                frontmatter(invalid).is_err(),
                "expected error for: {invalid:?}"
            );
        }
    }
}
