//! 插件市场未安装条目的 `icon.svg` 本地磁盘缓存与后台同源异步补齐（ADR-0013）。
//!
//! 约束：
//! - `load_cached_catalog_icons` 纯本地只读，严禁发起任何外网请求；
//! - 远端拉取仅由显式目录同步后的后台任务触发，遵循用户 `network.toml` 代理配置、
//!   6 路并发上限、单文件 `<= 32 KiB` 流式截断及无脚本/无外链安全校验；
//! - 缓存按 `(source_id, plugin_id)` 落盘并记录 `version`，插件发布新版本换图标时自动刷新。

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;
use zenpie_api::SourceInfo;
use zenpie_x::dirs::Dirs;
use zenpie_x::ota::{HttpClient, http_client_with_network_config};
use zenpie_x::proxy::{NetworkConfig, load_network_config};

use super::CatalogPluginRow;

/// 单个插件 `icon.svg` 体积硬上限（32 KiB，与 `03-plugin-abi.md` §6.1 对齐）。
pub const MAX_PLUGIN_ICON_BYTES: usize = 32 * 1024;
const ICON_FETCH_TIMEOUT: Duration = Duration::from_secs(6);
const ICON_FETCH_CONCURRENCY: usize = 6;

/// 校验 SVG 图标源码是否满足大小、无脚本与无外链安全约束。
pub fn validate_plugin_icon_svg(svg: &str) -> bool {
    let trimmed = svg.trim();
    if trimmed.is_empty() || svg.len() > MAX_PLUGIN_ICON_BYTES {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.contains("<svg") {
        return false;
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
            return false;
        }
    }
    !contains_inline_event_handler(&lower) && !contains_external_reference(&lower)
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

fn is_safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_safe_repo_rel_path(rel: &str) -> bool {
    let trimmed = rel.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return false;
    }
    let mut has_normal = false;
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) if !seg.is_empty() => has_normal = true,
            _ => return false,
        }
    }
    has_normal
}

/// 根据订阅源 `index_url` 与索引条目 `path` 推导同源 `icon.svg` 下载地址。
pub(crate) fn catalog_icon_url(index_url: &str, entry_path: &str) -> Option<String> {
    let url = index_url.trim();
    let allowed_scheme = url.starts_with("https://")
        || url.starts_with("http://127.0.0.1")
        || url.starts_with("http://localhost");
    if !allowed_scheme || !is_safe_repo_rel_path(entry_path) {
        return None;
    }
    let without_query = url.split(['?', '#']).next()?;
    let (base, _) = without_query.rsplit_once('/')?;
    if base.len() <= "https://".len() {
        return None;
    }
    let clean_path = entry_path.trim().trim_matches('/');
    Some(format!("{base}/{clean_path}/icon.svg"))
}

fn icon_cache_paths(
    cache_dir: &Path,
    source_id: &str,
    plugin_id: &str,
) -> Option<(PathBuf, PathBuf)> {
    if !is_safe_segment(source_id) || !is_safe_segment(plugin_id) {
        return None;
    }
    let dir = cache_dir.join("plugin-icons").join(source_id);
    Some((
        dir.join(format!("{plugin_id}.svg")),
        dir.join(format!("{plugin_id}.ver")),
    ))
}

fn cache_stamp(item: &CatalogPluginRow) -> String {
    format!("{}:{}", item.entry.version, item.entry.sha256)
}

/// 纯本地只读：从 `<cache_dir>/plugin-icons/` 加载所有已缓存且通过安全校验的市场插件图标。
pub(crate) fn load_cached_catalog_icons(
    cache_dir: &Path,
    catalog: &[CatalogPluginRow],
) -> BTreeMap<String, String> {
    let mut icons = BTreeMap::new();
    for item in catalog {
        if icons.contains_key(&item.entry.id) {
            continue;
        }
        let Some((svg_path, _)) = icon_cache_paths(cache_dir, &item.source_id, &item.entry.id)
        else {
            continue;
        };
        if let Ok(meta) = std::fs::symlink_metadata(&svg_path)
            && !meta.file_type().is_symlink()
            && meta.is_file()
            && meta.len() <= MAX_PLUGIN_ICON_BYTES as u64
            && let Ok(text) = std::fs::read_to_string(&svg_path)
            && validate_plugin_icon_svg(&text)
        {
            icons.insert(item.entry.id.clone(), text);
        }
    }
    icons
}

fn build_icon_http_client(data_dir: &Path) -> Option<HttpClient> {
    let dirs = if data_dir.file_name().and_then(|n| n.to_str()) == Some("data")
        && let Some(root) = data_dir.parent()
    {
        Dirs::under(root)
    } else {
        Dirs::under(data_dir)
    };
    let net_cfg = load_network_config(&dirs).unwrap_or_else(|_| NetworkConfig::default());
    http_client_with_network_config(&[], &net_cfg)
        .or_else(|_| http_client_with_network_config(&[], &NetworkConfig::default()))
        .ok()
}

