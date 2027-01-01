use super::*;

#[test]
fn rejects_arbitrary_command_fields() {
    for request in [
        json!({"action":"start","kind":"browser","binary":"other"}),
        json!({"action":"start","kind":"unknown"}),
        json!({"action":"start","kind":"sessions","project":"/stale"}),
        json!({"action":"start","kind":"sessions","sources":["codex"],"keys":{"key_a":"codex"}}),
        json!({"action":"restart","kind":"sessions","sources":["claude"],"agents":["codex"]}),
        json!({"action":"exec","kind":"sessions"}),
        json!({"action":"restart","kind":"sessions","env":{}}),
    ] {
        assert!(zenpie_x::json::from_value::<Request>(request).is_err());
    }
}

#[test]
fn sessions_need_only_explicit_sources() {
    let grant = |kind, sources| {
        let req = json!({"action":"start","kind":"sessions","sources":sources});
        Grant::resolve(
            kind,
            zenpie_x::json::from_value(req).expect("valid IPC fixture"),
        )
    };
    let valid = json!(["codex", "claude", "cursor", "opencode", "kimi"]);
    let allowed = grant(Kind::Sessions, valid.clone()).expect("sources accepted without API keys");
    assert_eq!(
        allowed.sources,
        ["codex", "claude", "cursor", "opencode", "kimi"]
    );
    assert!(matches!(grant(Kind::Browser, valid), Err("invalidRequest")));
    for sources in [
        json!([]),
        json!(["codex", "*"]),
        json!(["cursor", "cursor"]),
        json!(["other"]),
    ] {
        assert_eq!(grant(Kind::Sessions, sources).err(), Some("invalidSources"));
    }
}

#[test]
fn ports_must_be_unprivileged_and_match_settings() {
    let mut config = GatewayConfig::default();
    assert_eq!(Kind::Browser.port(&config), Ok(3697));
    config
        .plugin_settings
        .entry("tools-browser".into())
        .or_default()
        .insert("default".into(), json!({"port":null}));
    assert_eq!(Kind::Browser.port(&config), Ok(3697));
    assert_eq!(Kind::Sessions.port(&config), Ok(3698));
    for (value, expected) in [
        (json!(1023), Err("invalidPort")),
        (json!(65536), Err("invalidPort")),
        (json!("4628"), Ok(4628)),
        (json!(4629), Ok(4629)),
    ] {
        config
            .plugin_settings
            .entry("tools-sessions".into())
            .or_default()
            .insert("default".into(), json!({"port":value}));
        assert_eq!(Kind::Sessions.port(&config), expected);
    }
}
