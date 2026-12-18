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
