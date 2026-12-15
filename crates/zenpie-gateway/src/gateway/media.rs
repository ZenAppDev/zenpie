//! Ephemeral signed media disk LRU cache (`<cache>/media/`) and zero-copy video streaming proxy.
//!
//! - Media blobs emitted by `Slot::Tools` plugins via `_meta["zenpie/media_blobs"]` are persisted
//!   under `<cache>/media/` (wiped on boot, 1h TTL, 256 MiB LRU cap), stripped from `_meta`, and
//!   exposed via signed URLs `GET /v1/media/{id}?t=<exp>.<HMAC-SHA256>` bound to `caller_key_id`.
//! - Inline MCP `{"type": "image", "data": ..., "mimeType": ...}` content blocks are appended ONLY
//!   when the decoded payload is `<= 5 MiB` and inline display is allowed.
//! - Video streams emitted via `_meta["zenpie/video_stream"]` are registered in a bounded in-memory
//!   LRU table and proxied zero-copy via `GET /v1/videos/{id}/content?t=<exp>.<HMAC-SHA256>` using
//!   `provider::call` (`Body::Channel` streaming, 0 bytes buffered in Wasm or gateway RAM).

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body as AxumBody, Bytes};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine as _;
use futures_util::stream;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use zenpie_host::Slot;
use zenpie_host::wasm::{Body, unwrap_result};

use super::Shared;
use super::inference::REQUEST_BUDGET;
use super::pipeline::decode_wire_headers_where;

/// Ephemeral media cache TTL (1 hour).
pub(crate) const MEDIA_TTL_SECS: u64 = 60 * 60;
/// Ephemeral media disk LRU cap (256 MiB).
pub(crate) const MEDIA_MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum decoded image size eligible for inline MCP `image` content blocks (5 MiB).
pub(crate) const INLINE_IMAGE_MAX_BYTES: usize = 5 * 1024 * 1024;
/// Maximum active video stream route entries retained in memory.
const MAX_VIDEO_ROUTES: usize = 512;
/// Streaming chunk size for disk media responses (64 KiB).
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
/// Strict sandbox CSP applied to SVG responses to prevent script execution.
const SVG_SANDBOX_CSP: &str =
    "sandbox; default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'";

const META_MEDIA_BLOBS: &str = "zenpie/media_blobs";
const META_FILES: &str = "zenpie/files";
const META_VIDEO_STREAM: &str = "zenpie/video_stream";

#[derive(Debug, Clone)]
struct BlobEntry {
    path: PathBuf,
    mime_type: String,
    size: u64,
    caller_key_id: String,
    expires_at: u64,
    last_access_seq: u64,
}

#[derive(Debug, Clone)]
struct VideoRouteEntry {
    provider_plugin_id: String,
    provider_id: String,
    pool: String,
    upstream_content_path: String,
    mime_type: String,
    caller_key_id: String,
    expires_at: u64,
    last_access_seq: u64,
}

#[derive(Debug, Default)]
struct MediaIndex {
    blobs: BTreeMap<String, BlobEntry>,
    videos: BTreeMap<String, VideoRouteEntry>,
    total_bytes: u64,
    access_seq: u64,
}

/// Registration payload for a zero-copy video streaming route.
#[derive(Debug, Clone)]
pub(crate) struct VideoStreamSpec {
    pub(crate) id: String,
    pub(crate) provider_plugin_id: String,
    pub(crate) provider_id: String,
    pub(crate) pool: String,
    pub(crate) upstream_content_path: String,
    pub(crate) mime_type: String,
}

/// Ephemeral media store & HMAC signer.
#[derive(Debug)]
pub(crate) struct MediaStore {
    root: PathBuf,
    secret: [u8; 32],
    max_bytes: AtomicU64,
    ttl_secs: AtomicU64,
    inline_max_bytes: AtomicUsize,
    index: Mutex<MediaIndex>,
}

fn is_safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 160
        && s != "."
        && s != ".."
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

