use std::sync::OnceLock;

const SECS_PER_MIN: i64 = 60;
const SECS_PER_HOUR: i64 = 3_600;
const SECS_PER_DAY: i64 = 86_400;

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

#[must_use]
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[must_use]
pub fn days_from_civil_checked(year: i64, month: u32, day: u32) -> Option<i64> {
    let max_day = days_in_month(year, month);
    if max_day == 0 || day == 0 || day > max_day {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

pub fn split_iso8601_time_and_offset(time_part: &str) -> Option<(&str, i64)> {
    let trimmed = time_part.trim();
    if let Some(stripped) = trimmed
        .strip_suffix('Z')
        .or_else(|| trimmed.strip_suffix('z'))
    {
        return Some((stripped, 0));
    }
    if let Some(idx) = trimmed.rfind(['+', '-'])
        && idx > 0
    {
        let off = parse_signed_hm_offset(&trimmed[idx..])?;
        return Some((&trimmed[..idx], i64::from(off)));
    }
    Some((trimmed, 0))
}

pub fn parse_iso8601_unix_secs(input: &str, require_tz: bool) -> Option<u64> {
    let trimmed = input.trim();
    let sep = trimmed.find(['T', 't', ' '])?;
    let (date_part, rest_with_sep) = trimmed.split_at(sep);
    let time_part = &rest_with_sep[1..];
    let mut d_it = date_part.split('-');
    let year: i64 = d_it.next()?.parse().ok()?;
    let month: u32 = d_it.next()?.parse().ok()?;
    let day: u32 = d_it.next()?.parse().ok()?;
    if d_it.next().is_some() {
        return None;
    }
    let days = days_from_civil_checked(year, month, day)?;

    let (time_no_tz, offset_secs) = if let Some(stripped) = time_part
        .strip_suffix('Z')
        .or_else(|| time_part.strip_suffix('z'))
    {
        (stripped, 0i64)
    } else if let Some(idx) = time_part.rfind(['+', '-'])
        && idx > 0
    {
        let off = parse_signed_hm_offset(&time_part[idx..])?;
        (&time_part[..idx], i64::from(off))
    } else if require_tz {
        return None;
    } else {
        (time_part, 0i64)
    };

    let time_clean = match time_no_tz.split_once('.') {
        Some((head, frac)) => {
            if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            head
        }
        None => time_no_tz,
    };

    let mut t_it = time_clean.split(':');
    let hour: u32 = t_it.next()?.parse().ok()?;
    let minute: u32 = t_it.next()?.parse().ok()?;
    let second: u32 = match t_it.next() {
        Some(s) => s.parse().ok()?,
        None if !require_tz => 0,
        None => return None,
    };
    if t_it.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let local_secs = days.checked_mul(SECS_PER_DAY)?.checked_add(
        i64::from(hour) * SECS_PER_HOUR + i64::from(minute) * SECS_PER_MIN + i64::from(second),
    )?;
    let utc_secs = local_secs.checked_sub(offset_secs)?;
    u64::try_from(utc_secs).ok()
}

pub fn parse_rfc3339_unix_secs(input: &str) -> Option<u64> {
    parse_iso8601_unix_secs(input, true)
}

#[must_use]
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

pub fn parse_tz_env_value(raw: &str) -> Option<i32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("UTC")
        || trimmed.eq_ignore_ascii_case("GMT")
        || trimmed.eq_ignore_ascii_case("Z")
    {
        return Some(0);
    }
    let rest = if let Some((head, tail)) = trimmed.get(..3).zip(trimmed.get(3..))
        && (head.eq_ignore_ascii_case("UTC") || head.eq_ignore_ascii_case("GMT"))
    {
        tail.trim()
    } else {
        trimmed
    };
    parse_signed_hm_offset(rest)
}

fn parse_signed_hm_offset(s: &str) -> Option<i32> {
    let sign = if let Some(r) = s.strip_prefix('+') {
        let _ = r;
        1i32
    } else if s.starts_with('-') {
        -1i32
    } else {
        return None;
    };
    let body = &s[1..];
    let (h_str, m_str) = match body.split_once(':') {
        Some((h, m)) => (h, m),
        None if body.len() == 4 && body.bytes().all(|b| b.is_ascii_digit()) => {
            (&body[..2], &body[2..])
        }
        None => (body, "0"),
    };
    let hours: i32 = h_str.parse().ok()?;
    let mins: i32 = m_str.parse().ok()?;
    if hours > 23 || mins > 59 {
        return None;
    }
    Some(sign * (hours * 3_600 + mins * 60))
}

#[cfg(any(unix, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct TzifType {
    utoff: i32,
}

