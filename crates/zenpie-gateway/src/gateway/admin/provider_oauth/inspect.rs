use zenpie_x::json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OAuthSecretInfo {
    pub(crate) refresh_token: String,
    pub(crate) secret_sha256: String,
    pub(crate) expires_at: Option<u64>,
    pub(crate) last_refresh: Option<u64>,
}

fn non_empty_str<'a>(
    map: &'a zenpie_x::json::Map<String, Value>,
    keys: &[&str],
) -> Option<&'a str> {
    for key in keys {
        if let Some(val) = map
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val);
        }
    }
    None
}

fn normalize_unix_secs(raw: u64) -> Option<u64> {
    if raw == 0 {
        return None;
    }
    if raw >= 1_000_000_000_000 {
        Some(raw / 1_000)
    } else {
        Some(raw)
    }
}

fn parse_timestamp_value(val: &Value) -> Option<u64> {
    if let Some(n) = val.as_u64() {
        return normalize_unix_secs(n);
    }
    if let Some(n) = val.as_i64().filter(|&n| n > 0) {
        return normalize_unix_secs(n as u64);
    }
    if let Some(f) = val.as_f64().filter(|f| f.is_finite() && *f > 0.0) {
        return normalize_unix_secs(f as u64);
    }
    if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(n) = s.parse::<u64>() {
            return normalize_unix_secs(n);
        }
        return parse_rfc3339_unix_secs(s);
    }
    None
}

fn pick_timestamp(map: &zenpie_x::json::Map<String, Value>, keys: &[&str]) -> Option<u64> {
    for key in keys {
        if let Some(ts) = map.get(*key).and_then(parse_timestamp_value) {
            return Some(ts);
        }
    }
    None
}

pub(crate) fn decode_jwt_times(token: &str) -> (Option<u64>, Option<u64>) {
    let mut parts = token.trim().split('.');
    let (Some(_header), Some(payload), Some(_sig), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return (None, None);
    };
    let decoded = zenpie_x::base64::decode_url_no_pad(payload).or_else(|_| {
        let padded = match payload.len() % 4 {
            2 => format!("{payload}=="),
            3 => format!("{payload}="),
            _ => payload.to_string(),
        };
        zenpie_x::base64::decode_url_no_pad(padded.trim_end_matches('='))
    });
    let Ok(bytes) = decoded else {
        return (None, None);
    };
    let Ok(Value::Object(claims)) = zenpie_x::json::from_slice::<Value>(&bytes) else {
        return (None, None);
    };
    let exp = claims.get("exp").and_then(parse_timestamp_value);
    let iat = claims.get("iat").and_then(parse_timestamp_value);
    (exp, iat)
}

pub(crate) use zenpie_x::local_time::parse_rfc3339_unix_secs;

pub(crate) fn inspect_oauth_secret(raw: &str) -> Option<OAuthSecretInfo> {
    let trimmed = raw.trim_start();
    if !trimmed.starts_with('{') {
        return None;
    }
    let Value::Object(map) = zenpie_x::json::from_str::<Value>(trimmed).ok()? else {
        return None;
    };
    let tokens_map = map.get("tokens").and_then(Value::as_object);

    let refresh_token = non_empty_str(&map, &["refresh_token", "refreshToken"])
        .or_else(|| tokens_map.and_then(|t| non_empty_str(t, &["refresh_token", "refreshToken"])))?
        .to_string();

    let access_token = non_empty_str(&map, &["access_token", "accessToken"])
        .or_else(|| tokens_map.and_then(|t| non_empty_str(t, &["access_token", "accessToken"])));
    let (jwt_exp, jwt_iat) = access_token.map(decode_jwt_times).unwrap_or((None, None));

    let explicit_exp = pick_timestamp(&map, &["expires_at", "expiresAt"])
        .or_else(|| tokens_map.and_then(|t| pick_timestamp(t, &["expires_at", "expiresAt"])));
    let expires_at = explicit_exp.or(jwt_exp);

    let explicit_last_refresh =
        pick_timestamp(&map, &["last_refresh", "lastRefresh", "updated_at"]).or_else(|| {
            tokens_map
                .and_then(|t| pick_timestamp(t, &["last_refresh", "lastRefresh", "updated_at"]))
        });
    let last_refresh = explicit_last_refresh.or(jwt_iat);

    Some(OAuthSecretInfo {
        refresh_token,
        secret_sha256: secret_fingerprint(raw),
        expires_at,
        last_refresh,
    })
}

pub(crate) fn secret_fingerprint(raw: &str) -> String {
    zenpie_x::crypto::sha256_hex(raw.as_bytes())
}

pub(crate) fn is_valid_refreshed_credential(val: &Value) -> bool {
    let Some(map) = val.as_object() else {
        return false;
    };
    if non_empty_str(
        map,
        &[
            "access_token",
            "accessToken",
            "refresh_token",
            "refreshToken",
        ],
    )
    .is_some()
    {
        return true;
    }
    map.get("tokens")
        .and_then(Value::as_object)
        .is_some_and(|t| {
            non_empty_str(
                t,
                &[
                    "access_token",
                    "accessToken",
                    "refresh_token",
                    "refreshToken",
                ],
            )
            .is_some()
        })
}

pub(crate) fn matches_refresh_origin(current_raw: &str, started: &OAuthSecretInfo) -> bool {
    if secret_fingerprint(current_raw) == started.secret_sha256 {
        return true;
    }
    inspect_oauth_secret(current_raw).is_some_and(|cur| {
        !started.refresh_token.is_empty() && cur.refresh_token == started.refresh_token
    })
}
