#[cfg(any(windows, unix))]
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
        2 if is_leap_year(year) => 29,
        2 => 28,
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
    (max_day != 0 && day != 0 && day <= max_day).then(|| days_from_civil(year, month, day))
}

fn split_time_tz(time_part: &str, require_tz: bool) -> Option<(&str, i64)> {
    let trimmed = time_part.trim();
    if let Some(s) = trimmed
        .strip_suffix('Z')
        .or_else(|| trimmed.strip_suffix('z'))
    {
        return Some((s, 0));
    }
    if let Some(idx) = trimmed.rfind(['+', '-'])
        && idx > 0
    {
        return Some((
            &trimmed[..idx],
            i64::from(parse_signed_hm_offset(&trimmed[idx..])?),
        ));
    }
    (!require_tz).then_some((trimmed, 0))
}

pub fn parse_iso8601_unix_secs(input: &str, require_tz: bool) -> Option<u64> {
    let trimmed = input.trim();
    let (date_part, rest) = trimmed.split_at(trimmed.find(['T', 't', ' '])?);
    let mut d = date_part.split('-');
    let (year, month, day): (i64, u32, u32) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    if d.next().is_some() {
        return None;
    }
    let days = days_from_civil_checked(year, month, day)?;
    let (time_no_tz, offset_secs) = split_time_tz(&rest[1..], require_tz)?;
    let time_clean = match time_no_tz.split_once('.') {
        Some((head, frac)) if !frac.is_empty() && frac.bytes().all(|b| b.is_ascii_digit()) => head,
        Some(_) => return None,
        None => time_no_tz,
    };
    let mut t = time_clean.split(':');
    let hour: u32 = t.next()?.parse().ok()?;
    let minute: u32 = t.next()?.parse().ok()?;
    let second: u32 = match t.next() {
        Some(s) => s.parse().ok()?,
        None if !require_tz => 0,
        None => return None,
    };
    if t.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let local_secs = days.checked_mul(SECS_PER_DAY)?.checked_add(
        i64::from(hour) * SECS_PER_HOUR + i64::from(minute) * SECS_PER_MIN + i64::from(second),
    )?;
    u64::try_from(local_secs.checked_sub(offset_secs)?).ok()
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
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

pub fn parse_tz_env_value(raw: &str) -> Option<i32> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if t.eq_ignore_ascii_case("UTC") || t.eq_ignore_ascii_case("GMT") || t.eq_ignore_ascii_case("Z")
    {
        return Some(0);
    }
    let rest = t
        .get(..3)
        .zip(t.get(3..))
        .filter(|(h, _)| h.eq_ignore_ascii_case("UTC") || h.eq_ignore_ascii_case("GMT"))
        .map_or(t, |(_, tail)| tail.trim());
    parse_signed_hm_offset(rest)
}

fn parse_signed_hm_offset(s: &str) -> Option<i32> {
    let sign = if s.starts_with('+') {
        1i32
    } else if s.starts_with('-') {
        -1i32
    } else {
        return None;
    };
    let body = &s[1..];
    let (h_str, m_str) = match body.split_once(':') {
        Some(pair) => pair,
        None if body.len() == 4 && body.bytes().all(|b| b.is_ascii_digit()) => {
            (&body[..2], &body[2..])
        }
        None => (body, "0"),
    };
    let (hours, mins): (i32, i32) = (h_str.parse().ok()?, m_str.parse().ok()?);
    (hours <= 23 && mins <= 59).then_some(sign * (hours * 3_600 + mins * 60))
}

#[cfg(unix)]
struct TzifData {
    transitions: Vec<i64>,
    type_indices: Vec<u8>,
    utoffs: Vec<i32>,
}

#[cfg(unix)]
impl TzifData {
    fn offset_at(&self, unix_secs: i64) -> Option<i32> {
        if self.utoffs.is_empty() {
            return None;
        }
        if self.transitions.is_empty() || unix_secs < self.transitions[0] {
            return Some(self.utoffs[0]);
        }
        let ti = self
            .transitions
            .partition_point(|&t| t <= unix_secs)
            .saturating_sub(1);
        self.utoffs
            .get(usize::from(*self.type_indices.get(ti)?))
            .copied()
    }
}

#[cfg(unix)]
fn read_be4(bytes: &[u8], off: usize) -> Option<[u8; 4]> {
    bytes.get(off..off + 4)?.try_into().ok()
}

#[cfg(unix)]
fn parse_tzif_header(
    bytes: &[u8],
    off: usize,
) -> Option<(u8, usize, usize, usize, usize, usize, usize)> {
    let hdr = bytes.get(off..off + 44)?;
    let ver = hdr[4];
    if &hdr[0..4] != b"TZif" || !matches!(ver, 0 | b'2'..=b'4') {
        return None;
    }
    let u = |o| usize::try_from(u32::from_be_bytes(read_be4(hdr, o)?)).ok();
    Some((ver, u(20)?, u(24)?, u(28)?, u(32)?, u(36)?, u(40)?))
}