#[cfg(any(unix, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct TzifData {
    transitions: Vec<i64>,
    type_indices: Vec<u8>,
    types: Vec<TzifType>,
}

#[cfg(any(unix, test))]
impl TzifData {
    fn offset_at(&self, unix_secs: i64) -> Option<i32> {
        if self.types.is_empty() {
            return None;
        }
        if self.transitions.is_empty() || unix_secs < self.transitions[0] {
            return Some(self.types[0].utoff);
        }
        let idx = self.transitions.partition_point(|&t| t <= unix_secs);
        let trans_idx = idx.saturating_sub(1);
        let type_idx = usize::from(*self.type_indices.get(trans_idx)?);
        self.types.get(type_idx).map(|t| t.utoff)
    }
}

#[cfg(any(unix, test))]
fn read_be_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(slice))
}

#[cfg(any(unix, test))]
fn read_be_i32(bytes: &[u8], off: usize) -> Option<i32> {
    let slice: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    Some(i32::from_be_bytes(slice))
}

#[cfg(any(unix, test))]
fn read_be_i64(bytes: &[u8], off: usize) -> Option<i64> {
    let slice: [u8; 8] = bytes.get(off..off + 8)?.try_into().ok()?;
    Some(i64::from_be_bytes(slice))
}

#[cfg(any(unix, test))]
#[derive(Debug, Clone, Copy)]
struct TzifHeader {
    version: u8,
    isutcnt: usize,
    isstdcnt: usize,
    leapcnt: usize,
    timecnt: usize,
    typecnt: usize,
    charcnt: usize,
}

#[cfg(any(unix, test))]
fn parse_tzif_header(bytes: &[u8], off: usize) -> Option<TzifHeader> {
    let hdr = bytes.get(off..off + 44)?;
    if &hdr[0..4] != b"TZif" {
        return None;
    }
    let version = hdr[4];
    if !matches!(version, 0 | b'2'..=b'4') {
        return None;
    }
    Some(TzifHeader {
        version,
        isutcnt: usize::try_from(read_be_u32(hdr, 20)?).ok()?,
        isstdcnt: usize::try_from(read_be_u32(hdr, 24)?).ok()?,
        leapcnt: usize::try_from(read_be_u32(hdr, 28)?).ok()?,
        timecnt: usize::try_from(read_be_u32(hdr, 32)?).ok()?,
        typecnt: usize::try_from(read_be_u32(hdr, 36)?).ok()?,
        charcnt: usize::try_from(read_be_u32(hdr, 40)?).ok()?,
    })
}

#[cfg(any(unix, test))]
fn tzif_body_len(h: TzifHeader, time_bytes: usize, leap_bytes: usize) -> Option<usize> {
    let t1 = h.timecnt.checked_mul(time_bytes)?;
    let t2 = h.timecnt;
    let ty = h.typecnt.checked_mul(6)?;
    let lp = h.leapcnt.checked_mul(leap_bytes)?;
    t1.checked_add(t2)?
        .checked_add(ty)?
        .checked_add(h.charcnt)?
        .checked_add(lp)?
        .checked_add(h.isstdcnt)?
        .checked_add(h.isutcnt)
}

