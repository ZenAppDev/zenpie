#[cfg(target_os = "macos")]
use std::process::Command;
#[cfg(any(windows, target_os = "macos"))]
use std::sync::{Mutex, OnceLock, PoisonError};
#[cfg(any(windows, target_os = "macos"))]
use std::time::{Duration, Instant};

use super::{clean_opt, normalize_no_proxy};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct ProxyEndpoints {
    pub(super) http: Option<String>,
    pub(super) https: Option<String>,
    pub(super) all: Option<String>,
    pub(super) no_proxy: Option<String>,
}

impl ProxyEndpoints {
    pub(super) fn is_empty(&self) -> bool {
        self.http.is_none() && self.https.is_none() && self.all.is_none()
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn normalize_os_proxy_url(raw: &str, default_scheme: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("://") {
        Some(trimmed.to_string())
    } else {
        Some(format!("{default_scheme}://{trimmed}"))
    }
}

pub(super) fn push_no_proxy_token(raw: &str, push_unique: &mut impl FnMut(String)) {
    let token = raw.trim();
    if token.is_empty() {
        return;
    }
    if token.eq_ignore_ascii_case("<local>") {
        push_unique("localhost".into());
        push_unique("127.0.0.1".into());
        push_unique("[::1]".into());
        return;
    }
    if let Some(domain) = token.strip_prefix("*.") {
        if !domain.is_empty() {
            push_unique(format!(".{domain}"));
        }
        return;
    }
    if let Some(prefix) = token.strip_suffix(".*") {
        let octets: Vec<&str> = prefix.split('.').collect();
        let all_u8 = !octets.is_empty()
            && octets.len() <= 3
            && octets.iter().all(|o| o.parse::<u8>().is_ok());
        if all_u8 {
            let cidr = match octets.len() {
                1 => format!("{}.0.0.0/8", octets[0]),
                2 => format!("{}.{}.0.0/16", octets[0], octets[1]),
                3 => format!("{}.{}.{}.0/24", octets[0], octets[1], octets[2]),
                _ => unreachable!(),
            };
            push_unique(cidr);
            return;
        }
    }
    if let Some((ip_part, mask_part)) = token.split_once('/')
        && let Ok(mask) = mask_part.parse::<u8>()
        && mask <= 32
    {
        let octets: Vec<&str> = ip_part.split('.').collect();
        let all_u8 = !octets.is_empty()
            && octets.len() <= 3
            && octets.iter().all(|o| o.parse::<u8>().is_ok());
        if all_u8 {
            let expanded = match octets.len() {
                1 => format!("{}.0.0.0/{mask}", octets[0]),
                2 => format!("{}.{}.0.0/{mask}", octets[0], octets[1]),
                3 => format!("{}.{}.{}.0/{mask}", octets[0], octets[1], octets[2]),
                _ => unreachable!(),
            };
            push_unique(expanded);
            return;
        }
    }
    push_unique(token.to_string());
}

pub(super) fn read_env_var_pair(upper: &str, lower: &str) -> Option<String> {
    std::env::var(upper)
        .ok()
        .and_then(|v| clean_opt(Some(&v)))
        .or_else(|| std::env::var(lower).ok().and_then(|v| clean_opt(Some(&v))))
}

pub(super) fn read_env_proxy_settings() -> ProxyEndpoints {
    ProxyEndpoints {
        http: read_env_var_pair("HTTP_PROXY", "http_proxy"),
        https: read_env_var_pair("HTTPS_PROXY", "https_proxy"),
        all: read_env_var_pair("ALL_PROXY", "all_proxy"),
        no_proxy: normalize_no_proxy(read_env_var_pair("NO_PROXY", "no_proxy").as_deref(), None),
    }
}

#[cfg(target_os = "macos")]
fn format_host_port_proxy(host: &str, port: Option<u16>, default_scheme: &str) -> Option<String> {
    let host = host.trim();
    if host.is_empty() {
        return None;
    }
    if host.contains("://") {
        return Some(host.to_string());
    }
    let formatted_host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let addr = match port.filter(|&p| p > 0) {
        Some(p) => format!("{formatted_host}:{p}"),
        None => formatted_host,
    };
    normalize_os_proxy_url(&addr, default_scheme)
}

#[cfg(target_os = "macos")]
pub(super) fn parse_macos_scutil_proxy(
    scutil_stdout: &str,
    env_no_proxy: Option<&str>,
) -> Option<ProxyEndpoints> {
    let mut http_enable = false;
    let mut http_host: Option<String> = None;
    let mut http_port: Option<u16> = None;

    let mut https_enable = false;
    let mut https_host: Option<String> = None;
    let mut https_port: Option<u16> = None;

    let mut socks_enable = false;
    let mut socks_host: Option<String> = None;
    let mut socks_port: Option<u16> = None;

    let mut in_exceptions = false;
    let mut exceptions: Vec<String> = Vec::new();

    for line in scutil_stdout.lines() {
        let trimmed = line.trim();
        if in_exceptions {
            if trimmed == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, val)) = trimmed.split_once(':') {
                let item = val.trim();
                if !item.is_empty() {
                    exceptions.push(item.to_string());
                }
            }
            continue;
        }
        let Some((key, val)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        if key == "ExceptionsList" && val.contains('{') {
            in_exceptions = true;
            continue;
        }
        match key {
            "HTTPEnable" => http_enable = val == "1",
            "HTTPProxy" => http_host = clean_opt(Some(val)),
            "HTTPPort" => http_port = val.parse::<u16>().ok(),
            "HTTPSEnable" => https_enable = val == "1",
            "HTTPSProxy" => https_host = clean_opt(Some(val)),
            "HTTPSPort" => https_port = val.parse::<u16>().ok(),
            "SOCKSEnable" => socks_enable = val == "1",
            "SOCKSProxy" => socks_host = clean_opt(Some(val)),
            "SOCKSPort" => socks_port = val.parse::<u16>().ok(),
            _ => {}
        }
    }

    let mut out = ProxyEndpoints::default();
    if http_enable && let Some(host) = http_host.as_deref() {
        out.http = format_host_port_proxy(host, http_port, "http");
    }
    if https_enable && let Some(host) = https_host.as_deref() {
        out.https = format_host_port_proxy(host, https_port, "http");
    }
    if socks_enable && let Some(host) = socks_host.as_deref() {
        out.all = format_host_port_proxy(host, socks_port, "socks5h");
    }
    if out.is_empty() {
        return None;
    }
    let exc_joined = (!exceptions.is_empty()).then(|| exceptions.join(","));
    out.no_proxy = normalize_no_proxy(exc_joined.as_deref(), env_no_proxy);
    Some(out)
}

#[cfg(any(windows, target_os = "macos"))]
const OS_PROXY_CACHE_TTL: Duration = Duration::from_secs(30);

#[cfg(any(windows, target_os = "macos"))]
fn cached_os_proxy(
    env_no_proxy: Option<&str>,
    probe: impl FnOnce() -> Option<(&'static str, ProxyEndpoints)>,
) -> Option<(&'static str, ProxyEndpoints)> {
    type CacheEntry = (Instant, Option<(&'static str, ProxyEndpoints)>);
    static CACHE: OnceLock<Mutex<Option<CacheEntry>>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| Mutex::new(None));
    let now = Instant::now();
    {
        let guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((ts, cached)) = guard.as_ref()
            && now.duration_since(*ts) < OS_PROXY_CACHE_TTL
        {
            return cached.clone().map(|(src, mut ep)| {
                ep.no_proxy = normalize_no_proxy(ep.no_proxy.as_deref(), env_no_proxy);
                (src, ep)
            });
        }
    }
    let fresh = probe();
    {
        let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = Some((Instant::now(), fresh.clone()));
    }
    fresh.map(|(src, mut ep)| {
        ep.no_proxy = normalize_no_proxy(ep.no_proxy.as_deref(), env_no_proxy);
        (src, ep)
    })
}

#[cfg(windows)]
fn read_hkcu_internet_settings() -> Option<ProxyEndpoints> {
    use std::ffi::c_void;
    const HKEY_CURRENT_USER: isize = -2147483647i32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    const RRF_RT_REG_EXPAND_SZ: u32 = 0x0000_0004;
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
    #[link(name = "advapi32")]
    #[expect(unsafe_code)]
    unsafe extern "system" {
        fn RegGetValueW(
            hkey: *mut c_void,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    let read_dword = |name: &str| -> Option<u32> {
        let wname = wide(name);
        let mut val = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        #[expect(unsafe_code)]
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER as *mut c_void,
                subkey.as_ptr(),
                wname.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut val as *mut u32).cast::<c_void>(),
                &mut size,
            )
        };
        (rc == 0).then_some(val)
    };
    let read_sz = |name: &str| -> Option<String> {
        let wname = wide(name);
        let mut size = 0u32;
        #[expect(unsafe_code)]
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER as *mut c_void,
                subkey.as_ptr(),
                wname.as_ptr(),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if rc != 0 || size < 2 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let mut bytes = (buf.len() * 2) as u32;
        #[expect(unsafe_code)]
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER as *mut c_void,
                subkey.as_ptr(),
                wname.as_ptr(),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast::<c_void>(),
                &mut bytes,
            )
        };
        if rc != 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    };

