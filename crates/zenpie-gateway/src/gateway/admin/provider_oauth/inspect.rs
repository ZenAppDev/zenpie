use base64::Engine as _;
use serde_json::Value;

/// 从 KeyPool 凭据原文中提取的可刷新 OAuth 元信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OAuthSecretInfo {
    /// 非空 refresh_token（用于判断凭据是否可刷新及并发改密校验）。
    pub(crate) refresh_token: String,
    /// 原文 SHA-256 十六进制指纹（仅作不可逆指纹，绝不落盘明文）。
    pub(crate) secret_sha256: String,
    /// Access Token 过期时间戳（Unix 秒），优先读取显式 `expires_at` / `expiresAt`，回退 JWT `exp`。
    pub(crate) expires_at: Option<u64>,
    /// 上次刷新时间戳（Unix 秒），读取 `last_refresh` / `lastRefresh` / `updated_at`，回退 JWT `iat`。
    pub(crate) last_refresh: Option<u64>,
}

fn non_empty_str<'a>(map: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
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

fn pick_timestamp(map: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<u64> {
    for key in keys {
        if let Some(ts) = map.get(*key).and_then(parse_timestamp_value) {
            return Some(ts);
        }
    }
    None
}

/// 解析 JWT payload 中的 `(exp, iat)` Unix 秒时间戳。
pub(crate) fn decode_jwt_times(token: &str) -> (Option<u64>, Option<u64>) {
    let mut parts = token.trim().split('.');
    let (Some(_header), Some(payload), Some(_sig), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return (None, None);
    };
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload));
    let Ok(bytes) = decoded else {
        return (None, None);
    };
    let Ok(Value::Object(claims)) = serde_json::from_slice::<Value>(&bytes) else {
        return (None, None);
    };
    let exp = claims.get("exp").and_then(parse_timestamp_value);
    let iat = claims.get("iat").and_then(parse_timestamp_value);
    (exp, iat)
}

/// 纯 Rust RFC3339 时间字符串解析（支持 `Z`、`±HH:MM` 与小数秒），返回 Unix 秒。
pub(crate) fn parse_rfc3339_unix_secs(input: &str) -> Option<u64> {
    let s = input.trim();
    if s.len() < 20 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let minute: u32 = s.get(14..16)?.parse().ok()?;
    let second: u32 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = s.get(19..)?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if frac_len == 0 {
            return None;
        }
        rest = after_dot.get(frac_len..)?;
    }

    let offset_secs: i64 = if rest.eq_ignore_ascii_case("Z") {
        0
    } else if rest.len() == 6
        && matches!(rest.as_bytes()[0], b'+' | b'-')
        && rest.as_bytes()[3] == b':'
    {
        let sign: i64 = if rest.as_bytes()[0] == b'+' { 1 } else { -1 };
        let oh: i64 = rest.get(1..3)?.parse().ok()?;
        let om: i64 = rest.get(4..6)?.parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day)?;
    let local_secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))?;
    let utc_secs = local_secs.checked_sub(offset_secs)?;
    u64::try_from(utc_secs).ok()
}

/// Howard Hinnant civil-to-days 算法：将公历年月日转换为距 1970-01-01 的天数。
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
            if leap { 29 } else { 28 }
        }
        _ => return None,
    };
    if day == 0 || day > max_day {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + (doe as i64) - 719_468)
}

/// 检测一条 KeyPool 明文是否为包含 `refresh_token` 的可刷新 OAuth 凭据。
pub(crate) fn inspect_oauth_secret(raw: &str) -> Option<OAuthSecretInfo> {
    let trimmed = raw.trim_start();
    if !trimmed.starts_with('{') {
        return None;
    }
    let Value::Object(map) = serde_json::from_str::<Value>(trimmed).ok()? else {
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

/// 校验 `provider#refresh` 返回的 JSON 是否为可落盘的完整凭据对象，
/// 避免非令牌响应（如 `{"refreshed": true}`）误覆盖原始密钥。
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

/// 校验当前配置中该 key_id 对应的凭据是否仍与刷新启动时的源凭据一致，
/// 防止后台刷新回写覆盖用户并发重新登录的新凭据（对应 magpie 的 `sameRefreshToken`）。
pub(crate) fn matches_refresh_origin(current_raw: &str, started: &OAuthSecretInfo) -> bool {
    if secret_fingerprint(current_raw) == started.secret_sha256 {
        return true;
    }
    inspect_oauth_secret(current_raw).is_some_and(|cur| {
        !started.refresh_token.is_empty() && cur.refresh_token == started.refresh_token
    })
}
