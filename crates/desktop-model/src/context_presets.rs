pub const TRAY_CONTEXT_PRESETS: &[(&str, u64)] = &[
    ("128K", 128_000),
    ("200K", 200_000),
    ("256K", 256_000),
    ("512K", 512_000),
    ("1M", 1_000_000),
];

pub fn matches_context_cap_preset(current: Option<u64>, preset: Option<u64>) -> bool {
    match (current, preset) {
        (None, None) => true,
        (Some(v), Some(128_000 | 131_072)) => matches!(v, 128_000 | 131_072),
        (Some(v), Some(200_000)) => v == 200_000,
        (Some(v), Some(256_000 | 262_144)) => matches!(v, 256_000 | 262_144),
        (Some(v), Some(512_000 | 524_288)) => matches!(v, 512_000 | 524_288),
        (Some(v), Some(1_000_000 | 1_048_576)) => matches!(v, 1_000_000 | 1_048_576),
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}
