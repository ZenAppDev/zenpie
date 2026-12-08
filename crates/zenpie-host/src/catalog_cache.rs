//! MCP 与 Skills 黄页共用的磁盘 SWR 缓存（11 §4.2）。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use reqwest::{Client, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::discovery::{DiscoveryError, SWR_SYNC_TIMEOUT};
use crate::single_flight::SingleFlight;

/// 查询结果的 Fresh TTL。
pub const SEARCH_TTL: u64 = 15 * 60;
/// 条目详情的 Fresh TTL。
pub const DETAIL_TTL: u64 = 60 * 60;
const MAX_METADATA: usize = 2 * 1024 * 1024;
const MAX_CACHE: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Entry {
    body: Option<Value>,
    etag: Option<String>,
    fetched_at: u64,
    retry_at: u64,
}

/// 当前查询缓存与最近同步状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogSnapshot<T> {
    /// 已成功校验的元数据。
    pub data: T,
    /// 最近成功同步时间（Unix 秒）。
    pub fetched_at: u64,
    /// 缓存已超过 Fresh TTL。
    pub stale: bool,
    /// 刷新失败时回退至缓存。
    pub offline: bool,
}

/// 一个宿主拥有一个黄页缓存目录。缓存键取规范化请求 URL 的 SHA-256。
#[derive(Debug)]
pub struct CatalogCache {
    dir: PathBuf,
    flight: SingleFlight<(Entry, bool)>,
    disk: Mutex<()>,
}

impl CatalogCache {
    /// 打开可重建缓存目录。
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            flight: SingleFlight::default(),
            disk: Mutex::new(()),
        }
    }

    fn path(&self, url: &Url) -> PathBuf {
        self.dir.join(format!(
            "{}.json",
            crate::package::sha256_hex(url.as_str().as_bytes())
        ))
    }

    fn load(&self, path: &Path) -> Entry {
        let _guard = self
            .disk
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = zenpie_x::load_cache_json(path).unwrap_or_default();
        if let Ok(file) = std::fs::File::options().write(true).open(path) {
            let _ = file.set_modified(std::time::SystemTime::now());
        }
        entry
    }

    fn save(&self, path: &Path, entry: &Entry) {
        let _guard = self
            .disk
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(bytes) = serde_json::to_vec(entry) else {
            return;
        };
        if zenpie_x::atomic_write(path, &bytes).is_err() {
            return;
        }
        let Ok(files) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let mut files: Vec<_> =
            files
                .flatten()
                .filter_map(|file| {
                    let path = file.path();
                    let meta = file.metadata().ok()?;
                    (meta.is_file() && path.extension().is_some_and(|ext| ext == "json"))
                        .then_some((meta.modified().ok()?, meta.len(), path))
                })
                .collect();
        files.sort_unstable();
        let mut total = files.iter().map(|(_, size, _)| size).sum::<u64>();
        for (_, size, old) in files {
            if total <= MAX_CACHE {
                break;
            }
            if old != path && std::fs::remove_file(old).is_ok() {
                total -= size
            }
        }
    }

    /// 只读本地快照，供界面在启动刷新前显示。
    pub fn read<T>(
        &self,
        url: &Url,
        ttl: u64,
        parse: impl Fn(&Value) -> Result<T, DiscoveryError>,
    ) -> Option<CatalogSnapshot<T>> {
        let entry = self.load(&self.path(url));
        Some(snapshot(
            &entry,
            ttl,
            false,
            parse(entry.body.as_ref()?).ok()?,
        ))
    }

    /// Fresh TTL 内零网络，过期时按请求键合并条件请求，失败时回退到已校验的缓存。
    pub async fn sync<T>(
        &self,
        client: &Client,
        url: &Url,
        ttl: u64,
        force: bool,
        parse: impl Fn(&Value) -> Result<T, DiscoveryError>,
    ) -> Result<CatalogSnapshot<T>, DiscoveryError> {
        let path = self.path(url);
        let (entry, offline) = self
            .flight
            .run(
                url.as_str(),
                async {
                    let mut entry = self.load(&path);
                    let now = zenpie_x::now_unix_secs();
                    if entry.body.as_ref().is_some_and(|body| parse(body).is_err()) {
                        entry = Entry::default();
                    }
                    if entry.body.is_some() && !force && now.saturating_sub(entry.fetched_at) < ttl
                    {
                        return Ok((entry, false));
                    }
                    if now < entry.retry_at {
                        return if entry.body.is_some() {
                            Ok((entry, true))
                        } else {
                            Err(DiscoveryError::RateLimited {
                                status: 429,
                                reset_at: Some(entry.retry_at),
                            })
                        };
                    }
                    let mut request = client.get(url.clone()).timeout(SWR_SYNC_TIMEOUT);
                    if let Some(etag) = &entry.etag {
                        request = request.header("if-none-match", etag);
                    }
                    let fetched = async {
                        let response = request.send().await.map_err(http_error)?;
                        let status = response.status();
                        if status == StatusCode::NOT_MODIFIED && entry.body.is_some() {
                            return Ok(None);
                        }
                        if matches!(
                            status,
                            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
                        ) {
                            let reset_at = response
                                .headers()
                                .get("x-ratelimit-reset")
                                .and_then(|v| v.to_str().ok()?.parse().ok())
                                .or_else(|| {
                                    response
                                        .headers()
                                        .get("retry-after")
                                        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                                        .map(|secs| now.saturating_add(secs))
                                })
                                .filter(|until| *until > now)
                                .unwrap_or(now + 60);
                            return Err(DiscoveryError::RateLimited {
                                status: status.as_u16(),
                                reset_at: Some(reset_at),
                            });
                        }
                        let response = response.error_for_status().map_err(http_error)?;
                        let etag = response
                            .headers()
                            .get("etag")
                            .and_then(|tag| tag.to_str().ok())
                            .map(str::to_owned);
                        let bytes = limited_body(response, MAX_METADATA).await?;
                        let body = serde_json::from_slice(&bytes)
                            .map_err(|e| DiscoveryError::Index(e.to_string()))?;
                        parse(&body)?;
                        Ok(Some((body, etag)))
                    }
                    .await;
                    match fetched {
                        Ok(updated) => {
                            if let Some((body, etag)) = updated {
                                entry.body = Some(body);
                                entry.etag = etag;
                            }
                            entry.fetched_at = zenpie_x::now_unix_secs();
                            entry.retry_at = 0;
                            self.save(&path, &entry);
                            Ok((entry, false))
                        }
                        Err(err) => {
                            if let DiscoveryError::RateLimited {
                                reset_at: Some(until),
                                ..
                            } = &err
                            {
                                entry.retry_at = *until;
                                self.save(&path, &entry);
                            }
                            if entry.body.is_some() {
                                Ok((entry, true))
                            } else {
                                Err(err)
                            }
                        }
                    }
                },
                DiscoveryError::Http,
            )
            .await?;
        let data = parse(
            entry
                .body
                .as_ref()
                .ok_or_else(|| DiscoveryError::Index("响应为空".into()))?,
        )?;
        Ok(snapshot(&entry, ttl, offline, data))
    }
}

