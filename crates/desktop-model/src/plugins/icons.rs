use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;
use zenpie_api::SourceInfo;
use zenpie_x::dirs::Dirs;
use zenpie_x::icon::{MAX_PLUGIN_ICON_BYTES, validate_icon_svg};
use zenpie_x::ota::{HttpClient, http_client_with_network_config};
use zenpie_x::proxy::{NetworkConfig, load_network_config};

use super::CatalogPluginRow;

const ICON_FETCH_TIMEOUT: Duration = Duration::from_secs(6);
const ICON_FETCH_CONCURRENCY: usize = 6;

fn is_safe_seg(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn is_safe_repo_rel_path(rel: &str) -> bool {
    let t = rel.trim();
    if t.is_empty()
        || t.starts_with('/')
        || t.contains(['\\', ':', '?', '#'])
        || t.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return false;
    }
    let mut has_normal = false;
    for comp in Path::new(t).components() {
        match comp {
            Component::Normal(s) if !s.is_empty() => has_normal = true,
            _ => return false,
        }
    }
    has_normal
}

pub fn catalog_icon_url(
    index_url: &str,
    entry_icon: Option<&str>,
    entry_path: &str,
) -> Option<String> {
    let url = index_url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let (base, _) = url.split(['?', '#']).next()?.rsplit_once('/')?;
    if base.len() <= "http://".len() {
        return None;
    }
    if let Some(icon) = entry_icon.map(str::trim).filter(|s| !s.is_empty())
        && is_safe_repo_rel_path(icon)
    {
        return Some(format!("{base}/{}", icon.trim_matches('/')));
    }
    is_safe_repo_rel_path(entry_path)
        .then(|| format!("{base}/{}/icon.svg", entry_path.trim().trim_matches('/')))
}

fn icon_cache_paths(
    cache_dir: &Path,
    source_id: &str,
    plugin_id: &str,
) -> Option<(PathBuf, PathBuf)> {
    if !is_safe_seg(source_id) || !is_safe_seg(plugin_id) {
        return None;
    }
    let dir = cache_dir.join("plugin-icons").join(source_id);
    Some((
        dir.join(format!("{plugin_id}.svg")),
        dir.join(format!("{plugin_id}.ver")),
    ))
}

fn read_valid_svg(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_PLUGIN_ICON_BYTES as u64
    {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    validate_icon_svg(&text).is_ok().then_some(text)
}

pub fn load_cached_catalog_icons(
    cache_dir: &Path,
    catalog: &[CatalogPluginRow],
) -> BTreeMap<String, String> {
    let mut icons = BTreeMap::new();
    for item in catalog {
        if !icons.contains_key(&item.entry.id)
            && let Some((svg_path, _)) =
                icon_cache_paths(cache_dir, &item.source_id, &item.entry.id)
            && let Some(text) = read_valid_svg(&svg_path)
        {
            icons.insert(item.entry.id.clone(), text);
        }
    }
    icons
}

async fn fetch_svg_text(client: &HttpClient, url: &str) -> Option<String> {
    let mut resp = client
        .get(url)
        .timeout(ICON_FETCH_TIMEOUT)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success()
        || resp
            .content_length()
            .is_some_and(|n| n > MAX_PLUGIN_ICON_BYTES as u64)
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
    validate_icon_svg(&text).is_ok().then_some(text)
}

pub async fn sync_missing_catalog_icons(
    cache_dir: &Path,
    data_dir: &Path,
    catalog: &[CatalogPluginRow],
    sources: &[SourceInfo],
) -> Option<BTreeMap<String, String>> {
    let src_urls: BTreeMap<&str, &str> = sources
        .iter()
        .filter(|s| s.enabled)
        .map(|s| (s.id.as_str(), s.index_url.as_str()))
        .collect();
    let tasks: Vec<_> = catalog
        .iter()
        .filter_map(|item| {
            let index_url = src_urls.get(item.source_id.as_str())?;
            let (svg_path, ver_path) =
                icon_cache_paths(cache_dir, &item.source_id, &item.entry.id)?;
            let stamp = format!("{}:{}", item.entry.version, item.entry.published_at);
            if std::fs::read_to_string(&ver_path).ok().as_deref() == Some(stamp.as_str())
                && read_valid_svg(&svg_path).is_some()
            {
                return None;
            }
            Some((
                item.entry.id.clone(),
                catalog_icon_url(index_url, item.entry.icon.as_deref(), &item.entry.path)?,
                svg_path,
                ver_path,
                stamp,
            ))
        })
        .collect();
    if tasks.is_empty() {
        return None;
    }
    let net_cfg = load_network_config(&Dirs::from_data_dir(data_dir)).unwrap_or_default();
    let client = Arc::new(
        http_client_with_network_config(&[], &net_cfg)
            .or_else(|_| http_client_with_network_config(&[], &NetworkConfig::default()))
            .ok()?,
    );
    let sem = Arc::new(Semaphore::new(ICON_FETCH_CONCURRENCY));
    let handles: Vec<_> = tasks
        .into_iter()
        .map(|(id, url, svg_path, ver_path, stamp)| {
            let (client, sem) = (Arc::clone(&client), Arc::clone(&sem));
            tokio::spawn(async move {
                let _permit = sem.acquire().await.ok()?;
                let svg = fetch_svg_text(&client, &url).await?;
                let _ = zenpie_x::atomic_write(&svg_path, svg.as_bytes());
                let _ = zenpie_x::atomic_write(&ver_path, stamp.as_bytes());
                Some((id, svg))
            })
        })
        .collect();
    let (mut changed, mut icons) = (false, load_cached_catalog_icons(cache_dir, catalog));
    for h in handles {
        if let Ok(Some((id, svg))) = h.await {
            changed |= icons.get(&id).map(String::as_str) != Some(svg.as_str());
            icons.insert(id, svg);
        }
    }
    changed.then_some(icons)
}
