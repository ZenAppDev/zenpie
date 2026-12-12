//! Installed-font detection (via `cpui::FontSpec::check()`), open-source font downloads
//! (`~/.zenpie/data/fonts/`), and local cache scanning.
//!
//! Pure Rust with zero new Cargo dependencies: reuses `zenpie_x::dirs::Dirs`,
//! `zenpie_x::proxy::load_network_config`, `zenpie_x::ota::http_client_with_network_config`,
//! and `zenpie_x::atomic_write`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cpui::FontSpec;

use crate::tokens::fonts::{self, FontScheme};

/// Hard size cap for a single downloaded TTF/OTF file (`30 MiB`).
pub const MAX_FONT_BYTES: usize = 30 * 1024 * 1024;

/// Request timeout when downloading an open-source font file.
const FONT_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(90);

/// Verified open-source font download specification (SIL OFL / Apache-2.0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadableFont {
    /// Exact internal TrueType/OpenType family name matched by CPUI.
    pub family: &'static str,
    /// Concise display label used in status messages.
    pub label: &'static str,
    /// Sanitized cache filename stored inside `~/.zenpie/data/fonts/`.
    pub file_name: &'static str,
    /// Verified direct HTTPS TTF/OTF URLs tried in order (CDN first, GitHub fallback).
    pub urls: &'static [&'static str],
    /// Open-source license identifier.
    pub license: &'static str,
    /// Compact human-readable download size hint.
    pub approx_size: &'static str,
}

/// Curated SIL OFL open-source fonts with verified direct TTF URLs and exact family names.
pub const DOWNLOADABLE_FONTS: &[DownloadableFont] = &[
    DownloadableFont {
        family: "Inter",
        label: "Inter",
        file_name: "inter-variable.ttf",
        urls: &[
            "https://cdn.jsdelivr.net/gh/google/fonts@main/ofl/inter/Inter%5Bopsz%2Cwght%5D.ttf",
            "https://raw.githubusercontent.com/google/fonts/main/ofl/inter/Inter%5Bopsz%2Cwght%5D.ttf",
        ],
        license: "OFL-1.1",
        approx_size: "0.9 MB",
    },
    DownloadableFont {
        family: "JetBrains Mono",
        label: "JetBrains Mono",
        file_name: "jetbrains-mono-variable.ttf",
        urls: &[
            "https://cdn.jsdelivr.net/gh/google/fonts@main/ofl/jetbrainsmono/JetBrainsMono%5Bwght%5D.ttf",
            "https://raw.githubusercontent.com/google/fonts/main/ofl/jetbrainsmono/JetBrainsMono%5Bwght%5D.ttf",
        ],
        license: "OFL-1.1",
        approx_size: "0.2 MB",
    },
    DownloadableFont {
        family: "Fira Code",
        label: "Fira Code",
        file_name: "fira-code-variable.ttf",
        urls: &[
            "https://cdn.jsdelivr.net/gh/google/fonts@main/ofl/firacode/FiraCode%5Bwght%5D.ttf",
            "https://raw.githubusercontent.com/google/fonts/main/ofl/firacode/FiraCode%5Bwght%5D.ttf",
        ],
        license: "OFL-1.1",
        approx_size: "0.3 MB",
    },
    DownloadableFont {
        family: "IBM Plex Sans",
        label: "IBM Plex Sans",
        file_name: "ibm-plex-sans-variable.ttf",
        urls: &[
            "https://cdn.jsdelivr.net/gh/google/fonts@main/ofl/ibmplexsans/IBMPlexSans%5Bwdth%2Cwght%5D.ttf",
            "https://raw.githubusercontent.com/google/fonts/main/ofl/ibmplexsans/IBMPlexSans%5Bwdth%2Cwght%5D.ttf",
        ],
        license: "OFL-1.1",
        approx_size: "0.5 MB",
    },
    DownloadableFont {
        family: "IBM Plex Mono",
        label: "IBM Plex Mono",
        file_name: "ibm-plex-mono-regular.ttf",
        urls: &[
            "https://cdn.jsdelivr.net/gh/google/fonts@main/ofl/ibmplexmono/IBMPlexMono-Regular.ttf",
            "https://raw.githubusercontent.com/google/fonts/main/ofl/ibmplexmono/IBMPlexMono-Regular.ttf",
        ],
        license: "OFL-1.1",
        approx_size: "0.1 MB",
    },
    DownloadableFont {
        family: "LXGW WenKai",
        label: "霞鹜文楷",
        file_name: "lxgw-wenkai-regular.ttf",
        urls: &[
            "https://cdn.jsdelivr.net/gh/lxgw/LxgwWenKai@v1.510/fonts/TTF/LXGWWenKai-Regular.ttf",
            "https://github.com/lxgw/LxgwWenKai/releases/download/v1.510/LXGWWenKai-Regular.ttf",
        ],
        license: "OFL-1.1",
        approx_size: "19 MB",
    },
];

