//! 插件 SVG 图标安全校验与读取（03-plugin-abi.md 的「插件包与清单」一节）。
//!
//! 约束：
//! - 相对路径禁止穿越（`..`）、绝对路径、盘符、反斜杠与符号链接；
//! - 文件大小 `<= 32 KiB`，必须是合法 UTF-8 且包含 `<svg` 根元素；
//! - 拒绝脚本标签、事件处理属性（`on*=`）、嵌入对象与外部链接（标准 `xmlns` 命名空间声明除外）。

use std::path::{Component, Path};

use crate::Manifest;

/// 插件 `icon.svg` 体积上限（32 KiB，03-plugin-abi.md 的「插件包与清单」一节）。
pub const MAX_PLUGIN_ICON_BYTES: usize = 32 * 1024;

/// 校验插件清单中的图标相对路径是否安全（禁止路径穿越、绝对路径与非 `.svg` 文件）。
pub fn is_safe_icon_rel_path(rel: &str) -> bool {
    let trimmed = rel.trim();
    if trimmed.is_empty()
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return false;
    }
    if !trimmed.to_ascii_lowercase().ends_with(".svg") {
        return false;
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return false;
    }
    let mut has_normal = false;
    for comp in path.components() {
        match comp {
            Component::Normal(seg) if !seg.is_empty() => has_normal = true,
            _ => return false,
        }
    }
    has_normal
}

/// 校验 SVG 图标文本是否满足大小、无脚本与无外链安全约束。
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
    // 1. 拒绝 CSS `url(...)` 中指向外部资源的引用（保留内部 `#id` 引用检查以外的外链协议）。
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
    // 2. 拒绝 `href=` / `xlink:href=` / `src=` 指向外部协议或协议相对地址。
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

/// 从插件目录安全读取并校验 `icon.svg`（或 `[ui].icon` 指定的安全相对路径）。
///
/// 文件不存在、为符号链接、体积超限或未通过安全校验时返回 `None`，不阻断插件加载。
pub fn read_plugin_icon_svg(dir: &Path, manifest: &Manifest) -> Option<String> {
    let rel = manifest
        .ui
        .as_ref()
        .map(|u| u.icon.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("icon.svg");
    read_icon_svg_at(dir, rel)
}

/// 从插件目录按安全相对路径读取并校验 SVG 图标。
pub fn read_icon_svg_at(dir: &Path, rel: &str) -> Option<String> {
    if !is_safe_icon_rel_path(rel) {
        return None;
    }
    // 逐级核验不经过符号链接，防止目录逃逸。
    let mut cur = dir.to_path_buf();
    let comps: Vec<_> = Path::new(rel.trim()).components().collect();
    for (idx, comp) in comps.iter().enumerate() {
        let Component::Normal(seg) = comp else {
            return None;
        };
        cur.push(seg);
        let meta = std::fs::symlink_metadata(&cur).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
        let is_last = idx + 1 == comps.len();
        if is_last {
            if !meta.is_file() || meta.len() > MAX_PLUGIN_ICON_BYTES as u64 {
                return None;
            }
        } else if !meta.is_dir() {
            return None;
        }
    }
    let text = std::fs::read_to_string(&cur).ok()?;
    validate_icon_svg(&text).ok()?;
    Some(text)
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

    #[test]
    fn validates_safe_relative_paths() {
        assert!(is_safe_icon_rel_path("icon.svg"));
        assert!(is_safe_icon_rel_path("assets/brand.svg"));
        assert!(!is_safe_icon_rel_path("../icon.svg"));
        assert!(!is_safe_icon_rel_path("/etc/passwd.svg"));
        assert!(!is_safe_icon_rel_path("icon.png"));
        assert!(!is_safe_icon_rel_path("a\\icon.svg"));
    }

    #[test]
    fn reads_valid_icon_from_plugin_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8"/></svg>"#;
        std::fs::write(dir.path().join("icon.svg"), svg).expect("write icon");
        assert_eq!(
            read_icon_svg_at(dir.path(), "icon.svg").as_deref(),
            Some(svg)
        );
        assert_eq!(read_icon_svg_at(dir.path(), "missing.svg"), None);
    }
}