    if read_dword("ProxyEnable").unwrap_or(0) == 0 {
        return None;
    }
    let server = read_sz("ProxyServer")?;
    let server = server.trim();
    if server.is_empty() {
        return None;
    }
    let override_raw = read_sz("ProxyOverride");
    let mut out = ProxyEndpoints {
        http: None,
        https: None,
        all: None,
        no_proxy: normalize_no_proxy(override_raw.as_deref(), None),
    };
    if server.contains('=') {
        for seg in server.split(';') {
            let Some((scheme, addr)) = seg.trim().split_once('=') else {
                continue;
            };
            match scheme.trim().to_ascii_lowercase().as_str() {
                "http" => out.http = normalize_os_proxy_url(addr, "http"),
                "https" => out.https = normalize_os_proxy_url(addr, "http"),
                "socks" | "socks5" if out.all.is_none() => {
                    out.all = normalize_os_proxy_url(addr, "socks5h");
                }
                _ => {}
            }
        }
    } else {
        out.all = normalize_os_proxy_url(server, "http");
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(windows)]
pub(super) fn detect_os_system_proxy(
    env_no_proxy: Option<&str>,
) -> Option<(&'static str, ProxyEndpoints)> {
    cached_os_proxy(env_no_proxy, || {
        read_hkcu_internet_settings().map(|s| ("windows-wininet", s))
    })
}

#[cfg(target_os = "macos")]
pub(super) fn detect_os_system_proxy(
    env_no_proxy: Option<&str>,
) -> Option<(&'static str, ProxyEndpoints)> {
    cached_os_proxy(env_no_proxy, || {
        let out = Command::new("scutil")
            .arg("--proxy")
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        parse_macos_scutil_proxy(&String::from_utf8_lossy(&out.stdout), None)
            .map(|s| ("macos-scutil", s))
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn detect_os_system_proxy(
    _env_no_proxy: Option<&str>,
) -> Option<(&'static str, ProxyEndpoints)> {
    None
}

pub(super) fn url_bypassed_by_no_proxy(no_proxy: Option<&str>, url: &crate::url::Url) -> bool {
    let Some(no_proxy) = no_proxy.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(raw_host) = url.host_str() else {
        return false;
    };
    let host = raw_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let port = url.port_or_known_default();
    let host_ipv4 = host.parse::<std::net::Ipv4Addr>().ok();
    let host_is_ip = host_ipv4.is_some() || host.parse::<std::net::Ipv6Addr>().is_ok();

    for item in no_proxy.split([',', ';']) {
        let rule = item.trim();
        if rule.is_empty() {
            continue;
        }
        if rule == "*" {
            return true;
        }
        if let Some((ip_str, prefix_str)) = rule.split_once('/')
            && let (Some(target_ip), Ok(net_ip), Ok(prefix_len)) = (
                host_ipv4,
                ip_str.trim().parse::<std::net::Ipv4Addr>(),
                prefix_str.trim().parse::<u32>(),
            )
            && prefix_len <= 32
        {
            let mask = if prefix_len == 0 {
                0
            } else {
                u32::MAX << (32 - prefix_len)
            };
            if (u32::from(target_ip) & mask) == (u32::from(net_ip) & mask) {
                return true;
            }
            continue;
        }

        let (rule_host_raw, rule_port) = split_no_proxy_host_port(rule);
        if let Some(rp) = rule_port
            && Some(rp) != port
        {
            continue;
        }
        let rule_host = rule_host_raw
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if rule_host.is_empty() {
            continue;
        }
        if let Some(suffix) = rule_host.strip_prefix('.') {
            if !suffix.is_empty() && (host == suffix || host.ends_with(&rule_host)) {
                return true;
            }
        } else if host == rule_host
            || (!host_is_ip
                && rule_host.parse::<std::net::IpAddr>().is_err()
                && host.ends_with(&format!(".{rule_host}")))
        {
            return true;
        }
    }
    false
}

fn split_no_proxy_host_port(rule: &str) -> (&str, Option<u16>) {
    if let Some(rest) = rule.strip_prefix('[')
        && let Some((inside, after)) = rest.split_once(']')
    {
        let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        return (inside, port);
    }
    if rule.matches(':').count() == 1
        && let Some((h, p)) = rule.rsplit_once(':')
        && let Ok(port) = p.parse::<u16>()
    {
        return (h, Some(port));
    }
    (rule, None)
}
