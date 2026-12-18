pub const MAX_PLUGIN_ICON_BYTES: usize = 32 * 1024;

pub fn validate_icon_svg(svg: &str) -> Result<(), &'static str> {
    let trimmed = svg.trim();
    if trimmed.is_empty() {
        return Err("SVG 内容为空");
    }
    if svg.len() > MAX_PLUGIN_ICON_BYTES {
        return Err("SVG 超过 32 KiB 上限");
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.contains("<svg") {
        return Err("缺少 <svg 根元素");
    }
    for forbidden in [
        "<script",
        "</script",
        "<foreignobject",
        "<iframe",
        "<object",
        "<embed",
        "<!doctype",
        "<!entity",
        "javascript:",
        "vbscript:",
        "data:",
    ] {
        if lower.contains(forbidden) {
            return Err("SVG 含有被禁止的脚本或嵌入内容");
        }
    }
    if contains_inline_event_handler(&lower) {
        return Err("SVG 含有内联事件处理器");
    }
    if contains_external_reference(&lower) {
        return Err("SVG 含有外部链接引用");
    }
    Ok(())
}

fn contains_inline_event_handler(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i + 4 < len {
        if bytes[i].is_ascii_whitespace()
            && bytes[i + 1] == b'o'
            && bytes[i + 2] == b'n'
            && bytes[i + 3].is_ascii_alphabetic()
        {
            let mut j = i + 3;
            while j < len && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < len && bytes[j] == b'=' {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn contains_external_reference(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let len = bytes.len();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("url(") {
        let start = pos + rel + 4;
        let rest = lower[start..].trim_start();
        let unquoted = rest
            .strip_prefix('"')
            .or_else(|| rest.strip_prefix('\''))
            .unwrap_or(rest)
            .trim_start();
        if has_external_scheme(unquoted) {
            return true;
        }
        pos = start;
    }
    for needle in ["href", "src"] {
        let mut search = 0;
        while let Some(rel) = lower[search..].find(needle) {
            let idx = search + rel;
            let before_ok =
                idx == 0 || bytes[idx - 1].is_ascii_whitespace() || bytes[idx - 1] == b':';
            let mut after = idx + needle.len();
            if before_ok {
                while after < len && bytes[after].is_ascii_whitespace() {
                    after += 1;
                }
                if after < len && bytes[after] == b'=' {
                    let val = lower[after + 1..].trim_start();
                    let unquoted = val
                        .strip_prefix('"')
                        .or_else(|| val.strip_prefix('\''))
                        .unwrap_or(val)
                        .trim_start();
                    if has_external_scheme(unquoted) {
                        return true;
                    }
                }
            }
            search = idx + needle.len();
        }
    }
    false
}

fn has_external_scheme(value: &str) -> bool {
    value.starts_with("http://")
        || value.starts_with("https://")
        || value.starts_with("//")
        || value.starts_with("file:")
        || value.starts_with("ftp:")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_clean_current_color_svg() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M12 2L2 22h20z"/></svg>"#;
        assert!(validate_icon_svg(svg).is_ok());
    }

    #[test]
    fn rejects_script_event_handler_and_external_links() {
        let script = r#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
        assert!(validate_icon_svg(script).is_err());

        let event =
            r#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"><path d="M0 0"/></svg>"#;
        assert!(validate_icon_svg(event).is_err());

        let href = r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="https://evil.example/a.png"/></svg>"#;
        assert!(validate_icon_svg(href).is_err());

        let xlink = r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="http://evil.example/a.png"/></svg>"#;
        assert!(validate_icon_svg(xlink).is_err());

        let data_uri = r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="data:image/png;base64,AA=="/></svg>"#;
        assert!(validate_icon_svg(data_uri).is_err());

        let oversized = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><!-- {} --></svg>"#,
            "a".repeat(MAX_PLUGIN_ICON_BYTES + 1)
        );
        assert!(validate_icon_svg(&oversized).is_err());
    }
}