async fn fetch_svg_text(client: &HttpClient, url: &str) -> Option<String> {
    let mut resp = client
        .get(url)
        .timeout(ICON_FETCH_TIMEOUT)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    if let Some(len) = resp.content_length()
        && len > MAX_PLUGIN_ICON_BYTES as u64
    {
        return None;
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if buf.len().saturating_add(chunk.len()) > MAX_PLUGIN_ICON_BYTES {
            return None;
        }
        buf.extend_from_slice(&chunk);
    }
    let text = String::from_utf8(buf).ok()?;
    validate_plugin_icon_svg(&text).then_some(text)
}

/// 后台异步拉取缺失或版本已更新的市场插件 `icon.svg`，写入本地缓存并返回最新图标表。
///
/// 若没有任何新增或变更，返回 `None`，避免触发多余 UI 重绘。
pub(crate) async fn sync_missing_catalog_icons(
    cache_dir: &Path,
    data_dir: &Path,
    catalog: &[CatalogPluginRow],
    sources: &[SourceInfo],
) -> Option<BTreeMap<String, String>> {
    let source_urls: BTreeMap<&str, &str> = sources
        .iter()
        .filter(|s| s.enabled)
        .map(|s| (s.id.as_str(), s.index_url.as_str()))
        .collect();

    let mut tasks = Vec::new();
    for item in catalog {
        let Some(&index_url) = source_urls.get(item.source_id.as_str()) else {
            continue;
        };
        let Some((svg_path, ver_path)) =
            icon_cache_paths(cache_dir, &item.source_id, &item.entry.id)
        else {
            continue;
        };
        let expected_stamp = cache_stamp(item);
        let cached_stamp = std::fs::read_to_string(&ver_path).ok();
        let has_valid_svg = svg_path.is_file()
            && std::fs::read_to_string(&svg_path)
                .ok()
                .is_some_and(|s| validate_plugin_icon_svg(&s));
        if has_valid_svg && cached_stamp.as_deref() == Some(expected_stamp.as_str()) {
            continue;
        }
        let Some(url) = catalog_icon_url(index_url, &item.entry.path) else {
            continue;
        };
        tasks.push((
            item.entry.id.clone(),
            url,
            svg_path,
            ver_path,
            expected_stamp,
        ));
    }

    if tasks.is_empty() {
        return None;
    }

    let client = Arc::new(build_icon_http_client(data_dir)?);
    let sem = Arc::new(Semaphore::new(ICON_FETCH_CONCURRENCY));
    let mut handles = Vec::with_capacity(tasks.len());
    for (id, url, svg_path, ver_path, stamp) in tasks {
        let client = Arc::clone(&client);
        let sem = Arc::clone(&sem);
        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire().await.ok()?;
            let svg = fetch_svg_text(&client, &url).await?;
            let _ = zenpie_x::atomic_write(&svg_path, svg.as_bytes());
            let _ = zenpie_x::atomic_write(&ver_path, stamp.as_bytes());
            Some((id, svg))
        }));
    }

    let mut changed = false;
    let mut icons = load_cached_catalog_icons(cache_dir, catalog);
    for handle in handles {
        if let Ok(Some((id, svg))) = handle.await {
            if icons.get(&id).map(String::as_str) != Some(svg.as_str()) {
                changed = true;
            }
            icons.insert(id, svg);
        }
    }
    changed.then_some(icons)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_same_origin_icon_url() {
        assert_eq!(
            catalog_icon_url(
                "https://raw.githubusercontent.com/ZenAppDev/zenpie-plugins/main/registry.json",
                "providers/deepseek"
            )
            .as_deref(),
            Some(
                "https://raw.githubusercontent.com/ZenAppDev/zenpie-plugins/main/providers/deepseek/icon.svg"
            )
        );
        assert_eq!(
            catalog_icon_url(
                "https://raw.githubusercontent.com/ZenAppDev/zenpie-plugins/main/registry.json",
                "../evil"
            ),
            None
        );
        assert_eq!(
            catalog_icon_url("http://evil.example/registry.json", "core/mcp-hub"),
            None
        );
    }

    #[test]
    fn validates_svg_safety() {
        assert!(validate_plugin_icon_svg(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M0 0h24v24H0z"/></svg>"#
        ));
        assert!(!validate_plugin_icon_svg(
            r#"<svg><script>alert(1)</script></svg>"#
        ));
        assert!(!validate_plugin_icon_svg(
            r#"<svg onload="x()"><path d="M0 0"/></svg>"#
        ));
    }
}