#[cfg(unix)]
fn parse_tzif(bytes: &[u8]) -> Option<TzifData> {
    let h1 = parse_tzif_header(bytes, 0)?;
    let (data_off, (_, _, _, _, timecnt, typecnt, _), time_size) = if matches!(h1.0, b'2'..=b'4') {
        let v1_body =
            h1.4.checked_mul(4)?
                .checked_add(h1.4)?
                .checked_add(h1.5.checked_mul(6)?)?
                .checked_add(h1.6)?
                .checked_add(h1.3.checked_mul(8)?)?
                .checked_add(h1.2)?
                .checked_add(h1.1)?;
        let h2_off = 44usize.checked_add(v1_body)?;
        (h2_off + 44, parse_tzif_header(bytes, h2_off)?, 8usize)
    } else {
        (44usize, h1, 4usize)
    };
    if typecnt == 0 {
        return None;
    }
    let idx_off = data_off.checked_add(timecnt.checked_mul(time_size)?)?;
    let types_off = idx_off.checked_add(timecnt)?;
    if types_off.checked_add(typecnt.checked_mul(6)?)? > bytes.len() {
        return None;
    }
    let mut transitions = Vec::with_capacity(timecnt);
    for i in 0..timecnt {
        let pos = data_off + i * time_size;
        let t = if time_size == 8 {
            i64::from_be_bytes(bytes.get(pos..pos + 8)?.try_into().ok()?)
        } else {
            i64::from(i32::from_be_bytes(read_be4(bytes, pos)?))
        };
        transitions.push(t);
    }
    let type_indices = bytes[idx_off..types_off].to_vec();
    let mut utoffs = Vec::with_capacity(typecnt);
    for i in 0..typecnt {
        utoffs.push(i32::from_be_bytes(read_be4(bytes, types_off + i * 6)?));
    }
    if type_indices
        .iter()
        .any(|&ti| usize::from(ti) >= utoffs.len())
    {
        return None;
    }
    Some(TzifData {
        transitions,
        type_indices,
        utoffs,
    })
}

#[cfg(windows)]
#[derive(Clone, Copy)]
struct WinSystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
}

#[cfg(windows)]
struct WindowsTzInfo {
    active_time_bias_mins: Option<i32>,
    bias_mins: i32,
    standard_bias_mins: i32,
    daylight_bias_mins: i32,
    standard_start: Option<WinSystemTime>,
    daylight_start: Option<WinSystemTime>,
}

#[cfg(windows)]
fn resolve_win_transition_utc_secs(year: i64, rule: WinSystemTime, wall_bias_mins: i32) -> i64 {
    let target_year = if rule.year == 0 {
        year
    } else {
        i64::from(rule.year)
    };
    let month = u32::from(rule.month.clamp(1, 12));
    let max_d = days_in_month(target_year, month);
    let day = if rule.year != 0 {
        u32::from(rule.day).clamp(1, max_d)
    } else {
        let first_wd = ((days_from_civil(target_year, month, 1) + 4).rem_euclid(7)) as u16;
        let offset = u32::from((rule.day_of_week + 7 - first_wd) % 7);
        let mut candidate = 1 + offset + (u32::from(rule.day.clamp(1, 5)) - 1) * 7;
        while candidate > max_d {
            candidate = candidate.saturating_sub(7);
        }
        candidate
    };
    days_from_civil(target_year, month, day) * SECS_PER_DAY
        + i64::from(rule.hour) * SECS_PER_HOUR
        + i64::from(rule.minute) * SECS_PER_MIN
        + i64::from(rule.second)
        + i64::from(wall_bias_mins) * SECS_PER_MIN
}

#[cfg(windows)]
impl WindowsTzInfo {
    fn offset_secs_at(&self, unix_secs: i64) -> i32 {
        let std_off = -(self.bias_mins.saturating_add(self.standard_bias_mins)) * 60;
        let (Some(std_rule), Some(dst_rule)) = (self.standard_start, self.daylight_start) else {
            return self.active_time_bias_mins.map_or(std_off, |b| -b * 60);
        };
        let (year, _, _) =
            civil_from_days((unix_secs + i64::from(std_off)).div_euclid(SECS_PER_DAY));
        let dst_utc = resolve_win_transition_utc_secs(
            year,
            dst_rule,
            self.bias_mins + self.standard_bias_mins,
        );
        let std_utc = resolve_win_transition_utc_secs(
            year,
            std_rule,
            self.bias_mins + self.daylight_bias_mins,
        );
        let in_dst = if dst_utc < std_utc {
            unix_secs >= dst_utc && unix_secs < std_utc
        } else {
            unix_secs >= dst_utc || unix_secs < std_utc
        };
        if in_dst {
            -(self.bias_mins.saturating_add(self.daylight_bias_mins)) * 60
        } else {
            std_off
        }
    }
}

