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