#[cfg(any(unix, test))]
fn parse_tzif(bytes: &[u8]) -> Option<TzifData> {
    let h1 = parse_tzif_header(bytes, 0)?;
    let (data_off, header, time_size) = if matches!(h1.version, b'2'..=b'4') {
        let v1_body = tzif_body_len(h1, 4, 8)?;
        let h2_off = 44usize.checked_add(v1_body)?;
        let h2 = parse_tzif_header(bytes, h2_off)?;
        (h2_off + 44, h2, 8usize)
    } else {
        (44usize, h1, 4usize)
    };

    if header.typecnt == 0 {
        return None;
    }
    let trans_len = header.timecnt.checked_mul(time_size)?;
    let idx_off = data_off.checked_add(trans_len)?;
    let types_off = idx_off.checked_add(header.timecnt)?;
    let types_end = types_off.checked_add(header.typecnt.checked_mul(6)?)?;
    if types_end > bytes.len() {
        return None;
    }

    let mut transitions = Vec::with_capacity(header.timecnt);
    for i in 0..header.timecnt {
        let pos = data_off + i * time_size;
        let t = if time_size == 8 {
            read_be_i64(bytes, pos)?
        } else {
            i64::from(read_be_i32(bytes, pos)?)
        };
        transitions.push(t);
    }

    let type_indices = bytes[idx_off..types_off].to_vec();
    let mut types = Vec::with_capacity(header.typecnt);
    for i in 0..header.typecnt {
        let pos = types_off + i * 6;
        let utoff = read_be_i32(bytes, pos)?;
        types.push(TzifType { utoff });
    }

    for &ti in &type_indices {
        if usize::from(ti) >= types.len() {
            return None;
        }
    }

    Some(TzifData {
        transitions,
        type_indices,
        types,
    })
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WinSystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct WindowsTzInfo {
    active_time_bias_mins: Option<i32>,
    bias_mins: i32,
    standard_bias_mins: i32,
    daylight_bias_mins: i32,
    dynamic_dst_disabled: bool,
    standard_start: Option<WinSystemTime>,
    daylight_start: Option<WinSystemTime>,
}

#[cfg(any(windows, test))]
fn parse_reg_dword_i32(raw: &str) -> Option<i32> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).ok().map(|u| u as i32)
    } else {
        trimmed.parse::<i32>().ok()
    }
}

#[cfg(any(windows, test))]
fn parse_win_system_time_hex(raw: &str) -> Option<WinSystemTime> {
    let hex = raw.trim();
    if hex.len() < 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0u8; 16];
    for i in 0..16 {
        bytes[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    let u16_at = |idx: usize| u16::from_le_bytes([bytes[idx], bytes[idx + 1]]);
    let month = u16_at(2);
    if month == 0 {
        return None;
    }
    Some(WinSystemTime {
        year: u16_at(0),
        month,
        day_of_week: u16_at(4),
        day: u16_at(6),
        hour: u16_at(8),
        minute: u16_at(10),
        second: u16_at(12),
    })
}

#[cfg(any(windows, test))]
fn parse_windows_tz_reg_output(stdout: &str) -> Option<WindowsTzInfo> {
    let mut active_time_bias_mins = None;
    let mut bias_mins = None;
    let mut standard_bias_mins = 0i32;
    let mut daylight_bias_mins = 0i32;
    let mut dynamic_dst_disabled = false;
    let mut standard_start = None;
    let mut daylight_start = None;

    for line in stdout.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 3 || !tokens[1].starts_with("REG_") {
            continue;
        }
        let name = tokens[0];
        let val = tokens[2];
        if name.eq_ignore_ascii_case("ActiveTimeBias") {
            active_time_bias_mins = parse_reg_dword_i32(val);
        } else if name.eq_ignore_ascii_case("Bias") {
            bias_mins = parse_reg_dword_i32(val);
        } else if name.eq_ignore_ascii_case("StandardBias") {
            standard_bias_mins = parse_reg_dword_i32(val).unwrap_or(0);
        } else if name.eq_ignore_ascii_case("DaylightBias") {
            daylight_bias_mins = parse_reg_dword_i32(val).unwrap_or(0);
        } else if name.eq_ignore_ascii_case("DynamicDaylightTimeDisabled") {
            dynamic_dst_disabled = parse_reg_dword_i32(val).unwrap_or(0) != 0;
        } else if name.eq_ignore_ascii_case("StandardStart") {
            standard_start = parse_win_system_time_hex(val);
        } else if name.eq_ignore_ascii_case("DaylightStart") {
            daylight_start = parse_win_system_time_hex(val);
        }
    }

    let bias_mins = bias_mins.or(active_time_bias_mins)?;
    Some(WindowsTzInfo {
        active_time_bias_mins,
        bias_mins,
        standard_bias_mins,
        daylight_bias_mins,
        dynamic_dst_disabled,
        standard_start,
        daylight_start,
    })
}

