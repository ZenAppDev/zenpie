use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::gateway::Query;
use axum::Router;
use axum::body::{Body as AxumBody, Bytes};
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use deser::Deserialize;
use futures_util::stream;
use zenpie_host::Slot;
use zenpie_host::wasm::{Body, unwrap_result};
use zenpie_x::json::{Map, Value, json};

use super::Shared;
use super::inference::REQUEST_BUDGET;
use super::pipeline::decode_wire_headers_where;

const MEDIA_TTL_SECS: u64 = 60 * 60;
const MEDIA_MAX_BYTES: u64 = 256 * 1024 * 1024;
const INLINE_IMAGE_MAX_BYTES: usize = 5 * 1024 * 1024;
const MAX_VIDEO_ROUTES: usize = 512;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const SVG_SANDBOX_CSP: &str =
    "sandbox; default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'";
const META_MEDIA_BLOBS: &str = "zenpie/media_blobs";
const META_FILES: &str = "zenpie/files";
const META_VIDEO_STREAM: &str = "zenpie/video_stream";
const ALLOWED_VIDEO_HEADERS: &[&str] = &[
    "content-type",
    "content-length",
    "content-range",
    "accept-ranges",
    "etag",
    "last-modified",
];

#[derive(Debug, Clone)]
struct EntryMeta {
    mime_type: String,
    caller_key_id: String,
    expires_at: u64,
    last_access_seq: u64,
}

#[derive(Debug, Clone)]
struct BlobEntry {
    meta: EntryMeta,
    path: PathBuf,
    size: u64,
}

#[derive(Debug, Clone)]
struct VideoRouteEntry {
    meta: EntryMeta,
    provider_plugin_id: String,
    provider_id: String,
    pool: String,
    upstream_content_path: String,
}

#[derive(Debug, Default)]
struct MediaIndex {
    blobs: BTreeMap<String, BlobEntry>,
    videos: BTreeMap<String, VideoRouteEntry>,
    total_bytes: u64,
    access_seq: u64,
}

impl MediaIndex {
    fn next_seq(&mut self) -> u64 {
        self.access_seq = self.access_seq.saturating_add(1);
        self.access_seq
    }
}

fn oldest_key<V>(map: &BTreeMap<String, V>, meta: fn(&V) -> &EntryMeta) -> Option<String> {
    map.iter()
        .min_by_key(|(_, e)| meta(e).last_access_seq)
        .map(|(k, _)| k.clone())
}

#[derive(Debug)]
pub(crate) struct MediaStore {
    root: PathBuf,
    secret: [u8; 32],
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

fn fill_random(buf: &mut [u8], tag: &str) {
    if zenpie_x::crypto::random_bytes(buf).is_err() {
        let seed = format!("{tag}-{}-{}", zenpie_x::now_unix_ms(), std::process::id());
        let digest = zenpie_x::crypto::sha256(seed.as_bytes());
        let n = buf.len().min(digest.len());
        buf[..n].copy_from_slice(&digest[..n]);
    }
}

fn random_hex_16() -> String {
    let mut buf = [0u8; 16];
    fill_random(&mut buf, "zenpie-media");
    zenpie_x::crypto::hex_lower(&buf)
}

fn opt_trim<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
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
        && inner.split('/').all(|seg| !seg.is_empty() && seg != ".")
}

