use std::fmt;

use zenpie_x::json::Value;

#[derive(Debug)]
pub enum JsoncEditError {
    Parse(String),
    EmptyPath,
    ExpectedObject(String),
    DuplicateKey(String),
}

impl fmt::Display for JsoncEditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(msg) => write!(f, "无法解析 JSONC 配置：{msg}"),
            Self::EmptyPath => f.write_str("配置键路径为空"),
            Self::ExpectedObject(name) => write!(f, "预期 {name} 为对象"),
            Self::DuplicateKey(key) => write!(f, "配置中存在重复键 {key}"),
        }
    }
}

impl std::error::Error for JsoncEditError {}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

struct PropSpan {
    key: String,
    start: usize,
    value_start: usize,
    value_end: usize,
    end: usize,
    is_object: bool,
}

struct ObjSpan {
    open_brace: usize,
    close_brace: usize,
    props: Vec<PropSpan>,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_trivia(&mut self) -> Result<(), JsoncEditError> {
        let len = self.bytes.len();
        while self.pos < len {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                b'/' if self.pos + 1 < len && self.bytes[self.pos + 1] == b'/' => {
                    self.pos += 2;
                    while self.pos < len && self.bytes[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                }
                b'/' if self.pos + 1 < len && self.bytes[self.pos + 1] == b'*' => {
                    self.pos += 2;
                    let mut closed = false;
                    while self.pos + 1 < len {
                        if self.bytes[self.pos] == b'*' && self.bytes[self.pos + 1] == b'/' {
                            self.pos += 2;
                            closed = true;
                            break;
                        }
                        self.pos += 1;
                    }
                    if !closed {
                        return Err(JsoncEditError::Parse("unterminated block comment".into()));
                    }
                }
                _ => break,
            }
        }
        Ok(())
    }

    fn parse_string_span(&mut self) -> Result<(usize, usize, String), JsoncEditError> {
        let start = self.pos;
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(JsoncEditError::Parse("expected string".into()));
        }
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'\\' {
                self.pos = (self.pos + 2).min(self.bytes.len());
            } else if b == b'"' {
                self.pos += 1;
                let raw = &self.src[start..self.pos];
                let decoded: String = zenpie_x::json::from_str(raw)
                    .map_err(|e| JsoncEditError::Parse(e.to_string()))?;
                return Ok((start, self.pos, decoded));
            } else {
                self.pos += 1;
            }
        }
        Err(JsoncEditError::Parse("unterminated string".into()))
    }

    fn parse_value(&mut self) -> Result<(usize, usize, bool), JsoncEditError> {
        self.skip_trivia()?;
        let start = self.pos;
        let Some(&b) = self.bytes.get(self.pos) else {
            return Err(JsoncEditError::Parse("unexpected end of input".into()));
        };
        let is_object = b == b'{';
        match b {
            b'"' => {
                let _ = self.parse_string_span()?;
            }
            b'{' => {
                let _ = self.parse_object()?;
            }
            b'[' => {
                self.pos += 1;
                loop {
                    self.skip_trivia()?;
                    if self.bytes.get(self.pos) == Some(&b']') {
                        self.pos += 1;
                        break;
                    }
                    let _ = self.parse_value()?;
                    self.skip_trivia()?;
                    match self.bytes.get(self.pos) {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            break;
                        }
                        _ => return Err(JsoncEditError::Parse("expected ',' or ']'".into())),
                    }
                }
            }
            b't' => self.expect_lit(b"true")?,
            b'f' => self.expect_lit(b"false")?,
            b'n' => self.expect_lit(b"null")?,
            b'-' | b'0'..=b'9' => {
                let num_start = self.pos;
                while self.pos < self.bytes.len()
                    && matches!(
                        self.bytes[self.pos],
                        b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
                    )
                {
                    self.pos += 1;
                }
                let raw = &self.src[num_start..self.pos];
                zenpie_x::json::from_str::<zenpie_x::json::Number>(raw)
                    .map_err(|e| JsoncEditError::Parse(e.to_string()))?;
            }
            _ => return Err(JsoncEditError::Parse(format!("unexpected byte at {start}"))),
        }
        Ok((start, self.pos, is_object))
    }

    fn expect_lit(&mut self, lit: &[u8]) -> Result<(), JsoncEditError> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(JsoncEditError::Parse("invalid literal".into()))
        }
    }

    fn parse_object(&mut self) -> Result<ObjSpan, JsoncEditError> {
        self.skip_trivia()?;
        let open_brace = self.pos;
        if self.bytes.get(self.pos) != Some(&b'{') {
            return Err(JsoncEditError::Parse("expected '{'".into()));
        }
        self.pos += 1;
        let mut props = Vec::new();
        loop {
            self.skip_trivia()?;
            if self.bytes.get(self.pos) == Some(&b'}') {
                let close_brace = self.pos;
                self.pos += 1;
                return Ok(ObjSpan {
                    open_brace,
                    close_brace,
                    props,
                });
            }
            let (prop_start, _, key) = self.parse_string_span()?;
            self.skip_trivia()?;
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(JsoncEditError::Parse("expected ':'".into()));
            }
            self.pos += 1;
            let (value_start, value_end, is_object) = self.parse_value()?;
            let mut prop_end = value_end;
            self.skip_trivia()?;
            if self.bytes.get(self.pos) == Some(&b',') {
                self.pos += 1;
                prop_end = self.pos;
            }
            props.push(PropSpan {
                key,
                start: prop_start,
                value_start,
                value_end,
                end: prop_end,
                is_object,
            });
            if self.bytes.get(self.pos - 1) != Some(&b',') {
                self.skip_trivia()?;
                if self.bytes.get(self.pos) == Some(&b'}') {
                    let close_brace = self.pos;
                    self.pos += 1;
                    return Ok(ObjSpan {
                        open_brace,
                        close_brace,
                        props,
                    });
                }
                return Err(JsoncEditError::Parse("expected ',' or '}'".into()));
            }
        }
    }
}

