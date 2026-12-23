use super::*;

fn step(write: Value, expect_id: Option<Value>) -> StdioStep {
    StdioStep { write, expect_id }
}

#[test]
fn stdio_fixture() {
    if std::env::var("ZENPIE_STDIO_FIXTURE").as_deref() != Ok("1") {
        return;
    }
    use std::io::{BufRead, Write};
    let (stdin, mut stdout) = (std::io::stdin(), std::io::stdout());
    let (mut saw_notice, mut saw_ping_ok, mut saw_req_rej) = (false, false, false);
    for line in stdin.lock().lines() {
        let msg: Value = zenpie_x::json::from_str(&line.expect("stdin")).expect("msg");
        if msg.get("result").is_some() && msg.get("id") == Some(&json!("srv-ping")) {
            saw_ping_ok = msg["result"] == json!({});
            continue;
        }
        if msg.get("error").is_some() && msg.get("id") == Some(&json!("srv-1")) {
            saw_req_rej = msg["error"]["code"] == -32601;
            continue;
        }
        let Some(id) = msg.get("id").cloned() else {
            saw_notice |= msg.get("op").and_then(Value::as_str) == Some("notice");
            continue;
        };
        match msg.get("op").and_then(Value::as_str).unwrap_or_default() {
            "hang" => return std::thread::sleep(Duration::from_secs(30)),
            "bad_json_with_secret" => {
                let s = std::env::var("FIXTURE_TOKEN").unwrap_or_default();
                let _ = writeln!(stdout, "{{not valid json {s}");
                let _ = stdout.flush();
                std::process::exit(0);
            }
            "handshake" => {
                for line in [
                    json!({"jsonrpc": "2.0", "id": "srv-ping", "method": "ping"}),
                    json!({"jsonrpc": "2.0", "id": "srv-1", "method": "roots/list"}),
                    json!({"jsonrpc": "2.0", "id": id, "result": {"ready": true}}),
                ] {
                    let _ = writeln!(stdout, "{line}");
                }
                let _ = stdout.flush();
            }
            "echo_env" => {
                let reply = json!({"jsonrpc": "2.0", "id": id, "result": {
                    "token": std::env::var("FIXTURE_TOKEN").unwrap_or_default(),
                    "leaked_master": std::env::var("ZENPIE_MASTER_KEY").ok(),
                    "leaked_cargo_pkg": std::env::var("CARGO_PKG_NAME").ok(),
                    "saw_notice": saw_notice, "saw_ping_ok": saw_ping_ok,
                    "saw_server_req_rejection": saw_req_rej,
                }});
                let _ = writeln!(stdout, "{reply}");
                let _ = stdout.flush();
                std::process::exit(0);
            }
            _ => {
                let _ = writeln!(
                    stdout,
                    "{}",
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "unknown"}})
                );
                let _ = stdout.flush();
            }
        }
    }
}

fn fixture_request(steps: Vec<StdioStep>, timeout_ms: Option<u64>) -> StdioRequest {
    StdioRequest {
        command: std::env::current_exe()
            .expect("exe")
            .to_string_lossy()
            .into_owned(),
        args: vec![
            "--exact".into(),
            "wasm::mcp_stdio::tests::stdio_fixture".into(),
            "--nocapture".into(),
        ],
        env: BTreeMap::from([
            ("ZENPIE_STDIO_FIXTURE".into(), "1".into()),
            ("FIXTURE_TOKEN".into(), "env-visible-secret".into()),
        ]),
        timeout_ms,
        init_steps: 0,
        steps,
    }
}