impl MediaStore {
    pub(crate) fn open(cache_dir: &Path) -> Self {
        let root = cache_dir.join("media");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&root);
        let mut secret = [0u8; 32];
        fill_random(&mut secret, "zenpie-media-secret");
        Self {
            root,
            secret,
            index: Mutex::new(MediaIndex::default()),
        }
    }

    pub(crate) fn clear(&self) {
        let mut idx = crate::gateway::lock(&self.index);
        idx.blobs.clear();
        idx.videos.clear();
        idx.total_bytes = 0;
        drop(idx);
        let _ = std::fs::remove_dir_all(&self.root);
    }

    fn token_sig(&self, kind: &str, id: &str, key_id: &str, exp: u64) -> String {
        let msg = format!("{kind}\n{id}\n{key_id}\n{exp}");
        zenpie_x::crypto::hex_lower(&zenpie_x::crypto::hmac_sha256(&self.secret, msg.as_bytes()))
    }

    fn sign(&self, kind: &str, id: &str, key_id: &str, exp: u64) -> String {
        format!("{exp}.{}", self.token_sig(kind, id, key_id, exp))
    }

    fn verify(&self, kind: &str, id: &str, key_id: &str, token: &str, now: u64) -> bool {
        let Some((exp_s, sig)) = token.trim().split_once('.') else {
            return false;
        };
        let Ok(exp) = exp_s.parse::<u64>() else {
            return false;
        };
        now <= exp
            && sig.len() == 64
            && zenpie_x::crypto::constant_time_eq(
                sig.as_bytes(),
                self.token_sig(kind, id, key_id, exp).as_bytes(),
            )
    }

    async fn store_blob(
        &self,
        data: Vec<u8>,
        mime_type: &str,
        caller_key_id: &str,
        now: u64,
    ) -> Result<(String, String, String), String> {
        let size = data.len() as u64;
        if size > MEDIA_MAX_BYTES {
            return Err(format!(
                "media blob ({size} bytes) exceeds ephemeral cache limit ({MEDIA_MAX_BYTES} bytes)"
            ));
        }
        let mime = sanitize_mime_type(mime_type, "application/octet-stream");
        let id = random_hex_16();
        let root = self.root.clone();
        let path = root.join(format!("{id}.bin"));
        let write_path = path.clone();
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&root)
                .map_err(|e| format!("failed to prepare media cache dir: {e}"))?;
            std::fs::write(&write_path, &data)
                .map_err(|e| format!("failed to persist media blob: {e}"))
        })
        .await
        .map_err(|e| format!("failed to persist media blob: {e}"))??;
        let exp = now.saturating_add(MEDIA_TTL_SECS);
        let evicted = {
            let mut idx = crate::gateway::lock(&self.index);
            let (mut removed, mut freed) = (Vec::new(), 0u64);
            idx.blobs.retain(|_, e| {
                let keep = e.meta.expires_at > now;
                if !keep {
                    freed = freed.saturating_add(e.size);
                    removed.push(e.path.clone());
                }
                keep
            });
            idx.total_bytes = idx.total_bytes.saturating_sub(freed);
            while idx.total_bytes.saturating_add(size) > MEDIA_MAX_BYTES {
                let Some(k) = oldest_key(&idx.blobs, |e| &e.meta) else {
                    break;
                };
                if let Some(e) = idx.blobs.remove(&k) {
                    idx.total_bytes = idx.total_bytes.saturating_sub(e.size);
                    removed.push(e.path);
                }
            }
            let seq = idx.next_seq();
            idx.total_bytes = idx.total_bytes.saturating_add(size);
            let meta = EntryMeta {
                mime_type: mime.clone(),
                caller_key_id: caller_key_id.to_string(),
                expires_at: exp,
                last_access_seq: seq,
            };
            idx.blobs.insert(id.clone(), BlobEntry { meta, path, size });
            removed
        };
        if !evicted.is_empty() {
            tokio::task::spawn_blocking(move || {
                for p in evicted {
                    let _ = std::fs::remove_file(p);
                }
            });
        }
        Ok((
            id.clone(),
            self.sign("media", &id, caller_key_id, exp),
            mime,
        ))
    }

    fn register_video(
        &self,
        raw_id: &str,
        route: (&str, &str, &str),
        upstream_path: &str,
        mime_type: &str,
        caller_key_id: &str,
        now: u64,
    ) -> Result<(String, String, String), String> {
        let (plugin_id, provider_id, pool) = route;
        if !is_safe_video_content_path(upstream_path) {
            return Err("invalid upstream_content_path for video stream".into());
        }
        if !is_safe_segment(plugin_id) || !is_safe_segment(provider_id) {
            return Err("missing or invalid provider routing metadata for video stream".into());
        }
        let id = if is_safe_segment(raw_id) {
            raw_id.to_string()
        } else {
            random_hex_16()
        };
        let mime = sanitize_mime_type(mime_type, "video/mp4");
        let exp = now.saturating_add(MEDIA_TTL_SECS);
        let pool = if pool.is_empty() { provider_id } else { pool };
        {
            let mut idx = crate::gateway::lock(&self.index);
            idx.videos.retain(|_, v| v.meta.expires_at > now);
            while idx.videos.len() >= MAX_VIDEO_ROUTES && !idx.videos.contains_key(&id) {
                let Some(k) = oldest_key(&idx.videos, |e| &e.meta) else {
                    break;
                };
                idx.videos.remove(&k);
            }
            let seq = idx.next_seq();
            let meta = EntryMeta {
                mime_type: mime.clone(),
                caller_key_id: caller_key_id.to_string(),
                expires_at: exp,
                last_access_seq: seq,
            };
            idx.videos.insert(
                id.clone(),
                VideoRouteEntry {
                    meta,
                    provider_plugin_id: plugin_id.to_string(),
                    provider_id: provider_id.to_string(),
                    pool: pool.to_string(),
                    upstream_content_path: upstream_path.to_string(),
                },
            );
        }
        Ok((
            id.clone(),
            self.sign("video", &id, caller_key_id, exp),
            mime,
        ))
    }

    fn verify_and_lookup_blob(
        &self,
        s: &Shared,
        id: &str,
        tok: &str,
        now: u64,
    ) -> Result<BlobEntry, StatusCode> {
        let Some((exp_s, sig)) = tok.trim().split_once('.') else {
            return Err(StatusCode::FORBIDDEN);
        };
        let Ok(exp) = exp_s.parse::<u64>() else {
            return Err(StatusCode::FORBIDDEN);
        };
        if now > exp || sig.len() != 64 {
            return Err(StatusCode::FORBIDDEN);
        }
        let cfg = s.config();
        let (result, expired_path) = {
            let mut idx = crate::gateway::lock(&self.index);
            if idx.blobs.get(id).is_some_and(|e| e.meta.expires_at <= now) {
                let removed = idx.blobs.remove(id);
                let path = removed.map(|r| {
                    idx.total_bytes = idx.total_bytes.saturating_sub(r.size);
                    r.path
                });
                (Err(StatusCode::FORBIDDEN), path)
            } else if let Some(entry) = idx.blobs.get(id)
                && !entry.meta.caller_key_id.is_empty()
                && self.verify("media", id, &entry.meta.caller_key_id, tok, now)
                && cfg
                    .api_keys
                    .iter()
                    .any(|k| k.id == entry.meta.caller_key_id)
            {
                let seq = idx.next_seq();
                let entry = idx.blobs.get_mut(id).expect("checked");
                entry.meta.last_access_seq = seq;
                (Ok(entry.clone()), None)
            } else {
                (Err(StatusCode::FORBIDDEN), None)
            }
        };
        if let Some(path) = expired_path {
            tokio::task::spawn_blocking(move || {
                let _ = std::fs::remove_file(path);
            });
        }
        result
    }

    fn verify_and_lookup_video(
        &self,
        s: &Shared,
        id: &str,
        tok: &str,
        now: u64,
    ) -> Result<VideoRouteEntry, StatusCode> {
        let Some((exp_s, sig)) = tok.trim().split_once('.') else {
            return Err(StatusCode::FORBIDDEN);
        };
        let Ok(exp) = exp_s.parse::<u64>() else {
            return Err(StatusCode::FORBIDDEN);
        };
        if now > exp || sig.len() != 64 {
            return Err(StatusCode::FORBIDDEN);
        }
        let cfg = s.config();
        let mut idx = crate::gateway::lock(&self.index);
        if idx.videos.get(id).is_some_and(|e| e.meta.expires_at <= now) {
            idx.videos.remove(id);
            return Err(StatusCode::FORBIDDEN);
        }
        if let Some(entry) = idx.videos.get(id)
            && !entry.meta.caller_key_id.is_empty()
            && self.verify("video", id, &entry.meta.caller_key_id, tok, now)
            && cfg
                .api_keys
                .iter()
                .any(|k| k.id == entry.meta.caller_key_id)
        {
            let seq = idx.next_seq();
            let entry = idx.videos.get_mut(id).expect("checked");
            entry.meta.last_access_seq = seq;
            Ok(entry.clone())
        } else {
            Err(StatusCode::FORBIDDEN)
        }
    }
}

