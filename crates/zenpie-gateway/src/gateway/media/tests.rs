use super::*;
use zenpie_core::config::GatewayConfig;
use zenpie_core::crypto::MasterKey;
use zenpie_host::HostPolicy;
use zenpie_host::probe::CrashGuard;
use zenpie_host::wasm::HttpPolicy;
use zenpie_x::dirs::Dirs;

use crate::gateway::SharedInit;

fn make_shared_with_key(
    max_bytes: u64,
    ttl_secs: u64,
    inline_max_bytes: usize,
) -> (tempfile::TempDir, Arc<Shared>, String) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    let key = MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    let raw_secret = "zp_live_media_test_key";
    let key_id = "key_media_1".to_string();
    cfg.api_keys.push(zenpie_core::config::ApiKeyRecord {
        id: key_id.clone(),
        label: "media-test".into(),
        sha256: zenpie_core::crypto::hash_secret(raw_secret),
        agent: None,
        models: Vec::new(),
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
        created_at: 1,
    });
    let guard = Arc::new(CrashGuard::open(&dirs.state).expect("guard"));
    let shared = Shared::new(SharedInit {
        dirs,
        instance_id: "inst-media".into(),
        key,
        config: cfg,
        host_policy: HostPolicy::default(),
        http_policy: HttpPolicy::default(),
        allow_stdio_mcp: true,
        guard,
        safe_mode: false,
    })
    .expect("shared");
    shared
        .media
        .set_limits_for_test(max_bytes, ttl_secs, inline_max_bytes);
    (tmp, shared, key_id)
}

async fn spawn_test_router(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}"), handle)
}

#[test]
fn open_wipes_stale_media_files_and_lru_enforces_byte_cap() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let media_dir = tmp.path().join("media");
    std::fs::create_dir_all(&media_dir).expect("mkdir");
    let stale = media_dir.join("stale.bin");
    std::fs::write(&stale, b"old").expect("write stale");

    let store = MediaStore::open_with_limits(tmp.path(), 10, 3600, 5);
    assert!(!stale.exists(), "startup must wipe leftover <cache>/media/");

    let (id1, _, _) = store
        .store_blob(b"123456", "image/png", "k1", 100)
        .expect("store 1");
    let (id2, _, _) = store
        .store_blob(b"abcdef", "image/png", "k1", 101)
        .expect("store 2");
    assert!(
        store.lookup_blob(&id1, 102).is_none(),
        "oldest blob must be LRU-evicted when exceeding cap"
    );
    assert!(store.lookup_blob(&id2, 102).is_some());
    assert!(!media_dir.join(format!("{id1}.bin")).exists());
}