fn sanitize_mime_type(raw: &str, default_mime: &str) -> String {
    let base = raw
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let valid = !base.is_empty()
        && base.len() <= 128
        && base.contains('/')
        && base
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'+'))
        && HeaderValue::from_str(&base).is_ok();
    if valid {
        base
    } else {
        default_mime.to_string()
    }
}

fn is_svg_mime(mime: &str) -> bool {
    mime.eq_ignore_ascii_case("image/svg+xml") || mime.to_ascii_lowercase().contains("svg")
}

fn is_inline_image_mime(mime: &str) -> bool {
    let lower = mime.to_ascii_lowercase();
    lower.starts_with("image/") && !is_svg_mime(&lower)
}

fn generate_random_hex(len_bytes: usize) -> String {
    let mut buf = vec![0u8; len_bytes];
    if zenpie_x::crypto::random_bytes(&mut buf).is_err() {
        let seed = format!(
            "zenpie-media-{}-{}",
            zenpie_x::now_unix_ms(),
            std::process::id()
        );
        let digest = zenpie_x::crypto::sha256(seed.as_bytes());
        let n = len_bytes.min(digest.len());
        buf[..n].copy_from_slice(&digest[..n]);
    }
    zenpie_x::crypto::hex_lower(&buf)
}

impl MediaStore {
    /// Open ephemeral media cache under `<cache_dir>/media/`, wiping any stale files from prior runs.
    pub(crate) fn open(cache_dir: &Path) -> Self {
        Self::open_with_limits(
            cache_dir,
            MEDIA_MAX_BYTES,
            MEDIA_TTL_SECS,
            INLINE_IMAGE_MAX_BYTES,
        )
    }

    pub(crate) fn open_with_limits(
        cache_dir: &Path,
        max_bytes: u64,
        ttl_secs: u64,
        inline_max_bytes: usize,
    ) -> Self {
        let root = cache_dir.join("media");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&root);
        let mut secret = [0u8; 32];
        if zenpie_x::crypto::random_bytes(&mut secret).is_err() {
            let fallback = format!(
                "zenpie-media-secret-{}-{}",
                zenpie_x::now_unix_ms(),
                std::process::id()
            );
            secret = zenpie_x::crypto::sha256(fallback.as_bytes());
        }
        Self {
            root,
            secret,
            max_bytes: AtomicU64::new(max_bytes),
            ttl_secs: AtomicU64::new(ttl_secs),
            inline_max_bytes: AtomicUsize::new(inline_max_bytes),
            index: Mutex::new(MediaIndex::default()),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_limits_for_test(
        &self,
        max_bytes: u64,
        ttl_secs: u64,
        inline_max_bytes: usize,
    ) {
        self.max_bytes.store(max_bytes, Ordering::Relaxed);
        self.ttl_secs.store(ttl_secs, Ordering::Relaxed);
        self.inline_max_bytes
            .store(inline_max_bytes, Ordering::Relaxed);
    }

    fn lock_index(&self) -> std::sync::MutexGuard<'_, MediaIndex> {
        crate::gateway::lock(&self.index)
    }

    /// 清空全部内存媒体索引与视频流路由，并删除磁盘残留文件（供管理面 `clear_cache` 保持一致性）。
    pub(crate) fn clear(&self) {
        let mut idx = self.lock_index();
        idx.blobs.clear();
        idx.videos.clear();
        idx.total_bytes = 0;
        drop(idx);
        let _ = std::fs::remove_dir_all(&self.root);
    }

    fn sign_token(&self, kind: &str, id: &str, caller_key_id: &str, exp: u64) -> String {
        let msg = format!("{kind}\n{id}\n{caller_key_id}\n{exp}");
        let mac = zenpie_x::crypto::hmac_sha256(&self.secret, msg.as_bytes());
        format!("{exp}.{}", zenpie_x::crypto::hex_lower(&mac))
    }

