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
        "<style",
        "</style",
        "@import",
        "<foreignobject",
        "<iframe",
        "<object",
        "<embed",
        "<use",
        "<image",
        "<feimage",
        "<animate",
        "<set",
        "xlink:href",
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
    use super::validate_icon_svg;

    #[test]
    fn allows_plain_and_gradient_brand_svgs() {
        let plain = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M0 0h24v24H0z"/></svg>"##;
        let gradient = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><defs><linearGradient id="g"><stop offset="0%" stop-color="#E2167E"/></linearGradient></defs><circle cx="12" cy="12" r="10" fill="url(#g)"/></svg>"##;
        assert!(validate_icon_svg(plain).is_ok());
        assert!(validate_icon_svg(gradient).is_ok());
    }

    #[test]
    fn rejects_active_style_use_image_animation_and_xlink_payloads() {
        for bad in [
            r##"<svg><script>alert(1)</script></svg>"##,
            r##"<svg><style>@import url(https://evil.example/x.css);</style></svg>"##,
            r##"<svg><style>.a{fill:red}</style><rect class="a"/></svg>"##,
            r##"<svg><use href="#x"/></svg>"##,
            r##"<svg><image href="https://evil.example/a.png"/></svg>"##,
            r##"<svg><feImage href="https://evil.example/a.png"/></svg>"##,
            r##"<svg><animate attributeName="href" to="javascript:alert(1)"/></svg>"##,
            r##"<svg><set attributeName="onmouseover" to="alert(1)"/></svg>"##,
            r##"<svg><a xlink:href="javascript:alert(1)"><rect/></a></svg>"##,
            r##"<svg onload="alert(1)"><rect/></svg>"##,
        ] {
            assert!(
                validate_icon_svg(bad).is_err(),
                "expected validate_icon_svg to reject: {bad}"
            );
        }
    }
}