fn ensure_array_field<'a>(obj: &'a mut Map<String, Value>, key: &str) -> &'a mut Vec<Value> {
    let val = obj.entry(key).or_insert_with(|| json!([]));
    if !val.is_array() {
        *val = json!([]);
    }
    match val {
        Value::Array(arr) => arr,
        _ => unreachable!(),
    }
}

pub(crate) async fn rewrite_tool_media_result(
    s: &Shared,
    caller_key_id: &str,
    base_url: &str,
    result: &mut Value,
) {
    let Some(root_obj) = result.as_object_mut() else {
        return;
    };
    let Some(meta_obj) = root_obj.get_mut("_meta").and_then(Value::as_object_mut) else {
        return;
    };
    if !meta_obj.contains_key(META_MEDIA_BLOBS) && !meta_obj.contains_key(META_VIDEO_STREAM) {
        return;
    }
    let (raw_blobs, raw_video) = (
        meta_obj.remove(META_MEDIA_BLOBS),
        meta_obj.remove(META_VIDEO_STREAM),
    );
    let now = s.now_ms() / 1000;
    let base = base_url.trim().trim_end_matches('/');
    let (mut new_files, mut inline_blocks, mut blob_urls, mut replacements) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut attempted, mut last_error) = (false, None::<String>);

    if let Some(Value::Array(blobs)) = raw_blobs {
        for blob in blobs {
            let Some(data_b64) = blob.as_object().and_then(|o| opt_trim(o, "data_b64")) else {
                continue;
            };
            attempted = true;
            let mime_raw = blob
                .get("mime_type")
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            let want_inline = blob.get("inline").and_then(Value::as_bool).unwrap_or(true);
            let compact: String = data_b64
                .chars()
                .filter(|c| !c.is_ascii_whitespace())
                .collect();
            let Ok(decoded) = zenpie_x::base64::decode_standard(&compact) else {
                tracing::warn!("Slot::Tools returned invalid base64 in zenpie/media_blobs");
                last_error = Some("failed to decode returned image base64 data".into());
                continue;
            };
            let decoded_len = decoded.len();
            match s
                .media
                .store_blob(decoded, mime_raw, caller_key_id, now)
                .await
            {
                Ok((id, token, mime)) => {
                    let url = format!("{base}/v1/media/{id}?t={token}");
                    let inline = want_inline
                        && decoded_len <= INLINE_IMAGE_MAX_BYTES
                        && is_inline_image_mime(&mime);
                    if inline {
                        inline_blocks
                            .push(json!({"type": "image", "data": compact, "mimeType": mime}));
                    }
                    blob_urls.push(url.clone());
                    new_files.push(json!({"url": url, "mime_type": mime, "inline": inline}));
                }
                Err(e) => {
                    tracing::warn!(error = %e, "failed to store media blob in ephemeral cache");
                    last_error = Some(e);
                }
            }
        }
    }

    if let Some(Value::Object(vobj)) = raw_video {
        attempted = true;
        let raw_id = opt_trim(&vobj, "id").unwrap_or_default();
        let plugin_id = opt_trim(&vobj, "provider_plugin_id").unwrap_or_default();
        let (provider_id, pool) = s.provider_models.resolve_provider_and_pool(
            plugin_id,
            opt_trim(&vobj, "provider_id").map(str::to_string),
            opt_trim(&vobj, "pool").map(str::to_string),
        );
        let upstream = opt_trim(&vobj, "upstream_content_path").unwrap_or_default();
        let mime_raw = opt_trim(&vobj, "mime_type").unwrap_or("video/mp4");
        match s.media.register_video(
            raw_id,
            (plugin_id, &provider_id, &pool),
            upstream,
            mime_raw,
            caller_key_id,
            now,
        ) {
            Ok((route_id, token, mime)) => {
                let signed = format!("{base}/v1/videos/{route_id}/content?t={token}");
                if !raw_id.is_empty() {
                    let rel = format!("/v1/videos/{raw_id}/content");
                    if !base.is_empty() {
                        replacements.push((format!("{base}{rel}"), signed.clone()));
                    }
                    replacements.push((rel, signed.clone()));
                }
                if !upstream.is_empty() {
                    replacements.push((upstream.to_string(), signed.clone()));
                }
                new_files.push(json!({"url": signed, "mime_type": mime, "inline": false}));
            }
            Err(e) => {
                tracing::warn!(error = %e, "failed to register video stream proxy route");
                last_error = Some(e);
            }
        }
    }

    let has_existing_files = root_obj
        .get("_meta")
        .and_then(|m| m.get(META_FILES))
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    if attempted && new_files.is_empty() && !has_existing_files {
        let msg = last_error.unwrap_or_else(|| "failed to persist generated media".into());
        root_obj.insert("isError".into(), Value::Bool(true));
        root_obj.insert("content".into(), json!([{"type": "text", "text": msg}]));
        return;
    }
    if !new_files.is_empty()
        && let Some(meta_obj) = root_obj
            .entry("_meta")
            .or_insert_with(|| json!({}))
            .as_object_mut()
    {
        ensure_array_field(meta_obj, META_FILES).extend(new_files);
    }
    if !replacements.is_empty() || !blob_urls.is_empty() {
        let blocks = ensure_array_field(root_obj, "content");
        for block in blocks.iter_mut() {
            if block.get("type").and_then(Value::as_str) == Some("text")
                && let Some(text) = block.get("text").and_then(Value::as_str)
                && let Some((from, to)) = replacements.iter().find(|(f, _)| text.contains(f))
            {
                block["text"] = Value::String(text.replace(from, to));
            }
        }
        if !blob_urls.is_empty() {
            let lines = blob_urls
                .iter()
                .map(|u| format!("- {u}"))
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(first) = blocks
                .iter_mut()
                .find(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            {
                let prev = first
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let sep = if prev.is_empty() || prev.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                first["text"] = Value::String(format!("{prev}{sep}{lines}"));
            } else {
                blocks.push(json!({"type": "text", "text": lines}));
            }
        }
        blocks.extend(inline_blocks);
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
    let t = raw.trim();
    let Some(spec) = t
        .strip_prefix("bytes=")
        .or_else(|| t.strip_prefix("BYTES="))
    else {
        return ByteRange::Full;
    };
    let Some((s, e)) = (!spec.contains(',') && total > 0)
        .then(|| spec.trim().split_once('-'))
        .flatten()
    else {
        return ByteRange::Unsatisfiable;
    };
    if s.is_empty() {
        return match e.parse::<u64>() {
            Ok(suffix) if suffix > 0 => ByteRange::Partial {
                start: total.saturating_sub(suffix),
                end: total - 1,
            },
            _ => ByteRange::Unsatisfiable,
        };
    }
    let Ok(start) = s.parse::<u64>() else {
        return ByteRange::Unsatisfiable;
    };
    if start >= total {
        return ByteRange::Unsatisfiable;
    }
    let end = if e.is_empty() {
        total - 1
    } else if let Ok(p) = e.parse::<u64>()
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

fn apply_media_headers(headers: &mut HeaderMap, mime_type: &str, is_blob: bool) {
    if is_blob || !headers.contains_key("content-type") {
        set_header(headers, "content-type", mime_type);
    }
    set_header(headers, "x-content-type-options", "nosniff");
    set_header(headers, "cache-control", "private, no-store");
    if is_blob {
        set_header(headers, "accept-ranges", "bytes");
        if is_svg_mime(mime_type) {
            set_header(headers, "content-security-policy", SVG_SANDBOX_CSP);
        }
    }
}

fn is_allowed_video_header(name: &str) -> bool {
    ALLOWED_VIDEO_HEADERS
        .iter()
        .any(|a| a.eq_ignore_ascii_case(name))
}

fn validate_media_request<'a>(id: &str, query: &'a MediaTokenQuery) -> Result<&'a str, Response> {
    if !is_safe_segment(id) {
        return Err(StatusCode::BAD_REQUEST.into_response());
    }
    query
        .t
        .as_deref()
        .ok_or_else(|| StatusCode::FORBIDDEN.into_response())
}