    fn verify_token(
        &self,
        kind: &str,
        id: &str,
        caller_key_id: &str,
        token: &str,
        now: u64,
    ) -> bool {
        let Some((exp_str, sig_hex)) = token.trim().split_once('.') else {
            return false;
        };
        let Ok(exp) = exp_str.parse::<u64>() else {
            return false;
        };
        if now > exp || sig_hex.len() != 64 {
            return false;
        }
        let msg = format!("{kind}\n{id}\n{caller_key_id}\n{exp}");
        let expected_hex = zenpie_x::crypto::hex_lower(&zenpie_x::crypto::hmac_sha256(
            &self.secret,
            msg.as_bytes(),
        ));
        zenpie_x::crypto::constant_time_eq(sig_hex.as_bytes(), expected_hex.as_bytes())
    }

    fn evict_expired_blobs(idx: &mut MediaIndex, now: u64) -> Vec<PathBuf> {
        let expired: Vec<String> = idx
            .blobs
            .iter()
            .filter(|(_, e)| e.expires_at <= now)
            .map(|(k, _)| k.clone())
            .collect();
        let mut to_remove = Vec::with_capacity(expired.len());
        for key in expired {
            if let Some(entry) = idx.blobs.remove(&key) {
                idx.total_bytes = idx.total_bytes.saturating_sub(entry.size);
                to_remove.push(entry.path);
            }
        }
        to_remove
    }

    /// Persist a decoded media blob under `<cache>/media/` and mint a signed token bound to `caller_key_id`.
    pub(crate) fn store_blob(
        &self,
        data: &[u8],
        mime_type: &str,
        caller_key_id: &str,
        now: u64,
    ) -> Result<(String, String, String), String> {
        let max_bytes = self.max_bytes.load(Ordering::Relaxed);
        let ttl_secs = self.ttl_secs.load(Ordering::Relaxed);
        let size = data.len() as u64;
        if size > max_bytes {
            return Err(format!(
                "media blob ({size} bytes) exceeds ephemeral cache limit ({max_bytes} bytes)"
            ));
        }
        let clean_mime = sanitize_mime_type(mime_type, "application/octet-stream");
        let id = generate_random_hex(16);
        let path = self.root.join(format!("{id}.bin"));
        std::fs::create_dir_all(&self.root)
            .map_err(|e| format!("failed to prepare media cache dir: {e}"))?;
        std::fs::write(&path, data).map_err(|e| format!("failed to persist media blob: {e}"))?;

        let exp = now.saturating_add(ttl_secs);
        let evicted_paths = {
            let mut idx = self.lock_index();
            let mut remove_paths = Self::evict_expired_blobs(&mut idx, now);
            while idx.total_bytes.saturating_add(size) > max_bytes {
                let oldest_key = idx
                    .blobs
                    .iter()
                    .min_by_key(|(_, e)| e.last_access_seq)
                    .map(|(k, _)| k.clone());
                let Some(key) = oldest_key else {
                    break;
                };
                if let Some(removed) = idx.blobs.remove(&key) {
                    idx.total_bytes = idx.total_bytes.saturating_sub(removed.size);
                    remove_paths.push(removed.path);
                }
            }
            idx.access_seq = idx.access_seq.saturating_add(1);
            let seq = idx.access_seq;
            idx.total_bytes = idx.total_bytes.saturating_add(size);
            idx.blobs.insert(
                id.clone(),
                BlobEntry {
                    path,
                    mime_type: clean_mime.clone(),
                    size,
                    caller_key_id: caller_key_id.to_string(),
                    expires_at: exp,
                    last_access_seq: seq,
                },
            );
            remove_paths
        };
        for p in evicted_paths {
            let _ = std::fs::remove_file(p);
        }
        let token = self.sign_token("media", &id, caller_key_id, exp);
        Ok((id, token, clean_mime))
    }