#[cfg(any(windows, test))]
fn weekday_sunday0(days_since_epoch: i64) -> u16 {
    ((days_since_epoch + 4).rem_euclid(7)) as u16
}

#[cfg(any(windows, test))]
fn resolve_win_transition_utc_secs(year: i64, rule: WinSystemTime, wall_bias_mins: i32) -> i64 {
    let target_year = if rule.year == 0 {
        year
    } else {
        i64::from(rule.year)
    };
    let month = u32::from(rule.month.clamp(1, 12));
    let day = if rule.year != 0 {
        u32::from(rule.day).clamp(1, days_in_month(target_year, month))
    } else {
        let first_days = days_from_civil(target_year, month, 1);
        let first_wd = weekday_sunday0(first_days);
        let offset = (rule.day_of_week + 7 - first_wd) % 7;
        let max_d = days_in_month(target_year, month);
        let nth = u32::from(rule.day.clamp(1, 5));
        let mut candidate = 1 + u32::from(offset) + (nth - 1) * 7;
        while candidate > max_d {
            candidate = candidate.saturating_sub(7);
        }
        candidate
    };
    let local_secs = days_from_civil(target_year, month, day) * SECS_PER_DAY
        + i64::from(rule.hour) * SECS_PER_HOUR
        + i64::from(rule.minute) * SECS_PER_MIN
        + i64::from(rule.second);
    local_secs + i64::from(wall_bias_mins) * SECS_PER_MIN
}

#[cfg(any(windows, test))]
impl WindowsTzInfo {
    fn offset_secs_at(&self, unix_secs: i64) -> i32 {
        let std_offset_secs = -(self.bias_mins.saturating_add(self.standard_bias_mins)) * 60;
        if self.dynamic_dst_disabled {
            return std_offset_secs;
        }
        let (Some(std_rule), Some(dst_rule)) = (self.standard_start, self.daylight_start) else {
            return self
                .active_time_bias_mins
                .map_or(std_offset_secs, |b| -b * 60);
        };
        let approx_days = (unix_secs + i64::from(std_offset_secs)).div_euclid(SECS_PER_DAY);
        let (year, _, _) = civil_from_days(approx_days);
        let dst_start_utc = resolve_win_transition_utc_secs(
            year,
            dst_rule,
            self.bias_mins + self.standard_bias_mins,
        );
        let std_start_utc = resolve_win_transition_utc_secs(
            year,
            std_rule,
            self.bias_mins + self.daylight_bias_mins,
        );
        let in_dst = if dst_start_utc < std_start_utc {
            unix_secs >= dst_start_utc && unix_secs < std_start_utc
        } else {
            unix_secs >= dst_start_utc || unix_secs < std_start_utc
        };
        if in_dst {
            -(self.bias_mins.saturating_add(self.daylight_bias_mins)) * 60
        } else {
            std_offset_secs
        }
    }
}

#[cfg(windows)]
fn load_windows_tz() -> Option<&'static WindowsTzInfo> {
    static WIN_TZ: OnceLock<Option<WindowsTzInfo>> = OnceLock::new();
    WIN_TZ
        .get_or_init(|| {
            let mut cmd = std::process::Command::new("reg.exe");
            cmd.args([
                "query",
                r"HKLM\SYSTEM\CurrentControlSet\Control\TimeZoneInformation",
            ]);
            crate::process::configure_no_window(&mut cmd);
            let out = cmd.output().ok()?;
            if !out.status.success() {
                return None;
            }
            let stdout = String::from_utf8_lossy(&out.stdout);
            parse_windows_tz_reg_output(&stdout)
        })
        .as_ref()
}