fn video_response(
    status: StatusCode,
    mut headers: HeaderMap,
    mime: &str,
    body: AxumBody,
) -> Response {
    apply_media_headers(&mut headers, mime, false);
    (status, headers, body).into_response()
}

fn range_header(headers: &HeaderMap) -> Option<String> {
    headers
        .get("range")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn video_scope(entry: &VideoRouteEntry) -> zenpie_x::proxy::ProxyScope<'_> {
    zenpie_x::proxy::ProxyScope::Inference {
        agent_id: None,
        plugin_id: &entry.provider_plugin_id,
        provider_id: Some(&entry.provider_id),
    }
}

fn stream_file_range(file: std::fs::File, remaining: u64) -> AxumBody {
    AxumBody::from_stream(stream::unfold(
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
    ))
}

async fn get_media(
    State(s): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<MediaTokenQuery>,
    headers: HeaderMap,
) -> Response {
    let tok = match validate_media_request(&id, &query) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let now = s.now_ms() / 1000;
    let entry = match s.media.verify_and_lookup_blob(&s, &id, tok, now) {
        Ok(e) => e,
        Err(st) => return st.into_response(),
    };
    let (path, fallback_size, range_hdr) = (entry.path.clone(), entry.size, range_header(&headers));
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
    apply_media_headers(&mut resp_headers, &entry.meta.mime_type, true);
    let (status, len) = match range {
        ByteRange::Unsatisfiable => {
            set_header(
                &mut resp_headers,
                "content-range",
                &format!("bytes */{total}"),
            );
            return (StatusCode::RANGE_NOT_SATISFIABLE, resp_headers).into_response();
        }
        ByteRange::Partial { start, end } => {
            let cr = format!("bytes {start}-{end}/{total}");
            set_header(&mut resp_headers, "content-range", &cr);
            (StatusCode::PARTIAL_CONTENT, end - start + 1)
        }
        ByteRange::Full => (StatusCode::OK, total),
    };
    set_header(&mut resp_headers, "content-length", &len.to_string());
    (status, resp_headers, stream_file_range(file, len)).into_response()
}