    /// Register a zero-copy video streaming route and mint a signed token bound to `caller_key_id`.
    pub(crate) fn register_video_stream(
        &self,
        spec: VideoStreamSpec,
        caller_key_id: &str,
        now: u64,
    ) -> Result<(String, String, String), String> {
        let path = spec.upstream_content_path.trim();
        if !path.starts_with('/') || path.contains('\r') || path.contains('\n') {
            return Err("invalid upstream_content_path for video stream".into());
        }
        if spec.provider_plugin_id.trim().is_empty() || spec.provider_id.trim().is_empty() {
            return Err("missing provider routing metadata for video stream".into());
        }
        let id = if is_safe_segment(spec.id.trim()) {
            spec.id.trim().to_string()
        } else {
            generate_random_hex(16)
        };
        let clean_mime = sanitize_mime_type(&spec.mime_type, "video/mp4");
        let exp = now.saturating_add(self.ttl_secs.load(Ordering::Relaxed));
        let pool = if spec.pool.trim().is_empty() {
            spec.provider_id.trim().to_string()
        } else {
            spec.pool.trim().to_string()
        };
        {
            let mut idx = self.lock_index();
            idx.videos.retain(|_, v| v.expires_at > now);
            while idx.videos.len() >= MAX_VIDEO_ROUTES && !idx.videos.contains_key(&id) {
                let oldest = idx
                    .videos
                    .iter()
                    .min_by_key(|(_, e)| e.last_access_seq)
                    .map(|(k, _)| k.clone());
                let Some(key) = oldest else {
                    break;
                };
                idx.videos.remove(&key);
            }
            idx.access_seq = idx.access_seq.saturating_add(1);
            let seq = idx.access_seq;
            idx.videos.insert(
                id.clone(),
                VideoRouteEntry {
                    provider_plugin_id: spec.provider_plugin_id.trim().to_string(),
                    provider_id: spec.provider_id.trim().to_string(),
                    pool,
                    upstream_content_path: path.to_string(),
                    mime_type: clean_mime.clone(),
                    caller_key_id: caller_key_id.to_string(),
                    expires_at: exp,
                    last_access_seq: seq,
                },
            );
        }
        let token = self.sign_token("video", &id, caller_key_id, exp);
        Ok((id, token, clean_mime))
    }

    fn lookup_blob(&self, id: &str, now: u64) -> Option<BlobEntry> {
        let mut expired_path = None;
        let found = {
            let mut idx = self.lock_index();
            if let Some(entry) = idx.blobs.get(id)
                && entry.expires_at <= now
            {
                if let Some(removed) = idx.blobs.remove(id) {
                    idx.total_bytes = idx.total_bytes.saturating_sub(removed.size);
                    expired_path = Some(removed.path);
                }
                None
            } else {
                idx.access_seq = idx.access_seq.saturating_add(1);
                let seq = idx.access_seq;
                idx.blobs.get_mut(id).map(|entry| {
                    entry.last_access_seq = seq;
                    entry.clone()
                })
            }
        };
        if let Some(p) = expired_path {
            let _ = std::fs::remove_file(p);
        }
        found
    }

    fn lookup_video(&self, id: &str, now: u64) -> Option<VideoRouteEntry> {
        let mut idx = self.lock_index();
        if let Some(entry) = idx.videos.get(id)
            && entry.expires_at <= now
        {
            idx.videos.remove(id);
            return None;
        }
        idx.access_seq = idx.access_seq.saturating_add(1);
        let seq = idx.access_seq;
        idx.videos.get_mut(id).map(|entry| {
            entry.last_access_seq = seq;
            entry.clone()
        })
    }
}

fn is_caller_key_active(s: &Shared, caller_key_id: &str) -> bool {
    !caller_key_id.is_empty() && s.config().api_keys.iter().any(|k| k.id == caller_key_id)
}

fn resolve_provider_id_for_plugin(s: &Shared, plugin_id: &str) -> String {
    let snap = s.provider_models.snapshot(zenpie_x::now_unix_secs());
    snap.providers
        .into_iter()
        .find(|e| e.plugin_id == plugin_id && !e.provider_id.trim().is_empty())
        .map(|e| e.provider_id)
        .unwrap_or_else(|| plugin_id.to_string())
}

fn resolve_pool_for_provider(s: &Shared, plugin_id: &str, provider_id: &str) -> String {
    let snap = s.provider_models.snapshot(zenpie_x::now_unix_secs());
    snap.providers
        .into_iter()
        .find(|e| e.plugin_id == plugin_id && e.provider_id == provider_id)
        .map(|e| {
            let p = e.pool.trim().to_string();
            if p.is_empty() { e.provider_id } else { p }
        })
        .unwrap_or_else(|| provider_id.to_string())
}

