pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;
    if bytes >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_token_count(n: u64) -> String {
    const THOUSAND: u64 = 1_000;
    const K_PROMOTE_THRESHOLD: u64 = 999_950;
    const M_PROMOTE_THRESHOLD: u64 = 999_995_000;

    fn format_hundredths(scaled_hundredths: u128, suffix: char) -> String {
        let whole = scaled_hundredths / 100;
        let frac = scaled_hundredths % 100;
        if frac == 0 {
            format!("{whole}{suffix}")
        } else if frac.is_multiple_of(10) {
            format!("{whole}.{}{suffix}", frac / 10)
        } else {
            format!("{whole}.{frac:02}{suffix}")
        }
    }

    if n >= M_PROMOTE_THRESHOLD {
        let hundredths = (u128::from(n) + 5_000_000) / 10_000_000;
        format_hundredths(hundredths, 'B')
    } else if n >= K_PROMOTE_THRESHOLD {
        let hundredths = (u128::from(n) + 5_000) / 10_000;
        format_hundredths(hundredths, 'M')
    } else if n >= THOUSAND {
        let tenths = (u128::from(n) + 50) / 100;
        let whole = tenths / 10;
        let frac = tenths % 10;
        if frac == 0 {
            format!("{whole}K")
        } else {
            format!("{whole}.{frac}K")
        }
    } else {
        n.to_string()
    }
}

fn format_duration_ms_with(
    ms: u64,
    min_sep: &str,
    sec_precision: usize,
    sec_sep: &str,
    ms_sep: &str,
) -> String {
    if ms >= 60_000 {
        format!("{}m{min_sep}{}s", ms / 60_000, (ms % 60_000) / 1_000)
    } else if ms >= 1_000 {
        let s = format!("{:.prec$}", ms as f64 / 1_000.0, prec = sec_precision);
        format!(
            "{}{sec_sep}s",
            s.trim_end_matches('0').trim_end_matches('.')
        )
    } else {
        format!("{ms}{ms_sep}ms")
    }
}

pub fn format_duration_ms(ms: u64) -> String {
    format_duration_ms_with(ms, "", 2, " ", " ")
}

pub fn format_duration_ms_compact(ms: u64) -> String {
    format_duration_ms_with(ms, "", 1, "", "")
}

pub fn format_duration_ms_hud(ms: u64) -> String {
    format_duration_ms_with(ms, " ", 2, " ", " ")
}

pub const MIN_DECODE_MS: u64 = 100;
pub const SUSPICIOUS_COLLAPSED_TPS: f64 = 2_000.0;

pub fn effective_gen_ms(ttft_ms: Option<u64>, total_ms: u64, output_tokens: u64) -> u64 {
    if total_ms == 0 || output_tokens <= 1 {
        return total_ms;
    }
    match ttft_ms {
        Some(ttft) if total_ms > ttft => {
            let decode_ms = total_ms - ttft;
            if decode_ms < MIN_DECODE_MS {
                return total_ms;
            }
            let decode_tps = output_tokens as f64 / (decode_ms as f64 / 1000.0);
            if decode_tps > SUSPICIOUS_COLLAPSED_TPS
                && ttft.saturating_mul(4) >= total_ms.saturating_mul(3)
            {
                total_ms
            } else {
                decode_ms
            }
        }
        _ => total_ms,
    }
}

pub fn format_timestamp_hms(ts_ms: u64) -> Option<String> {
    if ts_ms == 0 {
        return None;
    }
    let (_, _, _, h, m, s, _) = zenpie_x::local_time::civil_local_from_unix_secs(ts_ms / 1_000);
    Some(format!("{h:02}:{m:02}:{s:02}"))
}

pub fn format_context_tokens(tokens: u64) -> String {
    const EXACT: &[(u64, &str)] = &[
        (2_097_152, "2M"),
        (2_000_000, "2M"),
        (1_048_576, "1M"),
        (1_000_000, "1M"),
        (524_288, "512K"),
        (512_000, "512K"),
        (262_144, "256K"),
        (256_000, "256K"),
        (200_000, "200K"),
        (131_072, "128K"),
        (128_000, "128K"),
        (65_536, "64K"),
        (64_000, "64K"),
        (32_768, "32K"),
        (32_000, "32K"),
        (16_384, "16K"),
        (16_000, "16K"),
        (8_192, "8K"),
        (8_000, "8K"),
    ];
    if let Some(&(_, label)) = EXACT.iter().find(|&&(v, _)| v == tokens) {
        return label.into();
    }
    match tokens {
        v if v >= 1_000_000 && v.is_multiple_of(1_000_000) => format!("{}M", v / 1_000_000),
        v if v >= 1_000_000 => format!("{:.1}M", v as f64 / 1_000_000.0),
        v if v >= 1_000 => format!("{}K", (v + 500) / 1_000),
        v => v.to_string(),
    }
}

pub fn effort_display_label(level: &str, has_both_off_and_none: bool) -> String {
    let low = level.trim().to_ascii_lowercase();
    match low.as_str() {
        "none" if !has_both_off_and_none => "off".into(),
        _ => low,
    }
}