fn snapshot<T>(entry: &Entry, ttl: u64, offline: bool, data: T) -> CatalogSnapshot<T> {
    CatalogSnapshot {
        data,
        fetched_at: entry.fetched_at,
        stale: zenpie_x::now_unix_secs().saturating_sub(entry.fetched_at) >= ttl,
        offline,
    }
}

fn http_error(error: reqwest::Error) -> DiscoveryError {
    DiscoveryError::Http(error.without_url().to_string())
}

/// 只读下载，同时检查响应声明与实际传输字节数。
pub async fn download_bounded(
    client: &Client,
    url: Url,
    max: usize,
    timeout: Duration,
) -> Result<Vec<u8>, DiscoveryError> {
    let response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .map_err(http_error)?
        .error_for_status()
        .map_err(http_error)?;
    limited_body(response, max).await
}

/// 读取有界 HTTP 响应正文，检查声明与实际传输大小。
pub async fn limited_body(mut response: Response, max: usize) -> Result<Vec<u8>, DiscoveryError> {
    let too_large = || DiscoveryError::Index(format!("响应超过 {max} 字节"));
    if response
        .content_length()
        .is_some_and(|len| len > max as u64)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(http_error)? {
        if chunk.len() > max - body.len() {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn fresh_hit_flights_etag_and_offline_keep_the_same_body() {
        let dir = tempfile::tempdir().expect("cache directory");
        let cache = CatalogCache::new(dir.path().into());
        let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
            no_proxy: true,
            native_roots: false,
            ..Default::default()
        })
        .expect("HTTP client");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test server");
        let url = Url::parse(&format!(
            "http://{}/query?q=docs",
            listener.local_addr().expect("address")
        ))
        .expect("fixture URL");
        let count = std::sync::Arc::new(AtomicUsize::new(0));
        let server_count = count.clone();
        let server = tokio::spawn(async move {
            for i in 0..3 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.expect("request byte"));
                }
                server_count.fetch_add(1, Ordering::SeqCst);
                if i > 0 {
                    assert!(
                        String::from_utf8_lossy(&request)
                            .to_lowercase()
                            .contains("if-none-match: \"index\"")
                    );
                }
                let response: &[u8] = match i {
                    0 => b"HTTP/1.1 200 OK\r\nETag: \"index\"\r\nContent-Length: 7\r\nConnection: close\r\n\r\n{\"n\":7}",
                    1 => b"HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n",
                    _ => b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                };
                stream.write_all(response).await.expect("response");
            }
        });
        let decode = |value: &Value| {
            value["n"]
                .as_u64()
                .ok_or_else(|| DiscoveryError::Index("n".into()))
        };
        assert!(cache.read(&url, SEARCH_TTL, decode).is_none());
        let (a, b) = tokio::join!(
            cache.sync(&client, &url, SEARCH_TTL, false, decode),
            cache.sync(&client, &url, SEARCH_TTL, false, decode)
        );
        assert_eq!(a.expect("first caller").data, 7);
        assert_eq!(b.expect("coalesced caller").data, 7);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            cache
                .sync(&client, &url, SEARCH_TTL, false, decode)
                .await
                .expect("fresh")
                .data,
            7
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(
            !cache
                .sync(&client, &url, SEARCH_TTL, true, decode)
                .await
                .expect("304")
                .offline
        );
        assert!(
            cache
                .sync(&client, &url, SEARCH_TTL, true, decode)
                .await
                .expect("rate limited")
                .offline
        );
        assert!(
            cache
                .sync(&client, &url, SEARCH_TTL, true, decode)
                .await
                .expect("cooldown")
                .offline
        );
        assert_eq!(
            cache
                .read(&url, SEARCH_TTL, decode)
                .expect("persisted cache")
                .data,
            7
        );
        assert_eq!(count.load(Ordering::SeqCst), 3);
        server.await.expect("test server");
    }
}