#[cfg(unix)]
fn load_unix_tzif() -> Option<&'static TzifData> {
    static UNIX_TZIF: OnceLock<Option<TzifData>> = OnceLock::new();
    UNIX_TZIF
        .get_or_init(|| {
            let bytes = std::fs::read("/etc/localtime").ok()?;
            parse_tzif(&bytes)
        })
        .as_ref()
}

#[cfg(unix)]
fn tz_override_offset(unix_secs: i64) -> Option<i32> {
    let tz = std::env::var("TZ").ok()?;
    let path = tz.trim().strip_prefix(':')?;
    let bytes = std::fs::read(path).ok()?;
    parse_tzif(&bytes)?.offset_at(unix_secs)
}

#[must_use]
pub fn local_utc_offset_secs(unix_secs: i64) -> i32 {
    if let Ok(tz) = std::env::var("TZ")
        && let Some(fixed) = parse_tz_env_value(&tz)
    {
        return fixed;
    }

    #[cfg(windows)]
    {
        load_windows_tz().map_or(0, |tz| tz.offset_secs_at(unix_secs))
    }

    #[cfg(unix)]
    {
        if let Some(off) = tz_override_offset(unix_secs) {
            return off;
        }
        load_unix_tzif()
            .and_then(|tz| tz.offset_at(unix_secs))
            .unwrap_or(0)
    }

    #[cfg(not(any(windows, unix)))]
    {
        let _ = unix_secs;
        0
    }
}

#[must_use]
pub fn civil_local_from_unix_secs(unix_secs: u64) -> (i64, u32, u32, u32, u32, u32, i32) {
    let unix_i64 = i64::try_from(unix_secs).unwrap_or(i64::MAX);
    let offset_secs = local_utc_offset_secs(unix_i64);
    let local_secs = unix_i64.saturating_add(i64::from(offset_secs));
    let days = local_secs.div_euclid(SECS_PER_DAY);
    let rem = local_secs.rem_euclid(SECS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    let hour = (rem / SECS_PER_HOUR) as u32;
    let minute = ((rem % SECS_PER_HOUR) / SECS_PER_MIN) as u32;
    let second = (rem % SECS_PER_MIN) as u32;
    (year, month, day, hour, minute, second, offset_secs)
}

#[must_use]
pub fn format_local_rfc3339_millis(unix_ms: u64) -> String {
    let secs = unix_ms / 1_000;
    let millis = (unix_ms % 1_000) as u32;
    let (year, month, day, hour, minute, second, offset_secs) = civil_local_from_unix_secs(secs);
    let sign = if offset_secs >= 0 { '+' } else { '-' };
    let abs_off = offset_secs.unsigned_abs();
    let off_hours = abs_off / 3_600;
    let off_mins = (abs_off % 3_600) / 60;
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}{sign}{off_hours:02}:{off_mins:02}"
    )
}

#[must_use]
pub fn local_ymd_string(unix_secs: u64) -> String {
    let (year, month, day, _, _, _, _) = civil_local_from_unix_secs(unix_secs);
    format!("{year:04}-{month:02}-{day:02}")
}