/// Rewrite `_meta["zenpie/media_blobs"]` and `_meta["zenpie/video_stream"]` on a `Slot::Tools`
/// `call-tool` result into ephemeral signed URLs, inline MCP `image` blocks (`<= 5 MiB`), and
/// `_meta["zenpie/files"]`, stripping raw blobs and internal stream routing metadata.
pub(crate) fn rewrite_tool_media_result(
    s: &Shared,
    caller_key_id: &str,
    base_url: &str,
    result: &mut Value,
) {
    let Some(root_obj) = result.as_object_mut() else {
        return;
    };
    let has_media_meta = root_obj
        .get("_meta")
        .and_then(Value::as_object)
        .is_some_and(|m| m.contains_key(META_MEDIA_BLOBS) || m.contains_key(META_VIDEO_STREAM));
    if !has_media_meta {
        return;
    }

    let now = s.now_ms() / 1000;
    let base = base_url.trim().trim_end_matches('/');

    let (raw_blobs, raw_video) = {
        let Some(meta_obj) = root_obj.get_mut("_meta").and_then(Value::as_object_mut) else {
            return;
        };
        (
            meta_obj.remove(META_MEDIA_BLOBS),
            meta_obj.remove(META_VIDEO_STREAM),
        )
    };

    let mut new_files: Vec<Value> = Vec::new();
    let mut inline_image_blocks: Vec<Value> = Vec::new();
    let mut appended_blob_urls: Vec<String> = Vec::new();
    let mut video_url_replacements: Vec<(String, String)> = Vec::new();

    if let Some(Value::Array(blobs)) = raw_blobs {
        for blob in blobs {
            let Some(data_b64) = blob
                .get("data_b64")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let mime_raw = blob
                .get("mime_type")
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            let requested_inline = blob.get("inline").and_then(Value::as_bool).unwrap_or(true);
            let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(data_b64) else {
                tracing::warn!("Slot::Tools returned invalid base64 in zenpie/media_blobs");
                continue;
            };
            match s.media.store_blob(&decoded, mime_raw, caller_key_id, now) {
                Ok((id, token, clean_mime)) => {
                    let url = if base.is_empty() {
                        format!("/v1/media/{id}?t={token}")
                    } else {
                        format!("{base}/v1/media/{id}?t={token}")
                    };
                    let inline = requested_inline
                        && decoded.len() <= s.media.inline_max_bytes.load(Ordering::Relaxed)
                        && is_inline_image_mime(&clean_mime);
                    if inline {
                        inline_image_blocks.push(json!({
                            "type": "image",
                            "data": data_b64,
                            "mimeType": clean_mime,
                        }));
                    }
                    appended_blob_urls.push(url.clone());
                    new_files.push(json!({
                        "url": url,
                        "mime_type": clean_mime,
                        "inline": inline,
                    }));
                }
                Err(e) => {
                    tracing::warn!(error = %e, "failed to store media blob in ephemeral cache");
                }
            }
        }
    }

    if let Some(Value::Object(vobj)) = raw_video {
        let raw_id = vobj
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let provider_plugin_id = vobj
            .get("provider_plugin_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let provider_id = vobj
            .get("provider_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| resolve_provider_id_for_plugin(s, &provider_plugin_id));
        let pool = vobj
            .get("pool")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| resolve_pool_for_provider(s, &provider_plugin_id, &provider_id));
        let upstream_content_path = vobj
            .get("upstream_content_path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let mime_type = vobj
            .get("mime_type")
            .and_then(Value::as_str)
            .unwrap_or("video/mp4")
            .to_string();

        match s.media.register_video_stream(
            VideoStreamSpec {
                id: raw_id.clone(),
                provider_plugin_id,
                provider_id,
                pool,
                upstream_content_path: upstream_content_path.clone(),
                mime_type,
            },
            caller_key_id,
            now,
        ) {
            Ok((route_id, token, clean_mime)) => {
                let signed_url = if base.is_empty() {
                    format!("/v1/videos/{route_id}/content?t={token}")
                } else {
                    format!("{base}/v1/videos/{route_id}/content?t={token}")
                };
                if !raw_id.is_empty() {
                    if !base.is_empty() {
                        video_url_replacements.push((
                            format!("{base}/v1/videos/{raw_id}/content"),
                            signed_url.clone(),
                        ));
                    }
                    video_url_replacements
                        .push((format!("/v1/videos/{raw_id}/content"), signed_url.clone()));
                }
                if !upstream_content_path.is_empty() {
                    video_url_replacements.push((upstream_content_path, signed_url.clone()));
                }
                new_files.push(json!({
                    "url": signed_url,
                    "mime_type": clean_mime,
                    "inline": false,
                }));
            }
            Err(e) => {
                tracing::warn!(error = %e, "failed to register video stream proxy route");
            }
        }
    }

    if !new_files.is_empty() {
        let meta = root_obj
            .entry("_meta".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(meta_obj) = meta.as_object_mut() {
            let files_val = meta_obj
                .entry(META_FILES.to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
            if !files_val.is_array() {
                *files_val = Value::Array(Vec::new());
            }
            if let Some(arr) = files_val.as_array_mut() {
                arr.extend(new_files);
            }
        }
    }

    if !video_url_replacements.is_empty() || !appended_blob_urls.is_empty() {
        let content = root_obj
            .entry("content".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if !content.is_array() {
            *content = Value::Array(Vec::new());
        }
        if let Some(blocks) = content.as_array_mut() {
            for block in blocks.iter_mut() {
                if block.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(text) = block.get("text").and_then(Value::as_str)
                {
                    let mut updated = text.to_string();
                    for (from, to) in &video_url_replacements {
                        if updated.contains(from) {
                            updated = updated.replace(from, to);
                            break;
                        }
                    }
                    block["text"] = Value::String(updated);
                }
            }
            if !appended_blob_urls.is_empty() {
                let url_lines = appended_blob_urls
                    .iter()
                    .map(|u| format!("- {u}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                if let Some(first_text) = blocks
                    .iter_mut()
                    .find(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                {
                    let prev = first_text
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let sep = if prev.ends_with('\n') || prev.is_empty() {
                        ""
                    } else {
                        "\n"
                    };
                    first_text["text"] = Value::String(format!("{prev}{sep}{url_lines}"));
                } else {
                    blocks.push(json!({"type": "text", "text": url_lines}));
                }
            }
            blocks.extend(inline_image_blocks);
        }
    }
}

#[derive(Debug, Deserialize)]
struct MediaTokenQuery {
    t: Option<String>,
}

enum ByteRange {
    Full,
    Partial { start: u64, end: u64 },
    Unsatisfiable,
}

fn parse_byte_range(raw: &str, total: u64) -> ByteRange {
    let trimmed = raw.trim();
    let Some(spec) = trimmed
        .strip_prefix("bytes=")
        .or_else(|| trimmed.strip_prefix("BYTES="))
    else {
        return ByteRange::Full;
    };
    // Multiple ranges are rejected in favor of first single-range semantics or unsatisfiable.
    if spec.contains(',') {
        return ByteRange::Unsatisfiable;
    }
    let Some((start_s, end_s)) = spec.trim().split_once('-') else {
        return ByteRange::Unsatisfiable;
    };
    if total == 0 {
        return ByteRange::Unsatisfiable;
    }
    if start_s.is_empty() {
        let Ok(suffix) = end_s.parse::<u64>() else {
            return ByteRange::Unsatisfiable;
        };
        if suffix == 0 {
            return ByteRange::Unsatisfiable;
        }
        let start = total.saturating_sub(suffix);
        return ByteRange::Partial {
            start,
            end: total - 1,
        };
    }
    let Ok(start) = start_s.parse::<u64>() else {
        return ByteRange::Unsatisfiable;
    };
    if start >= total {
        return ByteRange::Unsatisfiable;
    }
    let end = if end_s.is_empty() {
        total - 1
    } else {
        let Ok(parsed_end) = end_s.parse::<u64>() else {
            return ByteRange::Unsatisfiable;
        };
        if parsed_end < start {
            return ByteRange::Unsatisfiable;
        }
        parsed_end.min(total - 1)
    };
    ByteRange::Partial { start, end }
}

fn apply_common_media_headers(headers: &mut HeaderMap, mime_type: &str) {
    if let Ok(v) = HeaderValue::from_str(mime_type) {
        headers.insert(HeaderName::from_static("content-type"), v);
    }
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        HeaderName::from_static("accept-ranges"),
        HeaderValue::from_static("bytes"),
    );
    if is_svg_mime(mime_type) {
        headers.insert(
            HeaderName::from_static("content-security-policy"),
            HeaderValue::from_static(SVG_SANDBOX_CSP),
        );
    }
}

fn stream_file_range(file: std::fs::File, remaining: u64) -> AxumBody {
    let s = stream::unfold(
        (Some(file), remaining, vec![0u8; STREAM_CHUNK_BYTES]),
        |(opt_file, rem, mut buf)| async move {
            let mut f = opt_file?;
            if rem == 0 {
                return None;
            }
            let want = (rem as usize).min(buf.len());
            let read_res = tokio::task::spawn_blocking(move || {
                let res = f.read(&mut buf[..want]);
                (f, buf, res)
            })
            .await;
            match read_res {
                Ok((f, buf, Ok(0))) => {
                    drop(f);
                    drop(buf);
                    None
                }
                Ok((f, buf, Ok(n))) => {
                    let chunk = Bytes::copy_from_slice(&buf[..n]);
                    Some((
                        Ok::<Bytes, std::io::Error>(chunk),
                        (Some(f), rem - n as u64, buf),
                    ))
                }
                Ok((_, buf, Err(e))) => Some((Err(e), (None, 0, buf))),
                Err(e) => Some((
                    Err(std::io::Error::other(e.to_string())),
                    (None, 0, Vec::new()),
                )),
            }
        },
    );
    AxumBody::from_stream(s)
}

async fn get_media(
    State(s): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<MediaTokenQuery>,
    headers: HeaderMap,
) -> Response {
    if !is_safe_segment(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(token) = query.t.as_deref() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let now = s.now_ms() / 1000;
    let Some(entry) = s.media.lookup_blob(&id, now) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !s
        .media
        .verify_token("media", &id, &entry.caller_key_id, token, now)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !is_caller_key_active(&s, &entry.caller_key_id) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let path = entry.path.clone();
    let fallback_size = entry.size;
    let range_hdr = headers
        .get("range")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let Ok(Ok((file, total, range))) = tokio::task::spawn_blocking(move || {
        let mut f = std::fs::File::open(&path)?;
        let len = f.metadata().map(|m| m.len()).unwrap_or(fallback_size);
        let range = range_hdr
            .as_deref()
            .map_or(ByteRange::Full, |r| parse_byte_range(r, len));
        if let ByteRange::Partial { start, .. } = range {
            f.seek(SeekFrom::Start(start))?;
        }
        Ok::<_, std::io::Error>((f, len, range))
    })
    .await
    else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let mut resp_headers = HeaderMap::new();
    apply_common_media_headers(&mut resp_headers, &entry.mime_type);

    match range {
        ByteRange::Unsatisfiable => {
            if let Ok(v) = HeaderValue::from_str(&format!("bytes */{total}")) {
                resp_headers.insert(HeaderName::from_static("content-range"), v);
            }
            (StatusCode::RANGE_NOT_SATISFIABLE, resp_headers).into_response()
        }
        ByteRange::Partial { start, end } => {
            let len = end - start + 1;
            if let Ok(v) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")) {
                resp_headers.insert(HeaderName::from_static("content-range"), v);
            }
            if let Ok(v) = HeaderValue::from_str(&len.to_string()) {
                resp_headers.insert(HeaderName::from_static("content-length"), v);
            }
            (
                StatusCode::PARTIAL_CONTENT,
                resp_headers,
                stream_file_range(file, len),
            )
                .into_response()
        }
        ByteRange::Full => {
            if let Ok(v) = HeaderValue::from_str(&total.to_string()) {
                resp_headers.insert(HeaderName::from_static("content-length"), v);
            }
            (StatusCode::OK, resp_headers, stream_file_range(file, total)).into_response()
        }
    }
}

/// Zero-copy streaming video proxy: calls `provider::call` (`GET <upstream_content_path>`) and
/// pipes the `Body::Channel` chunks straight to the HTTP response without buffering in Wasm or RAM.
async fn get_video_content(
    State(s): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<MediaTokenQuery>,
    headers: HeaderMap,
) -> Response {
    if !is_safe_segment(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(token) = query.t.as_deref() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let now = s.now_ms() / 1000;
    let Some(entry) = s.media.lookup_video(&id, now) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !s
        .media
        .verify_token("video", &id, &entry.caller_key_id, token, now)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !is_caller_key_active(&s, &entry.caller_key_id) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !s.loader.has_slot(&entry.provider_plugin_id, Slot::Provider) {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let Ok(plugin) = s.loader.plugin(&entry.provider_plugin_id).await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };

    let mut req_headers = vec![json!({
        "name": "accept",
        "value": base64::engine::general_purpose::STANDARD.encode(format!("{}, */*", entry.mime_type)),
    })];
    if let Some(range) = headers.get("range").and_then(|v| v.to_str().ok()) {
        req_headers.push(json!({
            "name": "range",
            "value": base64::engine::general_purpose::STANDARD.encode(range.as_bytes()),
        }));
    }
    let provider_id = entry.provider_id.clone();
    let pool = entry.pool.clone();
    let upstream_path = entry.upstream_content_path.clone();
    let call_ctx = s.call_ctx_for_scope(
        REQUEST_BUDGET,
        zenpie_x::proxy::ProxyScope::Inference {
            agent_id: None,
            plugin_id: &entry.provider_plugin_id,
            provider_id: Some(&entry.provider_id),
        },
    );
    let Ok(mut out) = plugin
        .call_with_bodies(&call_ctx, "provider", "call", Vec::new(), move |_| {
            serde_json::to_vec(&json!({
                "provider-id": provider_id,
                "cred": {"pool": pool},
                "req": {
                    "method": "GET",
                    "url": upstream_path,
                    "headers": req_headers,
                    "body": Value::Null,
                    "timeout-ms": REQUEST_BUDGET.as_millis() as u64,
                },
            }))
            .unwrap_or_default()
        })
        .await
    else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let Ok(resp) = unwrap_result(out.value.take().unwrap_or(Value::Null)) else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let status =
        StatusCode::from_u16(resp.get("status").and_then(Value::as_u64).unwrap_or(502) as u16)
            .unwrap_or(StatusCode::BAD_GATEWAY);
    let handle = resp.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;
    let upstream_body = out.take_body(handle).unwrap_or_else(Body::empty);

    const ALLOWED_VIDEO_HEADERS: &[&str] = &[
        "content-type",
        "content-length",
        "content-range",
        "accept-ranges",
        "etag",
        "last-modified",
    ];
    let mut resp_headers = decode_wire_headers_where(resp.get("headers"), |name| {
        ALLOWED_VIDEO_HEADERS
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(name))
    });
    if !resp_headers.contains_key("content-type")
        && let Ok(v) = HeaderValue::from_str(&entry.mime_type)
    {
        resp_headers.insert(HeaderName::from_static("content-type"), v);
    }
    resp_headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    resp_headers.insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("private, no-store"),
    );

    let body_stream = stream::unfold((upstream_body, out), |(mut body, hold)| async move {
        match body.next_chunk().await {
            Some(Ok(chunk)) => Some((Ok::<Bytes, std::io::Error>(chunk), (body, hold))),
            Some(Err(e)) => Some((
                Err(std::io::Error::other(e.to_string())),
                (Body::empty(), hold),
            )),
            None => None,
        }
    });
    (status, resp_headers, AxumBody::from_stream(body_stream)).into_response()
}

/// Inference-surface routes for signed ephemeral media and zero-copy video streaming.
pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/v1/media/{id}", get(get_media))
        .route("/v1/videos/{id}/content", get(get_video_content))
}

#[cfg(test)]
mod tests;
