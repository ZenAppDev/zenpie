use std::path::{Component, Path};

use crate::Manifest;
pub use zenpie_x::icon::{MAX_PLUGIN_ICON_BYTES, validate_icon_svg};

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

pub fn read_plugin_icon_svg(dir: &Path, manifest: &Manifest) -> Option<String> {
    let rel = manifest
        .ui
        .as_ref()
        .map(|u| u.icon.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("icon.svg");
    read_icon_svg_at(dir, rel)
}

pub fn read_icon_svg_at(dir: &Path, rel: &str) -> Option<String> {
    if !is_safe_icon_rel_path(rel) {
        return None;
    }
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