#[must_use]
pub fn local_day_start_unix_secs(unix_secs: u64) -> u64 {
    let (year, month, day, _, _, _, offset_now) = civil_local_from_unix_secs(unix_secs);
    let midnight_local = days_from_civil(year, month, day) * SECS_PER_DAY;
    let candidate_utc = midnight_local.saturating_sub(i64::from(offset_now));
    let offset_midnight = local_utc_offset_secs(candidate_utc);
    let exact_utc = midnight_local.saturating_sub(i64::from(offset_midnight));
    u64::try_from(exact_utc.max(0)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tz_env_values() {
        assert_eq!(parse_tz_env_value("UTC"), Some(0));
        assert_eq!(parse_tz_env_value("GMT"), Some(0));
        assert_eq!(parse_tz_env_value("Z"), Some(0));
        assert_eq!(parse_tz_env_value("+08:00"), Some(28_800));
        assert_eq!(parse_tz_env_value("-05:30"), Some(-19_800));
        assert_eq!(parse_tz_env_value("UTC+09:00"), Some(32_400));
        assert_eq!(parse_tz_env_value("GMT-04"), Some(-14_400));
        assert_eq!(parse_tz_env_value("+0800"), Some(28_800));
        assert_eq!(parse_tz_env_value("invalid"), None);
    }

    #[test]
    fn parses_synthetic_tzif_v2_and_resolves_transitions() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"TZif2");
        buf.extend_from_slice(&[0u8; 15]);
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&1u32.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&0i32.to_be_bytes());
        buf.push(0);
        buf.push(0);

        buf.extend_from_slice(b"TZif2");
        buf.extend_from_slice(&[0u8; 15]);
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&2u32.to_be_bytes());
        buf.extend_from_slice(&2u32.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&1_000i64.to_be_bytes());
        buf.extend_from_slice(&2_000i64.to_be_bytes());
        buf.push(1);
        buf.push(0);
        buf.extend_from_slice(&28_800i32.to_be_bytes());
        buf.push(0);
        buf.push(0);
        buf.extend_from_slice(&32_400i32.to_be_bytes());
        buf.push(1);
        buf.push(0);

        let parsed = parse_tzif(&buf).expect("valid TZif v2");
        assert_eq!(parsed.offset_at(500), Some(28_800));
        assert_eq!(parsed.offset_at(1_000), Some(32_400));
        assert_eq!(parsed.offset_at(1_500), Some(32_400));
        assert_eq!(parsed.offset_at(2_000), Some(28_800));
    }

    #[test]
    fn parses_windows_registry_tz_fixed_and_dst() {
        let china = r"
HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Control\TimeZoneInformation
    ActiveTimeBias    REG_DWORD    0xfffffe20
    Bias    REG_DWORD    0xfffffe20
    DaylightBias    REG_DWORD    0xffffffc4
    DaylightStart    REG_BINARY    00000000000000000000000000000000
    DynamicDaylightTimeDisabled    REG_DWORD    0x0
    StandardBias    REG_DWORD    0x0
    StandardStart    REG_BINARY    00000000000000000000000000000000
";
        let cn = parse_windows_tz_reg_output(china).expect("china tz");
        assert_eq!(cn.offset_secs_at(1_700_000_000), 28_800);

        let pacific = r"
HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Control\TimeZoneInformation
    Bias    REG_DWORD    0x1e0
    DaylightBias    REG_DWORD    0xffffffc4
    DaylightStart    REG_BINARY    00000300000002000200000000000000
    DynamicDaylightTimeDisabled    REG_DWORD    0x0
    StandardBias    REG_DWORD    0x0
    StandardStart    REG_BINARY    00000b00000001000200000000000000
";
        let pt = parse_windows_tz_reg_output(pacific).expect("pacific tz");
        let july = days_from_civil(2026, 7, 1) * SECS_PER_DAY + 12 * 3600;
        assert_eq!(pt.offset_secs_at(july), -25_200);
        let jan = days_from_civil(2026, 1, 15) * SECS_PER_DAY + 12 * 3600;
        assert_eq!(pt.offset_secs_at(jan), -28_800);
    }

    #[test]
    fn civil_local_and_day_start_are_consistent() {
        let now = crate::now_unix_secs();
        let ymd = local_ymd_string(now);
        assert_eq!(ymd.len(), 10);
        let start = local_day_start_unix_secs(now);
        assert!(start <= now);
        assert!(now - start < 86_400 + 7_200);
        let (y, m, d, h, min, s, _) = civil_local_from_unix_secs(start);
        assert_eq!(format!("{y:04}-{m:02}-{d:02}"), ymd);
        assert_eq!((h, min, s), (0, 0, 0));

        let rfc = format_local_rfc3339_millis(1_700_000_000_123);
        assert!(rfc.contains(".123"));
        assert!(rfc.len() == 29);

        assert_eq!(parse_tz_env_value("éé+8"), None);
        assert_eq!(parse_tz_env_value("中+8"), None);
        assert_eq!(parse_tz_env_value("UTC+08:00"), Some(28_800));
    }
}