/// Availability status of a font family on the current machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontAvailability {
    /// System default (`""`), installed on the OS, or cached locally in `~/.zenpie/data/fonts/`.
    Installed,
    /// Not installed locally, but backed by a verified open-source download entry.
    Downloadable(&'static DownloadableFont),
    /// Neither installed locally nor downloadable; hidden from pickers to avoid dead buttons.
    Unavailable,
}

/// Normalize a font family name for case-insensitive lookup.
pub fn normalize_family(family: &str) -> String {
    family.trim().to_ascii_lowercase()
}

/// Build a case-insensitive lookup set from discovered font family names.
pub fn installed_font_set(names: &[String]) -> BTreeSet<String> {
    names
        .iter()
        .map(|n| normalize_family(n))
        .filter(|n| !n.is_empty())
        .collect()
}

/// Probe which curated UI, monospace, and downloadable font families are genuinely available
/// on this machine via CPUI (`FontSpec::Name(...).check()`) or cached in `~/.zenpie/data/fonts/`.
///
/// Invoke from a background thread on startup because the first `FontSpec::check()` call scans
/// the platform font directories once inside `cpui-render`.
pub fn probe_curated_system_fonts() -> BTreeSet<String> {
    let mut candidates = BTreeSet::new();
    for &(family, _) in fonts::UI_PRESETS.iter().chain(fonts::MONO_PRESETS.iter()) {
        let trimmed = family.trim();
        if !trimmed.is_empty() {
            candidates.insert(trimmed.to_string());
        }
    }
    for &scheme in FontScheme::ALL {
        for fam in [scheme.ui_font(), scheme.mono_font()].into_iter().flatten() {
            candidates.insert(fam.to_string());
        }
    }
    for spec in DOWNLOADABLE_FONTS {
        candidates.insert(spec.family.to_string());
    }

    let mut available = BTreeSet::new();
    if let Some(dir) = fonts_dir() {
        for spec in DOWNLOADABLE_FONTS {
            let path = dir.join(spec.file_name);
            if path.is_file() && FontSpec::Path(path).check().is_ok() {
                available.insert(normalize_family(spec.family));
            }
        }
    }
    for family in candidates {
        let key = normalize_family(&family);
        if available.contains(&key) {
            continue;
        }
        if FontSpec::Name(family).check().is_ok() {
            available.insert(key);
        }
    }
    available
}

/// Return `true` when `family` is empty (platform default) or present in `installed`.
pub fn is_font_installed(installed: &BTreeSet<String>, family: &str) -> bool {
    let trimmed = family.trim();
    trimmed.is_empty() || installed.contains(&trimmed.to_ascii_lowercase())
}

/// Look up a verified downloadable font spec by family name (case-insensitive).
pub fn find_downloadable(family: &str) -> Option<&'static DownloadableFont> {
    let needle = family.trim();
    if needle.is_empty() {
        return None;
    }
    DOWNLOADABLE_FONTS
        .iter()
        .find(|spec| spec.family.eq_ignore_ascii_case(needle))
}

/// Classify whether `family` is already installed, downloadable, or unavailable.
pub fn font_availability(installed: &BTreeSet<String>, family: &str) -> FontAvailability {
    if is_font_installed(installed, family) {
        return FontAvailability::Installed;
    }
    match find_downloadable(family) {
        Some(spec) => FontAvailability::Downloadable(spec),
        None => FontAvailability::Unavailable,
    }
}

/// Filter `(family, label)` presets so uninstalled non-downloadable third-party fonts are hidden.
pub fn filter_visible_presets<'a>(
    presets: &'a [(&'a str, &'a str)],
    installed: &BTreeSet<String>,
) -> Vec<(&'a str, &'a str, FontAvailability)> {
    presets
        .iter()
        .filter_map(|&(family, label)| {
            let availability = font_availability(installed, family);
            if availability == FontAvailability::Unavailable {
                None
            } else {
                Some((family, label, availability))
            }
        })
        .collect()
}

