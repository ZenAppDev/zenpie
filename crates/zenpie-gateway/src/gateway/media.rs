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

pub(crate) const MEDIA_TTL_SECS: u64 = 60 * 60;
pub(crate) const MEDIA_MAX_BYTES: u64 = 256 * 1024 * 1024;
pub(crate) const INLINE_IMAGE_MAX_BYTES: usize = 5 * 1024 * 1024;
const MAX_VIDEO_ROUTES: usize = 512;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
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

#[derive(Debug, Clone)]
pub(crate) struct VideoStreamSpec {
    pub(crate) id: String,
    pub(crate) provider_plugin_id: String,
    pub(crate) provider_id: String,
    pub(crate) pool: String,
    pub(crate) upstream_content_path: String,
    pub(crate) mime_type: String,
}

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

fn fill_random_or_fallback(buf: &mut [u8], tag: &str) {
    if zenpie_x::crypto::random_bytes(buf).is_err() {
        let seed = format!("{tag}-{}-{}", zenpie_x::now_unix_ms(), std::process::id());
        let digest = zenpie_x::crypto::sha256(seed.as_bytes());
        let n = buf.len().min(digest.len());
        buf[..n].copy_from_slice(&digest[..n]);
    }
}

fn generate_random_hex(len_bytes: usize) -> String {
    let mut buf = vec![0u8; len_bytes];
    fill_random_or_fallback(&mut buf, "zenpie-media");
    zenpie_x::crypto::hex_lower(&buf)
}

