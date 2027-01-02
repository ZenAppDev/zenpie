//! Short-lived browser screenshots. Only opaque references go to the usage
//! recorder. The image is served on explicit inspection of the matching preview.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;
use zenpie_x::json::{Value, json};

use super::lock_unpoison;

const TTL: Duration = Duration::from_secs(300);
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_IMAGES: usize = 8;

struct Image {
    request: String,
    key: String,
    data: Arc<str>,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct BrowserImages {
    entries: Mutex<VecDeque<Image>>,
}

impl BrowserImages {
    pub(crate) fn attach(self: &Arc<Self>, request: &str, result: &Value, preview: &mut Value) {
        let images = result["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| part["type"] == "image");
        let pieces = preview["pieces"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .filter(|p| p["role"] == "image");
        for (part, piece) in images.zip(pieces) {
            if let Some(key) = self.insert(request, part) {
                piece["name"] = Value::String(key);
            }
        }
    }

    fn insert(self: &Arc<Self>, request: &str, part: &Value) -> Option<String> {
        let data = part["data"].as_str().filter(|s| s.len() <= MAX_BYTES)?;
        let mime = match part["mimeType"].as_str()? {
            "image/png" if data.starts_with("iVBORw0KGgo") => "image/png",
            "image/jpeg" if data.starts_with("/9j/") => "image/jpeg",
            _ => return None,
        };
        zenpie_x::base64::decode_standard(data).ok()?;
        let mut id = [0u8; 16];
        zenpie_x::crypto::random_bytes(&mut id).ok()?;
        let key = zenpie_x::crypto::hex_lower(&id);
        let url: Arc<str> = format!("data:{mime};base64,{data}").into();
        if url.len() > MAX_BYTES {
            return None;
        }
        let mut entries = lock_unpoison(&self.entries);
        let start_timer = entries.is_empty();
        while entries.len() >= MAX_IMAGES
            || entries.iter().map(|e| e.data.len()).sum::<usize>() + url.len() > MAX_BYTES
        {
            entries.pop_front();
        }
        entries.push_back(Image {
            request: request.to_owned(),
            key: key.clone(),
            data: url,
            expires: Instant::now() + TTL,
        });
        if start_timer {
            let weak = Arc::downgrade(self);
            tokio::spawn(async move {
                let mut deadline = Instant::now() + TTL;
                loop {
                    tokio::time::sleep_until(deadline).await;
                    let Some(cache) = weak.upgrade() else { break };
                    let mut entries = lock_unpoison(&cache.entries);
                    entries.retain(|e| e.expires > Instant::now());
                    let Some(next) = entries.front() else { break };
                    deadline = next.expires;
                }
            });
        }
        Some(key)
    }

    pub(crate) fn clear(&self) {
        lock_unpoison(&self.entries).clear();
    }

    pub(crate) fn reply(&self, request: &str, key: &str, preview: &Value) -> Value {
        // The usage plugin may already have evicted the original request.
        let linked = preview["available"] == true
            && preview["request_id"] == request
            && preview["pieces"].as_array().is_some_and(|pieces| {
                pieces
                    .iter()
                    .any(|p| p["role"] == "image" && p["name"] == key)
            });
        if linked
            && let Some(data) = lock_unpoison(&self.entries)
                .iter()
                .find(|e| e.key == key && e.request == request && e.expires > Instant::now())
                .map(|e| Arc::clone(&e.data))
        {
            return json!({"available":true, "request_id":request, "sections":[{
                "kind":"browser_image", "pieces":[{"role":"image", "name":key,"text":data.as_ref()}]
            }]});
        }
        json!({"available":false,"request_id":request,"reason":"evicted"})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    fn png() -> Value {
        json!({"type":"image","mimeType":"image/png","data":PNG})
    }

    #[tokio::test]
    async fn screenshots_require_the_matching_unexpired_recorder_entry() {
        let cache = Arc::new(BrowserImages::default());
        let mut preview =
            json!({"available":true,"request_id":"req","pieces":[{"role":"image","text":"PNG"}]});
        cache.attach("req", &json!({"content":[png()]}), &mut preview);
        let key = preview["pieces"][0]["name"]
            .as_str()
            .expect("image reference");
        assert_eq!(key.len(), 32);
        assert!(!preview.to_string().contains(PNG));
        assert_eq!(
            cache.reply("req", key, &preview)["sections"][0]["pieces"][0]["text"],
            format!("data:image/png;base64,{PNG}")
        );
        let mut other = preview.clone();
        other["request_id"] = json!("other");
        assert_eq!(cache.reply("other", key, &other)["available"], false);
        assert_eq!(
            cache.reply("req", key, &json!({"available":false}))["available"],
            false
        );
        assert_eq!(cache.reply("req", "bad", &preview)["available"], false);
        lock_unpoison(&cache.entries)[0].expires = Instant::now();
        assert_eq!(cache.reply("req", key, &preview)["available"], false);
    }

    #[tokio::test]
    async fn cache_limits_images_and_rejects_other_formats() {
        let cache = Arc::new(BrowserImages::default());
        for data in [
            json!({"mimeType":"image/svg+xml","data":PNG}),
            json!({"mimeType":"image/png","data":"https://example.invalid"}),
            json!({"mimeType":"image/png","data":"iVBORw0KGgo<invalid>"}),
            json!({"mimeType":"image/png","data":format!("{PNG}{}", "a".repeat(MAX_BYTES))}),
        ] {
            assert!(cache.insert("req", &data).is_none());
        }
        let first = cache.insert("req", &png()).expect("cache a valid PNG");
        for _ in 0..MAX_IMAGES {
            cache.insert("req", &png()).expect("cache a valid PNG");
        }
        {
            let entries = lock_unpoison(&cache.entries);
            assert_eq!(entries.len(), MAX_IMAGES);
            assert!(!entries.iter().any(|entry| entry.key == first));
        }
        cache.clear();
        assert!(lock_unpoison(&cache.entries).is_empty());
    }
}