fn validate_redirect_url(url: &zenpie_x::url::Url) -> bool {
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
    let mut current = zenpie_x::url::Url::parse(first_location.trim()).ok()?;
    let cfg = s.config();
    let nc = Some((**s.network.load()).clone());
    let resolved_proxy = nc.as_ref().and_then(|n| {
        let t = n.select_target(video_scope(entry));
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
    let accept = format!("{}, */*", entry.meta.mime_type);
    for _ in 0..3 {
        if !validate_redirect_url(&current) {
            return None;
        }
        let mut req = client.get(current.clone()).header("accept", &accept);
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
        let resp_headers: HeaderMap = resp
            .headers()
            .iter()
            .filter(|(n, _)| is_allowed_video_header(n.as_str()))
            .map(|(n, v)| (n.clone(), v.clone()))
            .collect();
        let body = AxumBody::from_stream(stream::unfold(resp, |mut r| async move {
            match r.chunk().await {
                Ok(Some(chunk)) => Some((Ok::<Bytes, std::io::Error>(chunk), r)),
                Ok(None) => None,
                Err(e) => Some((Err(std::io::Error::other(e.to_string())), r)),
            }
        }));
        return Some(video_response(
            st,
            resp_headers,
            &entry.meta.mime_type,
            body,
        ));
    }
    None
}

async fn get_video_content(
    State(s): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<MediaTokenQuery>,
    headers: HeaderMap,
) -> Response {
    let tok = match validate_media_request(&id, &query) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let now = s.now_ms() / 1000;
    let entry = match s.media.verify_and_lookup_video(&s, &id, tok, now) {
        Ok(e) => e,
        Err(st) => return st.into_response(),
    };
    if !s.loader.has_slot(&entry.provider_plugin_id, Slot::Provider) {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let Ok(plugin) = s.loader.plugin(&entry.provider_plugin_id).await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let range_hdr = range_header(&headers);
    let b64_hdr = |n: &str, v: &str| json!({"name": n, "value": zenpie_x::base64::encode_standard(v.as_bytes())});
    let mut req_headers = vec![b64_hdr("accept", &format!("{}, */*", entry.meta.mime_type))];
    if let Some(ref range) = range_hdr {
        req_headers.push(b64_hdr("range", range));
    }
    let (provider_id, pool, upstream_path) = (
        entry.provider_id.clone(),
        entry.pool.clone(),
        entry.upstream_content_path.clone(),
    );
    let call_ctx = s.call_ctx_for_scope(REQUEST_BUDGET, video_scope(&entry));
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
    let raw_status = resp.get("status").and_then(Value::as_u64).unwrap_or(502) as u16;
    let status = StatusCode::from_u16(raw_status).unwrap_or(StatusCode::BAD_GATEWAY);
    let handle = resp.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;
    let upstream_body = out.take_body(handle).unwrap_or_else(Body::empty);
    if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
        let loc_map =
            decode_wire_headers_where(resp.get("headers"), &|n| n.eq_ignore_ascii_case("location"));
        let Some(loc) = loc_map.get("location").and_then(|v| v.to_str().ok()) else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        drop((upstream_body, out));
        return follow_video_redirects(&s, &entry, loc, range_hdr.as_deref())
            .await
            .unwrap_or_else(|| StatusCode::BAD_GATEWAY.into_response());
    }
    let resp_headers = decode_wire_headers_where(resp.get("headers"), &is_allowed_video_header);
    let body = AxumBody::from_stream(stream::unfold(
        (upstream_body, out),
        |(mut body, hold)| async move {
            match body.next_chunk().await {
                Some(Ok(chunk)) => Some((Ok::<Bytes, std::io::Error>(chunk), (body, hold))),
                Some(Err(e)) => {
                    let err = std::io::Error::other(e.to_string());
                    Some((Err(err), (Body::empty(), hold)))
                }
                None => None,
            }
        },
    ));
    video_response(status, resp_headers, &entry.meta.mime_type, body)
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/v1/media/{id}", get(get_media))
        .route("/v1/videos/{id}/content", get(get_video_content))
}