/// Determine which downloadable open-source fonts must be fetched before applying `scheme`.
///
/// Returns `Ok(vec![])` when all fonts in `scheme` are already installed, `Ok(specs)` when one or
/// more fonts need downloading, or `Err(missing)` if a required font is neither installed nor
/// downloadable.
pub fn missing_downloadables_for_scheme(
    scheme: FontScheme,
    installed: &BTreeSet<String>,
) -> Result<Vec<&'static DownloadableFont>, Vec<String>> {
    let mut to_download: Vec<&'static DownloadableFont> = Vec::new();
    let mut unavailable: Vec<String> = Vec::new();

    for family in [scheme.ui_font(), scheme.mono_font()].into_iter().flatten() {
        match font_availability(installed, family) {
            FontAvailability::Installed => {}
            FontAvailability::Downloadable(spec) => {
                if !to_download
                    .iter()
                    .any(|existing| existing.family == spec.family)
                {
                    to_download.push(spec);
                }
            }
            FontAvailability::Unavailable => {
                unavailable.push(family.to_string());
            }
        }
    }

    if unavailable.is_empty() {
        Ok(to_download)
    } else {
        Err(unavailable)
    }
}

/// Validate TrueType / OpenType / TTC magic bytes and size cap (`12B..=30 MiB`).
pub fn is_valid_font_bytes(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || bytes.len() > MAX_FONT_BYTES {
        return false;
    }
    matches!(
        &bytes[0..4],
        [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"ttcf" | b"true"
    )
}

/// Sanitize a font cache filename so path traversal and invalid characters are rejected.
pub fn sanitize_font_filename(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('.')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return None;
    }
    let cleaned: String = trimmed
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').to_string();
    if cleaned.is_empty() || cleaned.contains("..") {
        return None;
    }
    let lower = cleaned.to_ascii_lowercase();
    if lower.ends_with(".ttf") || lower.ends_with(".otf") {
        let stem = &cleaned[..cleaned.len() - 4];
        if stem.trim_matches(['_', '-', '.']).is_empty() {
            return None;
        }
        Some(cleaned)
    } else if cleaned.contains('.') {
        // Reject unexpected file extensions (e.g. `.exe`, `.zip`, `.html`).
        None
    } else {
        Some(format!("{cleaned}.ttf"))
    }
}

/// Resolve `~/.zenpie/data/fonts/` for the active user instance.
pub fn fonts_dir() -> Option<PathBuf> {
    zenpie_x::dirs::Dirs::resolve(None)
        .ok()
        .map(|d| d.data.join("fonts"))
}

/// Scan `dir` for cached valid `.ttf` / `.otf` files (skipping symlinks and invalid/oversized files).
pub fn read_cached_font_files(dir: &Path) -> Vec<Vec<u8>> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|entry| {
            let ft = entry.file_type().ok()?;
            if ft.is_symlink() || !ft.is_file() {
                return None;
            }
            let path = entry.path();
            let ext = path.extension()?.to_str()?.to_ascii_lowercase();
            if matches!(ext.as_str(), "ttf" | "otf") {
                Some(path)
            } else {
                None
            }
        })
        .collect();
    paths.sort();

    let mut out = Vec::new();
    for path in paths {
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.len() > MAX_FONT_BYTES as u64 {
            continue;
        }
        if let Ok(bytes) = fs::read(&path)
            && is_valid_font_bytes(&bytes)
        {
            out.push(bytes);
        }
    }
    out
}

/// Download a verified open-source font into `dir/<file_name>` using ZenPie's network/proxy config,
/// validating magic bytes and enforcing the `30 MiB` cap before writing atomically.
///
/// Safe to invoke from a background worker thread (spawns a lightweight local Tokio runtime
/// internally to drive `reqwest` without requiring a pre-existing Tokio context).
pub fn download_font_blocking(
    spec: &'static DownloadableFont,
    dir: &Path,
) -> Result<(PathBuf, Vec<u8>), String> {
    let safe_name = sanitize_font_filename(spec.file_name)
        .ok_or_else(|| format!("字体文件名不合法：{}", spec.file_name))?;
    let dest = dir.join(&safe_name);

    // Reuse an already-downloaded valid cached file without redundant network traffic.
    if let Ok(existing) = fs::read(&dest)
        && is_valid_font_bytes(&existing)
    {
        return Ok((dest, existing));
    }

    let net_cfg = zenpie_x::dirs::Dirs::resolve(None)
        .ok()
        .and_then(|dirs| zenpie_x::proxy::load_network_config(&dirs).ok())
        .unwrap_or_default();
    let client = zenpie_x::ota::http_client_with_network_config(&[], &net_cfg)
        .map_err(|e| format!("初始化网络客户端失败：{e}"))?;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("创建下载运行时失败：{e}"))?;

    let bytes = rt.block_on(async {
        let mut last_err = String::from("无可用下载地址");
        for &url in spec.urls {
            match fetch_font_bytes(&client, url).await {
                Ok(data) => return Ok(data),
                Err(err) => {
                    tracing::warn!(font = spec.family, url, error = %err, "font download attempt failed");
                    last_err = err;
                }
            }
        }
        Err(format!("下载 {} 失败：{last_err}", spec.label))
    })?;

    zenpie_x::atomic_write(&dest, &bytes).map_err(|e| format!("写入本地字体缓存失败：{e}"))?;
    Ok((dest, bytes))
}