fn trim_field(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn opt_trim_field(obj: &Map<String, Value>, key: &str) -> Option<String> {
    let s = trim_field(obj, key);
    (!s.is_empty()).then_some(s)
}

fn is_safe_video_content_path(path: &str) -> bool {
    let Some(inner) = path
        .strip_prefix("/v1/videos/")
        .and_then(|s| s.strip_suffix("/content"))
    else {
        return false;
    };
    !inner.is_empty()
        && inner.len() <= 256
        && !inner.starts_with('/')
        && !inner.ends_with('/')
        && !inner.contains("..")
        && !inner.contains(['?', '#', '\\', '%'])
        && !inner.bytes().any(|b| b <= 0x20 || b == 0x7f)
        && inner
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

impl MediaStore {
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
        fill_random_or_fallback(&mut secret, "zenpie-media-secret");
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

    pub(crate) fn clear(&self) {
        let mut idx = self.lock_index();
        idx.blobs.clear();
        idx.videos.clear();
        idx.total_bytes = 0;
        drop(idx);
        let _ = std::fs::remove_dir_all(&self.root);
    }

    fn token_sig_hex(&self, kind: &str, id: &str, caller_key_id: &str, exp: u64) -> String {
        let msg = format!("{kind}\n{id}\n{caller_key_id}\n{exp}");
        zenpie_x::crypto::hex_lower(&zenpie_x::crypto::hmac_sha256(&self.secret, msg.as_bytes()))
    }

    fn sign_token(&self, kind: &str, id: &str, caller_key_id: &str, exp: u64) -> String {
        format!("{exp}.{}", self.token_sig_hex(kind, id, caller_key_id, exp))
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
        let expected = self.token_sig_hex(kind, id, caller_key_id, exp);
        zenpie_x::crypto::constant_time_eq(sig_hex.as_bytes(), expected.as_bytes())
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

    pub(crate) fn register_video_stream(
        &self,
        spec: VideoStreamSpec,
        caller_key_id: &str,
        now: u64,
    ) -> Result<(String, String, String), String> {
        let path = spec.upstream_content_path.trim();
        if !is_safe_video_content_path(path) {
            return Err("invalid upstream_content_path for video stream".into());
        }
        if !is_safe_segment(spec.provider_plugin_id.trim())
            || !is_safe_segment(spec.provider_id.trim())
        {
            return Err("missing or invalid provider routing metadata for video stream".into());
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
            if idx.blobs.get(id).is_some_and(|e| e.expires_at <= now) {
                if let Some(removed) = idx.blobs.remove(id) {
                    idx.total_bytes = idx.total_bytes.saturating_sub(removed.size);
                    expired_path = Some(removed.path);
                }
                None
            } else {
                idx.access_seq = idx.access_seq.saturating_add(1);
                let seq = idx.access_seq;
                idx.blobs.get_mut(id).map(|e| {
                    e.last_access_seq = seq;
                    e.clone()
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
        if idx.videos.get(id).is_some_and(|e| e.expires_at <= now) {
            idx.videos.remove(id);
            return None;
        }
        idx.access_seq = idx.access_seq.saturating_add(1);
        let seq = idx.access_seq;
        idx.videos.get_mut(id).map(|e| {
            e.last_access_seq = seq;
            e.clone()
        })
    }
}

fn is_caller_key_active(s: &Shared, caller_key_id: &str) -> bool {
    !caller_key_id.is_empty() && s.config().api_keys.iter().any(|k| k.id == caller_key_id)
}

fn resolve_provider_routing(
    s: &Shared,
    plugin_id: &str,
    raw_provider_id: Option<String>,
    raw_pool: Option<String>,
) -> (String, String) {
    let snap = s.provider_models.snapshot(zenpie_x::now_unix_secs());
    let provider_id = raw_provider_id.unwrap_or_else(|| {
        snap.providers
            .iter()
            .find(|e| e.plugin_id == plugin_id && !e.provider_id.trim().is_empty())
            .map(|e| e.provider_id.clone())
            .unwrap_or_else(|| plugin_id.to_string())
    });
    let pool = raw_pool.unwrap_or_else(|| {
        snap.providers
            .iter()
            .find(|e| e.plugin_id == plugin_id && e.provider_id == provider_id)
            .map(|e| {
                let p = e.pool.trim();
                if p.is_empty() {
                    e.provider_id.clone()
                } else {
                    p.to_string()
                }
            })
            .unwrap_or_else(|| provider_id.clone())
    });
    (provider_id, pool)
}

fn ensure_array_field<'a>(obj: &'a mut Map<String, Value>, key: &str) -> &'a mut Vec<Value> {
    let val = obj
        .entry(key.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    if !val.is_array() {
        *val = Value::Array(Vec::new());
    }
    val.as_array_mut().expect("array field")
}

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
    let mut attempted_blobs = 0usize;
    let mut last_media_error: Option<String> = None;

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
            attempted_blobs += 1;
            let mime_raw = blob
                .get("mime_type")
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            let requested_inline = blob.get("inline").and_then(Value::as_bool).unwrap_or(true);
            let compact: String = data_b64
                .chars()
                .filter(|c| !c.is_ascii_whitespace())
                .collect();
            let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(&compact) else {
                tracing::warn!("Slot::Tools returned invalid base64 in zenpie/media_blobs");
                last_media_error = Some("failed to decode returned image base64 data".into());
                continue;
            };
            match s.media.store_blob(&decoded, mime_raw, caller_key_id, now) {
                Ok((id, token, clean_mime)) => {
                    let url = format!("{base}/v1/media/{id}?t={token}");
                    let inline = requested_inline
                        && decoded.len() <= s.media.inline_max_bytes.load(Ordering::Relaxed)
                        && is_inline_image_mime(&clean_mime);
                    if inline {
                        inline_image_blocks.push(
                            json!({"type": "image", "data": compact, "mimeType": clean_mime}),
                        );
                    }
                    appended_blob_urls.push(url.clone());
                    new_files.push(json!({"url": url, "mime_type": clean_mime, "inline": inline}));
                }
                Err(e) => {
                    tracing::warn!(error = %e, "failed to store media blob in ephemeral cache");
                    last_media_error = Some(e);
                }
            }
        }
    }

    let mut attempted_video = false;
    if let Some(Value::Object(vobj)) = raw_video {
        attempted_video = true;
        let raw_id = trim_field(&vobj, "id");
        let provider_plugin_id = trim_field(&vobj, "provider_plugin_id");
        let (provider_id, pool) = resolve_provider_routing(
            s,
            &provider_plugin_id,
            opt_trim_field(&vobj, "provider_id"),
            opt_trim_field(&vobj, "pool"),
        );
        let upstream_content_path = trim_field(&vobj, "upstream_content_path");
        let mime_type = opt_trim_field(&vobj, "mime_type").unwrap_or_else(|| "video/mp4".into());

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
                let signed_url = format!("{base}/v1/videos/{route_id}/content?t={token}");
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
                new_files
                    .push(json!({"url": signed_url, "mime_type": clean_mime, "inline": false}));
            }
            Err(e) => {
                tracing::warn!(error = %e, "failed to register video stream proxy route");
                last_media_error = Some(e);
            }
        }
    }

    let has_existing_files = root_obj
        .get("_meta")
        .and_then(|m| m.get(META_FILES))
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty());
    if (attempted_blobs > 0 || attempted_video) && new_files.is_empty() && !has_existing_files {
        let msg = last_media_error.unwrap_or_else(|| "failed to persist generated media".into());
        root_obj.insert("isError".into(), Value::Bool(true));
        root_obj.insert("content".into(), json!([{"type": "text", "text": msg}]));
        return;
    }

    if !new_files.is_empty()
        && let Some(meta_obj) = root_obj
            .entry("_meta".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
    {
        ensure_array_field(meta_obj, META_FILES).extend(new_files);
    }

    if !video_url_replacements.is_empty() || !appended_blob_urls.is_empty() {
        let blocks = ensure_array_field(root_obj, "content");
        for block in blocks.iter_mut() {
            if block.get("type").and_then(Value::as_str) == Some("text")
                && let Some(text) = block.get("text").and_then(Value::as_str)
                && let Some((from, to)) = video_url_replacements
                    .iter()
                    .find(|(f, _)| text.contains(f))
            {
                block["text"] = Value::String(text.replace(from, to));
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
    let Some((start_s, end_s)) = (!spec.contains(','))
        .then(|| spec.trim().split_once('-'))
        .flatten()
    else {
        return ByteRange::Unsatisfiable;
    };
    if total == 0 {
        return ByteRange::Unsatisfiable;
    }
    if start_s.is_empty() {
        return match end_s.parse::<u64>() {
            Ok(suffix) if suffix > 0 => ByteRange::Partial {
                start: total.saturating_sub(suffix),
                end: total - 1,
            },
            _ => ByteRange::Unsatisfiable,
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
    } else if let Ok(p) = end_s.parse::<u64>()
        && p >= start
    {
        p.min(total - 1)
    } else {
        return ByteRange::Unsatisfiable;
    };
    ByteRange::Partial { start, end }
}

fn set_header(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let Ok(v) = HeaderValue::from_str(value) {
        headers.insert(HeaderName::from_static(name), v);
    }
}

fn apply_common_media_headers(headers: &mut HeaderMap, mime_type: &str) {
    set_header(headers, "content-type", mime_type);
    set_header(headers, "x-content-type-options", "nosniff");
    set_header(headers, "cache-control", "private, no-store");
    set_header(headers, "accept-ranges", "bytes");
    if is_svg_mime(mime_type) {
        set_header(headers, "content-security-policy", SVG_SANDBOX_CSP);
    }
}

fn authorize_media_token(
    s: &Shared,
    kind: &str,
    id: &str,
    caller_key_id: &str,
    token: &str,
    now: u64,
) -> bool {
    s.media.verify_token(kind, id, caller_key_id, token, now)
        && is_caller_key_active(s, caller_key_id)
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
            match tokio::task::spawn_blocking(move || {
                let res = f.read(&mut buf[..want]);
                (f, buf, res)
            })
            .await
            {
                Ok((_, _, Ok(0))) => None,
                Ok((f, buf, Ok(n))) => Some((
                    Ok::<Bytes, std::io::Error>(Bytes::copy_from_slice(&buf[..n])),
                    (Some(f), rem - n as u64, buf),
                )),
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

fn range_header(headers: &HeaderMap) -> Option<String> {
    headers
        .get("range")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn check_media_params<'a>(id: &str, query: &'a MediaTokenQuery) -> Result<&'a str, StatusCode> {
    if !is_safe_segment(id) {
        return Err(StatusCode::BAD_REQUEST);
    }
    query.t.as_deref().ok_or(StatusCode::FORBIDDEN)
}

async fn get_media(
    State(s): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<MediaTokenQuery>,
    headers: HeaderMap,
) -> Response {
    let token = match check_media_params(&id, &query) {
        Ok(t) => t,
        Err(st) => return st.into_response(),
    };
    let now = s.now_ms() / 1000;
    let Some(entry) = s.media.lookup_blob(&id, now) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !authorize_media_token(&s, "media", &id, &entry.caller_key_id, token, now) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let path = entry.path.clone();
    let fallback_size = entry.size;
    let range_hdr = range_header(&headers);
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
            set_header(
                &mut resp_headers,
                "content-range",
                &format!("bytes */{total}"),
            );
            (StatusCode::RANGE_NOT_SATISFIABLE, resp_headers).into_response()
        }
        ByteRange::Partial { start, end } => {
            let len = end - start + 1;
            set_header(
                &mut resp_headers,
                "content-range",
                &format!("bytes {start}-{end}/{total}"),
            );
            set_header(&mut resp_headers, "content-length", &len.to_string());
            (
                StatusCode::PARTIAL_CONTENT,
                resp_headers,
                stream_file_range(file, len),
            )
                .into_response()
        }
        ByteRange::Full => {
            set_header(&mut resp_headers, "content-length", &total.to_string());
            (StatusCode::OK, resp_headers, stream_file_range(file, total)).into_response()
        }
    }
}

const ALLOWED_VIDEO_HEADERS: &[&str] = &[
    "content-type",
    "content-length",
    "content-range",
    "accept-ranges",
    "etag",
    "last-modified",
];

fn finalize_video_headers(resp_headers: &mut HeaderMap, default_mime: &str) {
    if !resp_headers.contains_key("content-type") {
        set_header(resp_headers, "content-type", default_mime);
    }
    set_header(resp_headers, "x-content-type-options", "nosniff");
    set_header(resp_headers, "cache-control", "private, no-store");
}

fn b64_header(name: &str, val: &[u8]) -> Value {
    json!({"name": name, "value": base64::engine::general_purpose::STANDARD.encode(val)})
}

fn validate_redirect_url(url: &reqwest::Url) -> bool {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(raw_host) = url.host_str() else {
        return false;
    };
    let host = raw_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() || host == "localhost" || host.ends_with(".localhost") || host.contains('%')
    {
        return false;
    }
    host.parse::<std::net::IpAddr>()
        .map_or(true, zenpie_core::net::public_destination)
}

async fn follow_video_redirects(
    s: &Shared,
    entry: &VideoRouteEntry,
    first_location: &str,
    range_hdr: Option<&str>,
) -> Option<Response> {
    let mut current = reqwest::Url::parse(first_location.trim()).ok()?;
    let cfg = s.config();
    let nc = s.network.read().ok().map(|g| g.clone());
    let resolved_proxy = nc.as_ref().and_then(|n| {
        let t = n.select_target(zenpie_x::proxy::ProxyScope::Inference {
            agent_id: None,
            plugin_id: &entry.provider_plugin_id,
            provider_id: Some(&entry.provider_id),
        });
        (!t.is_inherit()).then(|| n.resolve_target(&t))
    });
    let net_cfg = zenpie_core::net::NetConfig {
        proxy: cfg.net.proxy.clone(),
        network: nc,
        no_proxy: resolved_proxy.as_ref().is_some_and(|p| p.is_direct()),
        resolved_proxy,
        max_redirects: 0,
        ..zenpie_core::net::NetConfig::default()
    };
    let client = zenpie_core::net::plugin_http_client(&net_cfg, true).ok()?;
    for _ in 0..3 {
        if !validate_redirect_url(&current) {
            return None;
        }
        let mut req = client
            .get(current.clone())
            .header("accept", format!("{}, */*", entry.mime_type));
        if let Some(r) = range_hdr {
            req = req.header("range", r);
        }
        let resp = req.timeout(REQUEST_BUDGET).send().await.ok()?;
        let st = resp.status();
        if st.is_redirection() {
            let loc = resp.headers().get("location")?.to_str().ok()?;
            current = current.join(loc.trim()).ok()?;
            continue;
        }
        let mut resp_headers = HeaderMap::new();
        for (name, val) in resp.headers() {
            if ALLOWED_VIDEO_HEADERS
                .iter()
                .any(|a| a.eq_ignore_ascii_case(name.as_str()))
            {
                resp_headers.insert(name.clone(), val.clone());
            }
        }
        finalize_video_headers(&mut resp_headers, &entry.mime_type);
        let body_stream = stream::unfold(resp, |mut r| async move {
            match r.chunk().await {
                Ok(Some(chunk)) => Some((Ok::<Bytes, std::io::Error>(chunk), r)),
                Ok(None) => None,
                Err(e) => Some((Err(std::io::Error::other(e.to_string())), r)),
            }
        });
        return Some((st, resp_headers, AxumBody::from_stream(body_stream)).into_response());
    }
    None
}

async fn get_video_content(
    State(s): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<MediaTokenQuery>,
    headers: HeaderMap,
) -> Response {
    let token = match check_media_params(&id, &query) {
        Ok(t) => t,
        Err(st) => return st.into_response(),
    };
    let now = s.now_ms() / 1000;
    let Some(entry) = s.media.lookup_video(&id, now) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !authorize_media_token(&s, "video", &id, &entry.caller_key_id, token, now) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !s.loader.has_slot(&entry.provider_plugin_id, Slot::Provider) {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let Ok(plugin) = s.loader.plugin(&entry.provider_plugin_id).await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };

    let range_hdr = range_header(&headers);
    let mut req_headers = vec![b64_header(
        "accept",
        format!("{}, */*", entry.mime_type).as_bytes(),
    )];
    if let Some(ref range) = range_hdr {
        req_headers.push(b64_header("range", range.as_bytes()));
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
            zenpie_x::json::to_vec(&json!({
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

    if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
        let loc_map =
            decode_wire_headers_where(resp.get("headers"), |n| n.eq_ignore_ascii_case("location"));
        let Some(loc) = loc_map.get("location").and_then(|v| v.to_str().ok()) else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        drop((upstream_body, out));
        return follow_video_redirects(&s, &entry, loc, range_hdr.as_deref())
            .await
            .unwrap_or_else(|| StatusCode::BAD_GATEWAY.into_response());
    }

    let mut resp_headers = decode_wire_headers_where(resp.get("headers"), |name| {
        ALLOWED_VIDEO_HEADERS
            .iter()
            .any(|a| a.eq_ignore_ascii_case(name))
    });
    finalize_video_headers(&mut resp_headers, &entry.mime_type);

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

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/v1/media/{id}", get(get_media))
        .route("/v1/videos/{id}/content", get(get_video_content))
}

#[cfg(test)]
mod tests;