#[tokio::test]
async fn stdio_steps_exchange_messages_and_isolate_parent_env() {
    let req = fixture_request(
        vec![
            step(json!({"id": 0, "op": "handshake"}), Some(json!(0))),
            step(json!({"op": "notice"}), None),
            step(
                json!({"id": "call-1", "op": "echo_env"}),
                Some(json!("call-1")),
            ),
        ],
        None,
    );
    assert!(!format!("{req:?}").contains("env-visible-secret"));
    let res = call(req).await.expect("stdio step exchange");
    let r = res["responses"].as_array().expect("responses");
    assert_eq!(r.len(), 2);
    assert_eq!(
        (&r[0]["id"], &r[0]["result"]["ready"]),
        (&json!(0), &json!(true))
    );
    assert_eq!(r[1]["id"], "call-1");
    assert_eq!(r[1]["result"]["token"], "env-visible-secret");
    assert_eq!(r[1]["result"]["saw_notice"], true);
    assert_eq!(r[1]["result"]["saw_ping_ok"], true);
    assert_eq!(r[1]["result"]["saw_server_req_rejection"], true);
    assert!(
        r[1]["result"]["leaked_master"].is_null() && r[1]["result"]["leaked_cargo_pkg"].is_null()
    );
}

#[tokio::test]
async fn stdio_steps_redact_secrets_in_errors_and_enforce_timeout() {
    let err = call(fixture_request(
        vec![step(
            json!({"id": 1, "op": "bad_json_with_secret"}),
            Some(json!(1)),
        )],
        None,
    ))
    .await
    .expect_err("malformed json");
    assert!(!err.message.contains("env-visible-secret"));
    assert_eq!(
        redact_env_values(
            "leak env-visible-secret here",
            &BTreeMap::from([("FIXTURE_TOKEN".into(), "env-visible-secret".into())])
        ),
        "leak •••• here"
    );
    let timeout_err = call(fixture_request(
        vec![step(json!({"id": 1, "op": "hang"}), Some(json!(1)))],
        Some(250),
    ))
    .await
    .expect_err("must timeout");
    assert_eq!(timeout_err.code, ErrorCode::Timeout);
}

#[test]
fn stdio_request_validation_rejects_invalid_steps_traversal_controls_and_env() {
    let step_ok = json!([{"write": {"id": 0}, "expect_id": 0}]);
    let long_name = "A".repeat(129);
    let too_many: Vec<Value> = (0..17).map(|i| json!({"write": {"id": i}})).collect();
    for bad in [
        json!({"command": "../bin/tool", "args": [], "env": {}, "steps": step_ok}),
        json!({"command": "foo\nbar", "args": [], "env": {}, "steps": step_ok}),
        json!({"command": "   ", "args": [], "env": {}, "steps": step_ok}),
        json!({"command": "tool.cmd", "args": ["ok\nwhoami"], "steps": step_ok}),
        json!({"command": "tool", "env": { long_name: "v" }, "steps": step_ok}),
        json!({"command": "tool", "env": { "TOKEN": "a", "token": "b" }, "steps": step_ok}),
        json!({"command": "tool", "timeout_ms": 0, "steps": step_ok}),
        json!({"command": "tool", "steps": []}),
        json!({"command": "tool", "steps": too_many}),
        json!({"command": "tool", "steps": [{"write": "not-obj"}]}),
        json!({"command": "tool", "steps": [{"write": {"id": 1}, "expect_id": true}]}),
        json!({"command": "tool", "steps": [{"write": {"id": 1}, "expect_id": 1.5}]}),
    ] {
        let label = bad.to_string();
        assert!(StdioRequest::parse(bad).is_err(), "{label}");
    }
    let valid = StdioRequest::parse(json!({
        "command": "  computer-use  ", "timeout_ms": 999_999,
        "steps": [{"write": {"id": 0}, "expect_id": 0}, {"write": {"note": true}}, {"write": {"id": "s1"}, "expect_id": "s1"}]
    }))
    .expect("valid request");
    assert_eq!(valid.command, "computer-use");
    assert_eq!(valid.steps.len(), 3);
    assert_eq!(
        valid.timeout_budget(false),
        Duration::from_millis(MAX_STDIO_TIMEOUT_MS)
    );
}
