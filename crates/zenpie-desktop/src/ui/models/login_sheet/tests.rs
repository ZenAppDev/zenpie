use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use serde_json::json;

use super::callback::LocalCallbackTarget;
use super::*;
#[test]
fn extracts_localhost_callback_target_from_explicit_or_query_redirect_uri() {
    let from_query = extract_localhost_callback_target(
        &json!({ "auth_id": "s1" }),
        Some(
            "https://auth.openai.com/oauth/authorize?client_id=abc&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback&state=s1",
        ),
    )
    .expect("query redirect_uri");
    assert_eq!(from_query.port, 1455);
    assert_eq!(from_query.path, "/auth/callback");
    assert_eq!(from_query.origin, "http://localhost:1455");

    let from_field = extract_localhost_callback_target(
        &json!({ "redirect_uri": "http://127.0.0.1:8765/cb" }),
        None,
    )
    .expect("explicit redirect_uri");
    assert_eq!(from_field.port, 8765);
    assert_eq!(from_field.path, "/cb");

    assert!(
        extract_localhost_callback_target(
            &json!({ "redirect_uri": "https://example.com/callback" }),
            None,
        )
        .is_none()
    );
}

#[test]
fn localhost_callback_listener_ignores_favicon_and_captures_oauth_code() {
    let target = LocalCallbackTarget {
        port: 0,
        path: "/auth/callback".into(),
        paths: vec!["/auth/callback".into(), "/signin/callback".into()],
        origin: "http://127.0.0.1:0".into(),
    };
    let listener = LocalCallbackListener::start(&target).expect("bind ephemeral port");
    let port = listener.port;
    assert!(port > 0);

    // Non-matching path gets 404 and keeps listener alive
    let mut fav = TcpStream::connect(("127.0.0.1", port)).expect("connect favicon");
    fav.write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .expect("write favicon");
    let mut fav_resp = String::new();
    let _ = fav.read_to_string(&mut fav_resp);
    assert!(fav_resp.starts_with("HTTP/1.1 404"));

    // Real callback returns 200 Chinese success HTML and delivers full URL
    let mut cb = TcpStream::connect(("127.0.0.1", port)).expect("connect callback");
    cb.write_all(
        b"GET /signin/callback?code=code_123&state=st_456 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .expect("write callback");
    let mut resp = String::new();
    let _ = cb.read_to_string(&mut resp);
    assert!(resp.starts_with("HTTP/1.1 200 OK"));
    assert!(resp.contains("登录成功，请返回 ZenPie"));

    let captured = listener
        .rx
        .recv_timeout(Duration::from_secs(2))
        .expect("captured url");
    assert_eq!(
        captured,
        format!("http://127.0.0.1:{port}/signin/callback?code=code_123&state=st_456")
    );
}

#[test]
fn localhost_callback_listener_expires_and_releases_port() {
    let target = LocalCallbackTarget {
        port: 0,
        path: "/auth/callback".into(),
        paths: vec!["/auth/callback".into()],
        origin: "http://127.0.0.1:0".into(),
    };
    let listener = LocalCallbackListener::start_with_timeout(&target, Duration::from_millis(80))
        .expect("bind ephemeral port");
    let port = listener.port;
    assert!(port > 0);

    let wait_res = listener.rx.recv_timeout(Duration::from_secs(2));
    assert!(matches!(
        wait_res,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    ));

    // Once the background listener thread exits on timeout, the port is cleanly released.
    let rebound = TcpListener::bind(("127.0.0.1", port));
    assert!(
        rebound.is_ok(),
        "timed-out callback listener must release port {port}: {rebound:?}"
    );
}

#[test]
fn extracts_multiple_callback_paths_when_declared() {
    let target = extract_localhost_callback_target(
        &json!({
            "redirect_uri": "http://localhost:49153",
            "callback_paths": ["/oauth/callback", "/signin/callback"]
        }),
        None,
    )
    .expect("target");
    assert_eq!(target.port, 49153);
    assert_eq!(target.origin, "http://localhost:49153");
    assert_eq!(target.paths, vec!["/oauth/callback", "/signin/callback"]);
}
