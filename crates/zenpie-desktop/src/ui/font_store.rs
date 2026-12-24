use crate::tokens::fonts::{self, FontScheme};
use cpui::FontSpec;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_FONT_BYTES: usize = 30 * 1024 * 1024;
const FONT_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadableFont {
    pub family: &'static str,
    pub label: &'static str,
    pub file_name: &'static str,
    pub urls: &'static [&'static str],
    pub license: &'static str,
    pub approx_size: &'static str,
}

const fn font(
    family: &'static str,
    label: &'static str,
    file_name: &'static str,
    urls: &'static [&'static str],
    approx_size: &'static str,
) -> DownloadableFont {
    DownloadableFont {
        family,
        label,
        file_name,
        urls,
        license: "OFL-1.1",
        approx_size,
    }
}

pub const DOWNLOADABLE_FONTS: &[DownloadableFont] = &[
    font(
        "Inter",
        "Inter",
        "inter-variable.ttf",
        &[
            "https://cdn.jsdelivr.net/gh/google/fonts@main/ofl/inter/Inter%5Bopsz%2Cwght%5D.ttf",
            "https://raw.githubusercontent.com/google/fonts/main/ofl/inter/Inter%5Bopsz%2Cwght%5D.ttf",
        ],
        "0.9 MB",
    ),
    font(
        "JetBrains Mono",
        "JetBrains Mono",
        "jetbrains-mono-variable.ttf",
        &[
            "https://cdn.jsdelivr.net/gh/google/fonts@main/ofl/jetbrainsmono/JetBrainsMono%5Bwght%5D.ttf",
            "https://raw.githubusercontent.com/google/fonts/main/ofl/jetbrainsmono/JetBrainsMono%5Bwght%5D.ttf",
        ],
        "0.2 MB",
    ),
    font(
        "Fira Code",
        "Fira Code",
        "fira-code-variable.ttf",
        &[
            "https://cdn.jsdelivr.net/gh/google/fonts@main/ofl/firacode/FiraCode%5Bwght%5D.ttf",
            "https://raw.githubusercontent.com/google/fonts/main/ofl/firacode/FiraCode%5Bwght%5D.ttf",
        ],
        "0.3 MB",
    ),
    font(
        "IBM Plex Sans",
        "IBM Plex Sans",
        "ibm-plex-sans-variable.ttf",
        &[
            "https://cdn.jsdelivr.net/gh/google/fonts@main/ofl/ibmplexsans/IBMPlexSans%5Bwdth%2Cwght%5D.ttf",
            "https://raw.githubusercontent.com/google/fonts/main/ofl/ibmplexsans/IBMPlexSans%5Bwdth%2Cwght%5D.ttf",
        ],
        "0.5 MB",
    ),
    font(
        "IBM Plex Mono",
        "IBM Plex Mono",
        "ibm-plex-mono-regular.ttf",
        &[
            "https://cdn.jsdelivr.net/gh/google/fonts@main/ofl/ibmplexmono/IBMPlexMono-Regular.ttf",
            "https://raw.githubusercontent.com/google/fonts/main/ofl/ibmplexmono/IBMPlexMono-Regular.ttf",
        ],
        "0.1 MB",
    ),
    font(
        "LXGW WenKai",
        "霞鹜文楷",
        "lxgw-wenkai-regular.ttf",
        &[
            "https://cdn.jsdelivr.net/gh/lxgw/LxgwWenKai@v1.510/fonts/TTF/LXGWWenKai-Regular.ttf",
            "https://github.com/lxgw/LxgwWenKai/releases/download/v1.510/LXGWWenKai-Regular.ttf",
        ],
        "19 MB",
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontAvailability {
    Installed,
    Downloadable(&'static DownloadableFont),
    Unavailable,
}

pub fn normalize_family(family: &str) -> String {
    family.trim().to_ascii_lowercase()
}

pub fn installed_font_set(names: &[String]) -> BTreeSet<String> {
    names
        .iter()
        .map(|n| normalize_family(n))
        .filter(|n| !n.is_empty())
        .collect()
}

pub fn probe_curated_system_fonts() -> BTreeSet<String> {
    let mut candidates = BTreeSet::new();
    for &(family, _) in fonts::UI_PRESETS.iter().chain(fonts::MONO_PRESETS.iter()) {
        if !family.trim().is_empty() {
            candidates.insert(family.trim().to_string());
        }
    }
    for &scheme in FontScheme::ALL {
        for fam in [scheme.ui_font(), scheme.mono_font()].into_iter().flatten() {
            candidates.insert(fam.to_string());
        }
    }
    let mut available = BTreeSet::new();
    let dir = fonts_dir();
    for spec in DOWNLOADABLE_FONTS {
        candidates.insert(spec.family.to_string());
        if let Some(path) = dir.as_ref().map(|d| d.join(spec.file_name))
            && path.is_file()
            && FontSpec::Path(path).check().is_ok()
        {
            available.insert(normalize_family(spec.family));
        }
    }
    for family in candidates {
        let key = normalize_family(&family);
        let found = if cfg!(target_os = "macos") {
            zenpie_x::system_font::has_exact_system_font(&family)
        } else {
            FontSpec::Name(family).check().is_ok()
        };
        if !available.contains(&key) && found {
            available.insert(key);
        }
    }
    available
}

pub fn is_font_installed(installed: &BTreeSet<String>, family: &str) -> bool {
    let trimmed = family.trim();
    trimmed.is_empty() || installed.contains(&trimmed.to_ascii_lowercase())
}

pub fn find_downloadable(family: &str) -> Option<&'static DownloadableFont> {
    let needle = family.trim();
    (!needle.is_empty())
        .then(|| {
            DOWNLOADABLE_FONTS
                .iter()
                .find(|s| s.family.eq_ignore_ascii_case(needle))
        })
        .flatten()
}

fn font_availability(installed: &BTreeSet<String>, family: &str) -> FontAvailability {
    if is_font_installed(installed, family) {
        FontAvailability::Installed
    } else {
        find_downloadable(family).map_or(
            FontAvailability::Unavailable,
            FontAvailability::Downloadable,
        )
    }
}

pub fn filter_visible_presets<'a>(
    presets: &'a [(&'a str, &'a str)],
    installed: &BTreeSet<String>,
) -> Vec<(&'a str, &'a str, FontAvailability)> {
    presets
        .iter()
        .filter_map(|&(family, label)| {
            let avail = font_availability(installed, family);
            (avail != FontAvailability::Unavailable).then_some((family, label, avail))
        })
        .collect()
}

pub fn missing_downloadables_for_scheme(
    scheme: FontScheme,
    installed: &BTreeSet<String>,
) -> Result<Vec<&'static DownloadableFont>, Vec<String>> {
    let mut to_download: Vec<&'static DownloadableFont> = Vec::new();
    let mut unavailable = Vec::new();
    for family in [scheme.ui_font(), scheme.mono_font()].into_iter().flatten() {
        match font_availability(installed, family) {
            FontAvailability::Installed => {}
            FontAvailability::Downloadable(spec) => {
                if !to_download.iter().any(|s| s.family == spec.family) {
                    to_download.push(spec);
                }
            }
            FontAvailability::Unavailable => unavailable.push(family.to_string()),
        }
    }
    if unavailable.is_empty() {
        Ok(to_download)
    } else {
        Err(unavailable)
    }
}