fn find_unique_prop<'a>(
    obj: &'a ObjSpan,
    key: &str,
) -> Result<Option<&'a PropSpan>, JsoncEditError> {
    let mut seen = false;
    let mut found = None;
    for p in &obj.props {
        if p.key == key {
            if seen {
                return Err(JsoncEditError::DuplicateKey(key.to_string()));
            }
            seen = true;
            found = Some(p);
        }
    }
    Ok(found)
}

fn detect_eol(src: &str) -> &'static str {
    if src.contains("\r\n") { "\r\n" } else { "\n" }
}

fn indent_of_pos(src: &str, pos: usize) -> String {
    let line_start = src[..pos].rfind('\n').map_or(0, |i| i + 1);
    src[line_start..pos]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

fn format_nested(keys: &[String], value: &Value) -> Value {
    let mut cur = value.clone();
    for k in keys.iter().rev() {
        let mut map = zenpie_x::json::Map::new();
        map.insert(k.clone(), cur);
        cur = Value::Object(map);
    }
    cur
}

fn format_value_indented(value: &Value, base_indent: &str, eol: &str) -> String {
    let raw = zenpie_x::json::to_string_pretty(value).unwrap_or_else(|_| "null".into());
    if base_indent.is_empty() && eol == "\n" {
        return raw;
    }
    raw.split('\n')
        .enumerate()
        .map(|(idx, line)| {
            if idx == 0 {
                line.to_string()
            } else {
                format!("{base_indent}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join(eol)
}

fn insert_prop(src: &str, obj: &ObjSpan, key: &str, value: &Value) -> String {
    let eol = detect_eol(src);
    let key_json = zenpie_x::json::to_string(key).unwrap_or_else(|_| "\"\"".into());
    let close_indent = indent_of_pos(src, obj.close_brace);
    let item_indent = obj
        .props
        .last()
        .map(|p| indent_of_pos(src, p.start))
        .unwrap_or_else(|| format!("{close_indent}  "));
    let val_str = format_value_indented(value, &item_indent, eol);
    let mut out = String::with_capacity(src.len() + val_str.len() + key_json.len() + 16);
    if let Some(last) = obj.props.last() {
        let has_comma = src[last.value_end..last.end].contains(',');
        if has_comma {
            out.push_str(&src[..obj.close_brace]);
        } else {
            out.push_str(&src[..last.value_end]);
            out.push(',');
            out.push_str(&src[last.value_end..obj.close_brace]);
        }
        let line_slice = &src[obj.open_brace..obj.close_brace];
        if line_slice.contains('\n') {
            let trimmed = out.trim_end_matches([' ', '\t']);
            let prefix_len = trimmed.len();
            if !trimmed.ends_with('\n') {
                out.truncate(prefix_len);
                out.push_str(eol);
            } else {
                out.truncate(prefix_len);
            }
            out.push_str(&item_indent);
            out.push_str(&key_json);
            out.push_str(": ");
            out.push_str(&val_str);
            out.push_str(eol);
            out.push_str(&close_indent);
        } else {
            out.push(' ');
            out.push_str(&key_json);
            out.push_str(": ");
            out.push_str(&val_str);
            out.push(' ');
        }
        out.push_str(&src[obj.close_brace..]);
    } else {
        let inner = &src[obj.open_brace + 1..obj.close_brace];
        out.push_str(&src[..obj.open_brace + 1]);
        if inner.contains('\n') {
            let inner_trimmed = inner.trim_end_matches([' ', '\t']);
            let has_comment = inner.contains("//") || inner.contains("/*");
            if has_comment {
                out.push_str(inner_trimmed);
                if !inner_trimmed.ends_with('\n') {
                    out.push_str(eol);
                }
            } else {
                out.push_str(eol);
            }
            out.push_str(&item_indent);
            out.push_str(&key_json);
            out.push_str(": ");
            out.push_str(&val_str);
            out.push_str(eol);
            out.push_str(&close_indent);
        } else if inner.contains("/*") {
            out.push_str(inner);
            out.push(' ');
            out.push_str(&key_json);
            out.push_str(": ");
            out.push_str(&val_str);
            out.push(' ');
        } else {
            out.push(' ');
            out.push_str(&key_json);
            out.push_str(": ");
            out.push_str(&val_str);
            out.push(' ');
        }
        out.push_str(&src[obj.close_brace..]);
    }
    out
}

fn remove_prop(src: &str, obj: &ObjSpan, idx: usize) -> String {
    let prop = &obj.props[idx];
    let mut start = prop.start;
    let mut end = prop.end;
    let line_start = src[..start].rfind('\n').map_or(0, |i| i + 1);
    let only_ws_before = src[line_start..start]
        .bytes()
        .all(|b| b == b' ' || b == b'\t');
    let line_end_rel = src[end..].find('\n');
    let only_ws_after = line_end_rel
        .map(|off| &src[end..end + off])
        .is_some_and(|s| s.bytes().all(|b| b == b' ' || b == b'\t' || b == b'\r'));
    if only_ws_before && only_ws_after {
        start = line_start;
        end = end + line_end_rel.unwrap_or(0) + usize::from(line_end_rel.is_some());
    }
    let mut out = String::with_capacity(src.len());
    out.push_str(&src[..start]);
    out.push_str(&src[end..]);
    if idx + 1 == obj.props.len()
        && idx > 0
        && let Some(prev) = obj.props.get(idx - 1)
        && !src[prop.value_end..prop.end].contains(',')
        && prev.end > prev.value_end
        && out.as_bytes().get(prev.end - 1) == Some(&b',')
    {
        out.remove(prev.end - 1);
    }
    out
}

pub fn edit_jsonc(
    text: &str,
    keys: &[String],
    replacement: Option<&Value>,
) -> Result<String, JsoncEditError> {
    if keys.is_empty() {
        return Err(JsoncEditError::EmptyPath);
    }
    let has_bom = text.starts_with('\u{feff}');
    let content = text.strip_prefix('\u{feff}').unwrap_or(text);

    let mut parser = Parser::new(content);
    parser.skip_trivia()?;
    if parser.pos == content.len() {
        let Some(value) = replacement else {
            return Ok(text.to_string());
        };
        let nested = format_nested(keys, value);
        let mut rendered = format_value_indented(&nested, "", detect_eol(content));
        if has_bom {
            rendered.insert(0, '\u{feff}');
        }
        return Ok(rendered);
    }

    let root = parser.parse_object().map_err(|_| {
        let mut p2 = Parser::new(content);
        if p2.parse_value().is_ok() {
            JsoncEditError::ExpectedObject("根节点".into())
        } else {
            JsoncEditError::Parse("invalid JSONC object".into())
        }
    })?;
    parser.skip_trivia()?;
    if parser.pos != content.len() {
        return Err(JsoncEditError::Parse("trailing content".into()));
    }

    let (leaf_key, parents) = keys.split_last().ok_or(JsoncEditError::EmptyPath)?;
    let mut current_obj = root;
    for (depth, parent) in parents.iter().enumerate() {
        let maybe_prop = find_unique_prop(&current_obj, parent)?;
        match maybe_prop {
            None => {
                let Some(value) = replacement else {
                    return Ok(text.to_string());
                };
                let nested = format_nested(&keys[depth + 1..], value);
                let mut rendered = insert_prop(content, &current_obj, parent, &nested);
                if has_bom {
                    rendered.insert(0, '\u{feff}');
                }
                return Ok(rendered);
            }
            Some(prop) if !prop.is_object => {
                return Err(JsoncEditError::ExpectedObject(parent.clone()));
            }
            Some(prop) => {
                let mut sub = Parser::new(content);
                sub.pos = prop.value_start;
                current_obj = sub.parse_object()?;
            }
        }
    }

    let leaf = find_unique_prop(&current_obj, leaf_key)?;
    let mut rendered = match (leaf, replacement) {
        (None, None) => return Ok(text.to_string()),
        (Some(_), None) => {
            let idx = current_obj
                .props
                .iter()
                .position(|p| p.key == *leaf_key)
                .unwrap_or(0);
            let rest = remove_prop(content, &current_obj, idx);
            if !parents.is_empty() && current_obj.props.len() == 1 {
                let mut sub = Parser::new(&rest);
                sub.pos = current_obj.open_brace;
                let left = sub.parse_object()?;
                if rest[left.open_brace + 1..left.close_brace]
                    .trim()
                    .is_empty()
                {
                    let rest = edit_jsonc(&rest, parents, None)?;
                    return Ok(if has_bom {
                        format!("\u{feff}{rest}")
                    } else {
                        rest
                    });
                }
            }
            rest
        }
        (Some(prop), Some(value)) => {
            let base_indent = indent_of_pos(content, prop.start);
            let val_str = format_value_indented(value, &base_indent, detect_eol(content));
            let mut out = String::with_capacity(content.len() + val_str.len());
            out.push_str(&content[..prop.value_start]);
            out.push_str(&val_str);
            out.push_str(&content[prop.value_end..]);
            out
        }
        (None, Some(value)) => insert_prop(content, &current_obj, leaf_key, value),
    };
    if has_bom {
        rendered.insert(0, '\u{feff}');
    }
    Ok(rendered)
}
