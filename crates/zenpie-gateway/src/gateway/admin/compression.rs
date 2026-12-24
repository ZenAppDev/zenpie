use std::io::Write;

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::HeaderValue;
use axum::http::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, VARY};
use axum::middleware::Next;
use axum::response::Response;
use flate2::Compression;
use flate2::write::GzEncoder;

const MIN_COMPRESS_BYTES: usize = 1024;
const BLOCKING_COMPRESS_BYTES: usize = 16 * 1024;
const MAX_COMPRESS_BYTES: usize = 32 * 1024 * 1024;

fn accepts_gzip(req: &Request) -> bool {
    req.headers()
        .get_all(ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|raw| {
            raw.split(',').any(|part| {
                let mut segs = part.split(';');
                let enc = segs.next().map(str::trim).unwrap_or("");
                if !enc.eq_ignore_ascii_case("gzip") {
                    return false;
                }
                !segs.any(|p| {
                    let p = p.trim();
                    p.starts_with("q=0")
                        && p.trim_start_matches("q=").parse::<f32>().ok() == Some(0.0)
                })
            })
        })
}

pub(super) async fn gzip_response(req: Request, next: Next) -> Response {
    let want_gzip = accepts_gzip(&req);
    let resp = next.run(req).await;
    if !want_gzip || !resp.status().is_success() {
        return resp;
    }
    if resp.headers().contains_key(CONTENT_ENCODING) {
        return resp;
    }
    let is_sse = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
    if is_sse {
        return resp;
    }
    let (mut parts, body) = resp.into_parts();
    let Ok(bytes) = to_bytes(body, MAX_COMPRESS_BYTES).await else {
        return Response::from_parts(parts, Body::empty());
    };
    if bytes.len() < MIN_COMPRESS_BYTES {
        return Response::from_parts(parts, Body::from(bytes));
    }
    let compress = |input: &[u8]| -> Option<Vec<u8>> {
        let mut encoder = GzEncoder::new(Vec::with_capacity(input.len() / 2), Compression::fast());
        encoder.write_all(input).ok()?;
        let out = encoder.finish().ok()?;
        (out.len() < input.len()).then_some(out)
    };
    let compressed = if bytes.len() > BLOCKING_COMPRESS_BYTES {
        let owned = bytes.clone();
        match tokio::task::spawn_blocking(move || compress(&owned)).await {
            Ok(Some(c)) => c,
            _ => return Response::from_parts(parts, Body::from(bytes)),
        }
    } else {
        match compress(&bytes) {
            Some(c) => c,
            None => return Response::from_parts(parts, Body::from(bytes)),
        }
    };
    parts.headers.remove(CONTENT_LENGTH);
    parts
        .headers
        .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    parts
        .headers
        .insert(VARY, HeaderValue::from_static("accept-encoding"));
    Response::from_parts(parts, Body::from(compressed))
}