async fn fetch_font_bytes(
    client: &zenpie_x::ota::HttpClient,
    url: &str,
) -> Result<Vec<u8>, String> {
    let mut resp = client
        .get(url)
        .timeout(FONT_DOWNLOAD_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("网络请求失败：{e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("服务器返回状态码 {status}"));
    }
    if let Some(len) = resp.content_length()
        && len > MAX_FONT_BYTES as u64
    {
        return Err(format!(
            "字体文件超出 {} MiB 上限",
            MAX_FONT_BYTES / (1024 * 1024)
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取字体数据流失败：{e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_FONT_BYTES {
            return Err(format!(
                "字体文件超出 {} MiB 上限",
                MAX_FONT_BYTES / (1024 * 1024)
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    if !is_valid_font_bytes(&buf) {
        return Err("下载内容不是有效的 TrueType/OpenType 字体文件".into());
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn validates_font_magic_bytes_and_size_bounds() {
        let mut ttf = vec![0x00, 0x01, 0x00, 0x00];
        ttf.extend_from_slice(&[0u8; 16]);
        assert!(is_valid_font_bytes(&ttf));

        let mut otf = b"OTTO".to_vec();
        otf.extend_from_slice(&[0u8; 16]);
        assert!(is_valid_font_bytes(&otf));

        let mut ttc = b"ttcf".to_vec();
        ttc.extend_from_slice(&[0u8; 16]);
        assert!(is_valid_font_bytes(&ttc));

        let mut apple = b"true".to_vec();
        apple.extend_from_slice(&[0u8; 16]);
        assert!(is_valid_font_bytes(&apple));

        // Reject empty, truncated, HTML error pages, and ZIP archives
        assert!(!is_valid_font_bytes(&[]));
        assert!(!is_valid_font_bytes(&[0x00, 0x01, 0x00, 0x00]));
        assert!(!is_valid_font_bytes(b"<!DOCTYPE html><html>404</html>"));
        assert!(!is_valid_font_bytes(b"PK\x03\x04not-a-raw-font"));
    }

    #[core::prelude::v1::test]
    fn sanitizes_font_filenames_and_rejects_traversal() {
        assert_eq!(
            sanitize_font_filename("Inter-Variable.ttf").as_deref(),
            Some("inter-variable.ttf")
        );
        assert_eq!(
            sanitize_font_filename("LXGW WenKai").as_deref(),
            Some("lxgw_wenkai.ttf")
        );
        assert_eq!(
            sanitize_font_filename("my_font.OTF").as_deref(),
            Some("my_font.otf")
        );
        assert_eq!(sanitize_font_filename(""), None);
        assert_eq!(sanitize_font_filename("../evil.ttf"), None);
        assert_eq!(sanitize_font_filename("dir/font.ttf"), None);
        assert_eq!(sanitize_font_filename("dir\\font.ttf"), None);
        assert_eq!(sanitize_font_filename("payload.exe"), None);
        assert_eq!(sanitize_font_filename(".ttf"), None);
    }

    #[core::prelude::v1::test]
    fn filters_uninstalled_non_downloadable_presets_and_keeps_downloadables() {
        let installed = installed_font_set(&[
            "Segoe UI Variable Text".to_string(),
            "Microsoft YaHei UI".to_string(),
            "Consolas".to_string(),
        ]);

        let sample_presets: &[(&str, &str)] = &[
            ("", "系统默认"),
            ("Microsoft YaHei UI", "微软雅黑 UI"),
            ("Inter", "Inter"),
            ("LXGW WenKai", "霞鹜文楷"),
            ("MiSans", "小米兰亭"),
            ("HarmonyOS Sans SC", "鸿蒙黑体"),
        ];

        let visible = filter_visible_presets(sample_presets, &installed);
        let keys: Vec<&str> = visible.iter().map(|(k, _, _)| *k).collect();
        assert_eq!(
            keys,
            vec!["", "Microsoft YaHei UI", "Inter", "LXGW WenKai"],
            "uninstalled third-party fonts without download URLs must be hidden"
        );
        assert_eq!(visible[0].2, FontAvailability::Installed);
        assert_eq!(visible[1].2, FontAvailability::Installed);
        assert!(matches!(visible[2].2, FontAvailability::Downloadable(s) if s.family == "Inter"));
        assert!(
            matches!(visible[3].2, FontAvailability::Downloadable(s) if s.family == "LXGW WenKai")
        );

        // Once MiSans IS installed on the machine, it appears cleanly as Installed
        let mut with_misans = installed.clone();
        with_misans.insert("misans".into());
        assert_eq!(
            font_availability(&with_misans, "MiSans"),
            FontAvailability::Installed
        );
    }

    #[core::prelude::v1::test]
    fn scheme_download_planner_tracks_missing_open_source_fonts() {
        let bare_installed = installed_font_set(&["Consolas".to_string()]);
        let dev_missing = missing_downloadables_for_scheme(FontScheme::Developer, &bare_installed)
            .expect("Developer fonts are downloadable");
        assert_eq!(
            dev_missing.iter().map(|s| s.family).collect::<Vec<_>>(),
            vec!["Inter", "JetBrains Mono"]
        );

        let plex_missing = missing_downloadables_for_scheme(FontScheme::PlexPro, &bare_installed)
            .expect("PlexPro fonts are downloadable");
        assert_eq!(
            plex_missing.iter().map(|s| s.family).collect::<Vec<_>>(),
            vec!["IBM Plex Sans", "IBM Plex Mono"]
        );

        let wenkai_missing = missing_downloadables_for_scheme(FontScheme::WenKai, &bare_installed)
            .expect("WenKai fonts are downloadable");
        assert_eq!(
            wenkai_missing.iter().map(|s| s.family).collect::<Vec<_>>(),
            vec!["LXGW WenKai", "JetBrains Mono"]
        );

        assert!(
            missing_downloadables_for_scheme(FontScheme::SystemDefault, &bare_installed)
                .expect("SystemDefault always ready")
                .is_empty()
        );

        let all_installed = installed_font_set(&[
            "Inter".to_string(),
            "JetBrains Mono".to_string(),
            "IBM Plex Sans".to_string(),
            "IBM Plex Mono".to_string(),
            "LXGW WenKai".to_string(),
        ]);
        assert!(
            missing_downloadables_for_scheme(FontScheme::Developer, &all_installed)
                .expect("ready")
                .is_empty()
        );
        assert!(
            missing_downloadables_for_scheme(FontScheme::PlexPro, &all_installed)
                .expect("ready")
                .is_empty()
        );
        assert!(
            missing_downloadables_for_scheme(FontScheme::WenKai, &all_installed)
                .expect("ready")
                .is_empty()
        );
    }

    #[core::prelude::v1::test]
    fn reads_only_valid_cached_font_files_from_directory() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut good_ttf = vec![0x00, 0x01, 0x00, 0x00];
        good_ttf.extend_from_slice(&[1u8; 32]);
        let mut good_otf = b"OTTO".to_vec();
        good_otf.extend_from_slice(&[2u8; 32]);

        fs::write(tmp.path().join("a-good.ttf"), &good_ttf).expect("write ttf");
        fs::write(tmp.path().join("b-good.otf"), &good_otf).expect("write otf");
        fs::write(tmp.path().join("c-bad.ttf"), b"not a font").expect("write corrupt");
        fs::write(tmp.path().join("d-ignored.txt"), &good_ttf).expect("write txt");

        let loaded = read_cached_font_files(tmp.path());
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0], good_ttf);
        assert_eq!(loaded[1], good_otf);

        // Every catalog entry must have a valid sanitized filename and at least one HTTPS URL
        for spec in DOWNLOADABLE_FONTS {
            assert!(sanitize_font_filename(spec.file_name).is_some());
            assert!(!spec.urls.is_empty());
            assert!(spec.urls.iter().all(|u| u.starts_with("https://")));
        }
    }
}