fn is_valid_font_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && bytes.len() <= MAX_FONT_BYTES
        && matches!(
            &bytes[..4],
            [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"ttcf" | b"true"
        )
}

fn sanitize_font_filename(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('.')
        || trimmed.contains(['/', '\\'])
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
    let cleaned = cleaned.trim_matches('.');
    if cleaned.is_empty() || cleaned.contains("..") {
        return None;
    }
    if let Some(stem) = cleaned
        .strip_suffix(".ttf")
        .or_else(|| cleaned.strip_suffix(".otf"))
    {
        (!stem.trim_matches(['_', '-', '.']).is_empty()).then(|| cleaned.to_string())
    } else {
        (!cleaned.contains('.')).then(|| format!("{cleaned}.ttf"))
    }
}

pub fn fonts_dir() -> Option<PathBuf> {
    zenpie_x::dirs::Dirs::resolve(None)
        .ok()
        .map(|d| d.data.join("fonts"))
}

pub fn download_font_blocking(
    spec: &'static DownloadableFont,
    dir: &Path,
) -> Result<(PathBuf, Vec<u8>), String> {
    let safe_name = sanitize_font_filename(spec.file_name)
        .ok_or_else(|| format!("字体文件名不合法：{}", spec.file_name))?;
    let dest = dir.join(safe_name);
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
    let too_large = || format!("字体文件超出 {} MiB 上限", MAX_FONT_BYTES / (1024 * 1024));
    let mut resp = client
        .get(url)
        .timeout(FONT_DOWNLOAD_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("网络请求失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("服务器返回状态码 {}", resp.status()));
    }
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_FONT_BYTES as u64)
    {
        return Err(too_large());
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取字体数据流失败：{e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_FONT_BYTES {
            return Err(too_large());
        }
        buf.extend_from_slice(&chunk);
    }
    if !is_valid_font_bytes(&buf) {
        return Err("下载内容不是有效的 TrueType/OpenType 字体文件".into());
    }
    Ok(buf)
}