#[tokio::test]
async fn signed_media_endpoint_enforces_hmac_range_svg_csp_and_key_revocation() {
    let (_tmp, shared, key_id) = make_shared_with_key(1024 * 1024, 60, 16);
    let (base_url, srv) = spawn_test_router(routes().with_state(Arc::clone(&shared))).await;
    let client =
        zenpie_core::net::http_client(&zenpie_core::net::NetConfig::default()).expect("client");

    // 1. Rewrite tool result: <= 16B gets inline image + signed URL; > 16B gets signed URL only
    let small = b"PNGDATA123";
    let large = vec![0xABu8; 32];
    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>";
    let mut tool_res = json!({
        "content": [{"type": "text", "text": "Generated 3 files"}],
        "isError": false,
        "_meta": {
            "zenpie/media_blobs": [
                {
                    "data_b64": base64::engine::general_purpose::STANDARD.encode(small),
                    "mime_type": "image/png",
                    "inline": true
                },
                {
                    "data_b64": base64::engine::general_purpose::STANDARD.encode(&large),
                    "mime_type": "image/jpeg",
                    "inline": true
                },
                {
                    "data_b64": base64::engine::general_purpose::STANDARD.encode(svg),
                    "mime_type": "image/svg+xml",
                    "inline": true
                }
            ]
        }
    });
    rewrite_tool_media_result(&shared, &key_id, &base_url, &mut tool_res);
    assert!(
        tool_res["_meta"].get("zenpie/media_blobs").is_none(),
        "raw blobs must be stripped from _meta"
    );
    let files = tool_res["_meta"]["zenpie/files"]
        .as_array()
        .expect("zenpie/files");
    assert_eq!(files.len(), 3);
    assert_eq!(files[0]["inline"], true);
    assert_eq!(
        files[1]["inline"], false,
        "> inline_max_bytes must not inline"
    );
    assert_eq!(files[2]["inline"], false, "SVG must not inline as image");

    let content_blocks = tool_res["content"].as_array().expect("content");
    let inline_imgs: Vec<_> = content_blocks
        .iter()
        .filter(|b| b["type"] == "image")
        .collect();
    assert_eq!(inline_imgs.len(), 1);
    assert_eq!(inline_imgs[0]["mimeType"], "image/png");

    let small_url = files[0]["url"].as_str().expect("url0");
    let svg_url = files[2]["url"].as_str().expect("url2");

    // 2. Valid GET + Range + nosniff
    let resp = client
        .get(small_url)
        .header("range", "bytes=3-6")
        .send()
        .await
        .expect("resp");
    assert_eq!(resp.status(), reqwest::StatusCode::PARTIAL_CONTENT);
    assert_eq!(resp.headers()["x-content-type-options"], "nosniff");
    assert_eq!(resp.headers()["content-range"], "bytes 3-6/10");
    let body = resp.bytes().await.expect("bytes");
    assert_eq!(&body[..], b"DATA");

    // 3. SVG sets strict sandbox CSP
    let svg_resp = client.get(svg_url).send().await.expect("svg resp");
    assert_eq!(svg_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(
        svg_resp.headers()["content-security-policy"],
        SVG_SANDBOX_CSP
    );
    assert_eq!(svg_resp.headers()["x-content-type-options"], "nosniff");

    // 4. Tampered signature -> 403
    let tampered = format!("{small_url}0");
    let bad_resp = client.get(&tampered).send().await.expect("bad resp");
    assert_eq!(bad_resp.status(), reqwest::StatusCode::FORBIDDEN);

    // 5. Revoking caller API key immediately invalidates signed URL -> 403
    shared
        .mutate_config("api_keys.revoke_test", |cfg| {
            cfg.api_keys.clear();
            Ok(())
        })
        .expect("revoke key");
    let revoked_resp = client.get(small_url).send().await.expect("revoked resp");
    assert_eq!(revoked_resp.status(), reqwest::StatusCode::FORBIDDEN);
    srv.abort();
}

#[test]
fn video_stream_meta_rewrites_url_and_strips_internal_fields() {
    let (_tmp, shared, key_id) = make_shared_with_key(1024 * 1024, 60, 16);
    let mut res = json!({
        "content": [{
            "type": "text",
            "text": "Generated a 5-second video. Download:\n- http://127.0.0.1:3625/v1/videos/vid_job_1/content\n"
        }],
        "isError": false,
        "_meta": {
            "zenpie/video_stream": {
                "id": "vid_job_1",
                "provider_plugin_id": "provider-std",
                "provider_id": "openai",
                "upstream_content_path": "/v1/videos/upstream_99/content",
                "mime_type": "video/mp4"
            }
        }
    });
    rewrite_tool_media_result(&shared, &key_id, "http://127.0.0.1:3625", &mut res);
    assert!(res["_meta"].get("zenpie/video_stream").is_none());
    let files = res["_meta"]["zenpie/files"].as_array().expect("files");
    assert_eq!(files.len(), 1);
    let signed = files[0]["url"].as_str().expect("signed url");
    assert!(signed.starts_with("http://127.0.0.1:3625/v1/videos/vid_job_1/content?t="));
    assert!(
        res["content"][0]["text"]
            .as_str()
            .expect("text")
            .contains(signed),
        "text download link must be rewritten to signed URL"
    );
}