#[cfg(windows)]
fn load_windows_tz() -> Option<&'static WindowsTzInfo> {
    #[repr(C)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTimeWin,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTimeWin,
        daylight_bias: i32,
    }
    #[link(name = "kernel32")]
    #[expect(unsafe_code)]
    unsafe extern "system" {
        fn GetTimeZoneInformation(lp_time_zone_information: *mut TimeZoneInformation) -> u32;
    }
    static WIN_TZ: OnceLock<Option<WindowsTzInfo>> = OnceLock::new();
    WIN_TZ
        .get_or_init(|| {
            let mut info = std::mem::MaybeUninit::<TimeZoneInformation>::zeroed();
            #[expect(unsafe_code)]
            let rc = unsafe { GetTimeZoneInformation(info.as_mut_ptr()) };
            if rc == u32::MAX {
                return None;
            }
            #[expect(unsafe_code)]
            let tzi = unsafe { info.assume_init() };
            let to_rule = |st: SystemTimeWin| {
                (st.month != 0).then_some(WinSystemTime {
                    year: st.year,
                    month: st.month,
                    day_of_week: st.day_of_week,
                    day: st.day,
                    hour: st.hour,
                    minute: st.minute,
                    second: st.second,
                })
            };
            let active_time_bias_mins = Some(match rc {
                1 => tzi.bias.saturating_add(tzi.standard_bias),
                2 => tzi.bias.saturating_add(tzi.daylight_bias),
                _ => tzi.bias,
            });
            Some(WindowsTzInfo {
                active_time_bias_mins,
                bias_mins: tzi.bias,
                standard_bias_mins: tzi.standard_bias,
                daylight_bias_mins: tzi.daylight_bias,
                standard_start: to_rule(tzi.standard_date),
                daylight_start: to_rule(tzi.daylight_date),
            })
        })
        .as_ref()
}

#[cfg(unix)]
fn load_unix_tzif() -> Option<&'static TzifData> {
    static UNIX_TZIF: OnceLock<Option<TzifData>> = OnceLock::new();
    UNIX_TZIF
        .get_or_init(|| parse_tzif(&std::fs::read("/etc/localtime").ok()?))
        .as_ref()
}

enum TzEnvSource {
    Fixed(i32),
    #[cfg(unix)]
    Tzif(TzifData),
    System,
}

fn cached_tz_env() -> &'static TzEnvSource {
    static TZ_ENV: OnceLock<TzEnvSource> = OnceLock::new();
    TZ_ENV.get_or_init(|| {
        if let Ok(tz) = std::env::var("TZ") {
            if let Some(fixed) = parse_tz_env_value(&tz) {
                return TzEnvSource::Fixed(fixed);
            }
            #[cfg(unix)]
            if let Some(path) = tz.trim().strip_prefix(':')
                && let Ok(bytes) = std::fs::read(path)
                && let Some(data) = parse_tzif(&bytes)
            {
                return TzEnvSource::Tzif(data);
            }
        }
        TzEnvSource::System
    })
}

#[must_use]
pub fn local_utc_offset_secs(unix_secs: i64) -> i32 {
    match cached_tz_env() {
        TzEnvSource::Fixed(off) => return *off,
        #[cfg(unix)]
        TzEnvSource::Tzif(data) => {
            if let Some(off) = data.offset_at(unix_secs) {
                return off;
            }
        }
        TzEnvSource::System => {}
    }
    #[cfg(windows)]
    {
        load_windows_tz().map_or(0, |tz| tz.offset_secs_at(unix_secs))
    }
    #[cfg(unix)]
    {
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
    let (year, month, day) = civil_from_days(local_secs.div_euclid(SECS_PER_DAY));
    let rem = local_secs.rem_euclid(SECS_PER_DAY);
    (
        year,
        month,
        day,
        (rem / SECS_PER_HOUR) as u32,
        ((rem % SECS_PER_HOUR) / SECS_PER_MIN) as u32,
        (rem % SECS_PER_MIN) as u32,
        offset_secs,
    )
}

#[must_use]
pub fn format_local_rfc3339_millis(unix_ms: u64) -> String {
    let (year, month, day, hour, minute, second, offset_secs) =
        civil_local_from_unix_secs(unix_ms / 1_000);
    let millis = (unix_ms % 1_000) as u32;
    let sign = if offset_secs >= 0 { '+' } else { '-' };
    let abs_off = offset_secs.unsigned_abs();
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}{sign}{:02}:{:02}",
        abs_off / 3_600,
        (abs_off % 3_600) / 60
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
    let offset_midnight =
        local_utc_offset_secs(midnight_local.saturating_sub(i64::from(offset_now)));
    u64::try_from(
        midnight_local
            .saturating_sub(i64::from(offset_midnight))
            .max(0),
    )
    .unwrap_or(0)
}
