//! 空间约束与智能文本格式化工具（`The Last-Resort Truncation Rule`）。

use std::sync::OnceLock;
#[cfg(unix)]
use std::time::{SystemTime, UNIX_EPOCH};

/// 常见模型供应商与聚合路由路径前缀（`/` 或 Bedrock `.` 形式），用于消除重复展示噪声。
const KNOWN_VENDOR_PATH_PREFIXES: &[&str] = &[
    "anthropic",
    "openai",
    "google",
    "deepseek",
    "minimax",
    "openrouter",
    "zenmux",
    "zenpie",
    "mistral",
    "mistralai",
    "xai",
    "x-ai",
    "groq",
    "qwen",
    "moonshot",
    "moonshotai",
    "zhipu",
    "zhipuai",
    "ollama",
    "meta",
    "meta-llama",
    "bedrock",
    "vertex",
    "vertex-ai",
    "azure",
    "together",
    "fireworks",
    "perplexity",
    "cohere",
    "accounts",
    "models",
];

fn normalize_vendor_ctx(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_end_matches('/')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    trimmed
        .strip_prefix("provider-")
        .unwrap_or(&trimmed)
        .to_owned()
}

fn segment_matches_vendor(segment: &str, ctx_vendor: Option<&str>) -> bool {
    let lower = segment.to_ascii_lowercase();
    if KNOWN_VENDOR_PATH_PREFIXES.contains(&lower.as_str()) {
        return true;
    }
    if let Some(ctx) = ctx_vendor {
        if lower == ctx {
            return true;
        }
        if let Some(first) = ctx.split('-').next()
            && !first.is_empty()
            && lower == first
        {
            return true;
        }
    }
    false
}

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() > prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn is_valid_calendar_date(year: &[u8], month: &[u8], day: &[u8]) -> bool {
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return false;
    }
    if !year.iter().all(u8::is_ascii_digit)
        || !month.iter().all(u8::is_ascii_digit)
        || !day.iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let y = (u16::from(year[0] - b'0') * 1000)
        + (u16::from(year[1] - b'0') * 100)
        + (u16::from(year[2] - b'0') * 10)
        + u16::from(year[3] - b'0');
    let m = u16::from(month[0] - b'0') * 10 + u16::from(month[1] - b'0');
    let d = u16::from(day[0] - b'0') * 10 + u16::from(day[1] - b'0');
    (2000..=2099).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d)
}

fn strip_trailing_model_date(mut s: &str) -> &str {
    loop {
        let bytes = s.as_bytes();
        // `-YYYY-MM-DD` / `@YYYY-MM-DD` (11 bytes)
        if bytes.len() > 11 {
            let split = bytes.len() - 11;
            let tail = &bytes[split..];
            if (tail[0] == b'-' || tail[0] == b'@')
                && tail[5] == b'-'
                && tail[8] == b'-'
                && is_valid_calendar_date(&tail[1..5], &tail[6..8], &tail[9..11])
                && s.is_char_boundary(split)
            {
                s = &s[..split];
                continue;
            }
        }
        // `-YYYYMMDD` / `@YYYYMMDD` (9 bytes)
        if bytes.len() > 9 {
            let split = bytes.len() - 9;
            let tail = &bytes[split..];
            if (tail[0] == b'-' || tail[0] == b'@')
                && is_valid_calendar_date(&tail[1..5], &tail[5..7], &tail[7..9])
                && s.is_char_boundary(split)
            {
                s = &s[..split];
                continue;
            }
        }
        break;
    }
    s
}

/// 精简模型标识展示噪声（`The Last-Resort Truncation Rule`）：
///
/// 1. 剥离共享供应商路径前缀（如 `anthropic/`、`openai/`、聚合路由段或匹配的池前缀）及 Bedrock 点分前缀；
/// 2. 当 `shared_vendor_prefix` 表明上下文已展示供应商图标时，剥离冗余家族前缀（如 `anthropic` 下的 `claude-`）；
/// 3. 剥离尾部日期后缀（`-20250929`、`-2025-05-14`、`@20250101`）；
/// 4. 完整保留可区分的模型核心名与版本号。
#[must_use]
pub fn strip_model_display_noise(model_id: &str, shared_vendor_prefix: Option<&str>) -> String {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let ctx_vendor = shared_vendor_prefix
        .map(normalize_vendor_ctx)
        .filter(|v| !v.is_empty());
    let ctx_ref = ctx_vendor.as_deref();

    let mut s = trimmed;

    // 1. 剥离匹配上下文或已知供应商/网关的路径前缀（支持多层如 `openrouter/anthropic/...`）
    while let Some((head, tail)) = s.split_once('/') {
        if !tail.is_empty() && segment_matches_vendor(head, ctx_ref) {
            s = tail;
        } else {
            break;
        }
    }

    // 剥离 Bedrock 风格点分供应商前缀（如 `anthropic.claude-opus-4-6`）
    if let Some((head, tail)) = s.split_once('.')
        && !tail.is_empty()
        && segment_matches_vendor(head, ctx_ref)
    {
        s = tail;
    }

    // 2. 当上下文已显示供应商图标时，剥离冗余家族前缀（保留 `gpt-` 等不可省略核心）
    if let Some(ctx) = ctx_ref {
        let mut stripped_family = false;
        let family_prefixes: &[&str] = if ctx.contains("anthropic") || ctx.contains("claude") {
            &["claude-", "anthropic-"]
        } else if ctx.contains("deepseek") {
            &["deepseek-"]
        } else if ctx.contains("minimax") {
            &["minimax-"]
        } else if ctx.contains("mistral") {
            &["mistral-"]
        } else if ctx.contains("qwen") {
            &["qwen-"]
        } else if ctx.contains("kimi") {
            &["kimi-"]
        } else if ctx.contains("gemini") {
            &["gemini-"]
        } else if ctx.contains("openai") {
            &["openai-"]
        } else if ctx.contains("google") {
            &["google-"]
        } else if ctx.contains("zhipu") {
            &["zhipu-"]
        } else if ctx.contains("xai") {
            &["xai-"]
        } else {
            &[]
        };

        for prefix in family_prefixes {
            if let Some(rest) = strip_ascii_prefix_ignore_case(s, prefix)
                && !rest.is_empty()
            {
                s = rest;
                stripped_family = true;
                break;
            }
        }

        if !stripped_family {
            let direct = format!("{ctx}-");
            if let Some(rest) = strip_ascii_prefix_ignore_case(s, &direct)
                && !rest.is_empty()
            {
                s = rest;
            }
        }
    }

    // 3. 剥离尾部日期后缀（`-20250929`、`-2025-05-14`、`@20250101`）
    s = strip_trailing_model_date(s);

    if s.is_empty() {
        trimmed.to_owned()
    } else {
        s.to_owned()
    }
}

fn middle_truncate_preserving_tail(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }
    let budget = max_chars - 1;
    // 优先保护文件名后缀与扩展名（至少分配约 2/3 预算给尾部）
    let head_len = if budget >= 4 { budget / 3 } else { 0 };
    let tail_len = budget - head_len;
    let mut out = String::with_capacity(text.len());
    for &ch in &chars[..head_len] {
        out.push(ch);
    }
    out.push('…');
    for &ch in &chars[chars.len() - tail_len..] {
        out.push(ch);
    }
    out
}

/// 头部 / 中部智能路径截断：优先保留 `~/` 或 `…/` 与末两级目录和完整文件名（如 `…/opencode/opencode.json`），
/// 绝不在末尾硬切文件名。
#[must_use]
pub fn smart_truncate_path(path: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if path.chars().count() <= max_chars {
        return path.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }

    let sep = if path.contains('\\') && !path.contains('/') {
        '\\'
    } else {
        '/'
    };
    let (home_anchor, rest) = if let Some(stripped) = path.strip_prefix("~/") {
        (Some(format!("~{sep}")), stripped)
    } else if let Some(stripped) = path.strip_prefix("~\\") {
        (Some(format!("~{sep}")), stripped)
    } else {
        (None, path)
    };

    let segs: Vec<&str> = rest.split(sep).filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return middle_truncate_preserving_tail(path, max_chars);
    }
    if segs.len() == 1 {
        return middle_truncate_preserving_tail(segs[0], max_chars);
    }

    let file = segs[segs.len() - 1];
    let parent = segs[segs.len() - 2];

    // 1. 优先保留 `~/…/` + 尽量多（至少末两级）路径段与完整文件名
    if let Some(ref home) = home_anchor {
        for take in (2..segs.len()).rev() {
            let joined = segs[segs.len() - take..].join(&sep.to_string());
            let candidate = format!("{home}…{sep}{joined}");
            if candidate.chars().count() <= max_chars {
                return candidate;
            }
        }
    }

    // 2. 退一步保留 `…/` + 尽量多（至少末两级）路径段与完整文件名
    for take in (2..=segs.len().saturating_sub(1)).rev() {
        let joined = segs[segs.len() - take..].join(&sep.to_string());
        let candidate = format!("…{sep}{joined}");
        if candidate.chars().count() <= max_chars {
            return candidate;
        }
    }
    // 两段路径（如 `dir/file.json`）在 `…/dir/file.json` 场景的兜底校验
    if segs.len() == 2 {
        let candidate = format!("…{sep}{parent}{sep}{file}");
        if candidate.chars().count() <= max_chars {
            return candidate;
        }
    }

    // 3. 空间更紧时压缩父目录首部，但保持完整文件名不被切碎（如 `…/long-skill…/SKILL.md`）
    let file_chars = file.chars().count();
    let fixed_with_parent = 2 + 1 + file_chars; // `…/` + `/` + file
    if max_chars >= fixed_with_parent + 4 {
        let parent_keep = max_chars - fixed_with_parent - 1; // 预留 1 字符给 `…`
        let parent_head: String = parent.chars().take(parent_keep).collect();
        return format!("…{sep}{parent_head}…{sep}{file}");
    }

    // 4. 仅保留 `~/…/<file>` 或 `…/<file>`，完整保护文件名
    if let Some(ref home) = home_anchor {
        let candidate = format!("{home}…{sep}{file}");
        if candidate.chars().count() <= max_chars {
            return candidate;
        }
    }
    let ellipsis_file = format!("…{sep}{file}");
    if ellipsis_file.chars().count() <= max_chars {
        return ellipsis_file;
    }
    if file_chars <= max_chars {
        return file.to_owned();
    }

    // 5. 极端窄宽下仍保护文件名扩展名与尾部
    middle_truncate_preserving_tail(file, max_chars)
}

/// 紧凑格式化毫秒延迟：`< 10_000` 显示 `"{ms}ms"`，`>= 10_000` 转为 `"{:.1}s"`，永不截断精确数字。
#[must_use]
pub fn compact_latency_ms(ms: u32) -> String {
    if ms >= 10_000 {
        format!("{:.1}s", f64::from(ms) / 1000.0)
    } else {
        format!("{ms}ms")
    }
}

/// UTF-8 安全字符截断：按 Unicode 字符（而非字节）限长，超长时以 `…` 收尾。
#[must_use]
pub fn truncate_chars_safe(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }
    let head: String = s.chars().take(max_chars - 1).collect();
    format!("{head}…")
}

/// UTF-8 安全的 SHA / 摘要中间省略（`<= 16` 字符原样返回，超长保留前 8 与后 6 字符）。
#[must_use]
pub fn truncate_sha_safe(sha: &str) -> String {
    let chars: Vec<char> = sha.chars().collect();
    if chars.len() <= 16 {
        sha.to_owned()
    } else {
        let head: String = chars[..8].iter().collect();
        let tail: String = chars[chars.len() - 6..].iter().collect();
        format!("{head}…{tail}")
    }
}

/// 格式化存储占用体积（支持 `B / KB / MB / GB / TB`）。
#[must_use]
pub fn format_storage_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    const TB: u64 = GB * 1024;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else if bytes < GB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes < TB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else {
        format!("{:.2} TB", bytes as f64 / TB as f64)
    }
}

/// 紧凑格式化 TPS 读数：`< 1_000` 显示一位小数，`>= 1_000` 转 `K`，`>= 1_000_000` 转 `M`。
#[must_use]
pub fn compact_tps_label(tps: f64) -> String {
    if !tps.is_finite() || tps <= 0.0 {
        return "0.0".to_string();
    }
    if tps >= 1_000_000.0 {
        format!("{:.1}M", tps / 1_000_000.0)
    } else if tps >= 1_000.0 {
        format!("{:.1}K", tps / 1_000.0)
    } else {
        format!("{tps:.1}")
    }
}

#[cfg(unix)]
fn parse_tzif_utc_offset(bytes: &[u8], now_secs: i64) -> Option<i64> {
    fn read_u32_be(buf: &[u8], off: usize) -> Option<usize> {
        let slice = buf.get(off..off + 4)?;
        let arr: [u8; 4] = slice.try_into().ok()?;
        Some(u32::from_be_bytes(arr) as usize)
    }
    fn read_i32_be(buf: &[u8], off: usize) -> Option<i32> {
        let slice = buf.get(off..off + 4)?;
        let arr: [u8; 4] = slice.try_into().ok()?;
        Some(i32::from_be_bytes(arr))
    }
    fn read_i64_be(buf: &[u8], off: usize) -> Option<i64> {
        let slice = buf.get(off..off + 8)?;
        let arr: [u8; 8] = slice.try_into().ok()?;
        Some(i64::from_be_bytes(arr))
    }

    if bytes.get(0..4)? != b"TZif" {
        return None;
    }
    let version = *bytes.get(4)?;
    let (hdr_off, is_64) = if version == b'2' || version == b'3' {
        let v1_utcnt = read_u32_be(bytes, 20)?;
        let v1_stdcnt = read_u32_be(bytes, 24)?;
        let v1_leapcnt = read_u32_be(bytes, 28)?;
        let v1_timecnt = read_u32_be(bytes, 32)?;
        let v1_typecnt = read_u32_be(bytes, 36)?;
        let v1_charcnt = read_u32_be(bytes, 40)?;
        let v1_body = v1_timecnt
            .checked_mul(5)?
            .checked_add(v1_typecnt.checked_mul(6)?)?
            .checked_add(v1_charcnt)?
            .checked_add(v1_leapcnt.checked_mul(8)?)?
            .checked_add(v1_stdcnt)?
            .checked_add(v1_utcnt)?;
        let v2_off = 44usize.checked_add(v1_body)?;
        if bytes.get(v2_off..v2_off + 4) == Some(b"TZif") {
            (v2_off, true)
        } else {
            (0, false)
        }
    } else {
        (0, false)
    };

    let timecnt = read_u32_be(bytes, hdr_off + 32)?;
    let typecnt = read_u32_be(bytes, hdr_off + 36)?;
    if typecnt == 0 {
        return None;
    }
    let time_size = if is_64 { 8 } else { 4 };
    let times_off = hdr_off.checked_add(44)?;
    let types_off = times_off.checked_add(timecnt.checked_mul(time_size)?)?;
    let ttinfo_off = types_off.checked_add(timecnt)?;

    let mut chosen_type = 0usize;
    for i in 0..timecnt {
        let t_off = times_off + i * time_size;
        let ts = if is_64 {
            read_i64_be(bytes, t_off)?
        } else {
            i64::from(read_i32_be(bytes, t_off)?)
        };
        if ts <= now_secs {
            chosen_type = usize::from(*bytes.get(types_off + i)?);
        } else {
            break;
        }
    }
    if chosen_type >= typecnt {
        chosen_type = 0;
    }
    let utoff = read_i32_be(bytes, ttinfo_off + chosen_type * 6)?;
    Some(i64::from(utoff))
}

fn local_utc_offset_secs() -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        #[cfg(unix)]
        {
            let now_secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64);
            if let Ok(bytes) = std::fs::read("/etc/localtime")
                && let Some(off) = parse_tzif_utc_offset(&bytes, now_secs)
            {
                return off;
            }
        }
        0
    })
}

/// 按给定 UTC 偏移秒数格式化 Unix 毫秒时间戳为 `HH:MM:SS`（`0` 返回 `"—"`）。
#[must_use]
pub fn format_hms_with_offset(epoch_ms: u64, offset_secs: i64) -> String {
    if epoch_ms == 0 {
        return "—".to_string();
    }
    let total_secs = (epoch_ms / 1_000) as i64 + offset_secs;
    let day_secs = total_secs.rem_euclid(86_400) as u64;
    let hours = day_secs / 3_600;
    let minutes = (day_secs % 3_600) / 60;
    let seconds = day_secs % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

/// 将 Unix 毫秒时间戳转换为本地时区 `HH:MM:SS`（`0` 返回 `"—"`；无本地时区信息时平滑回退 UTC）。
#[must_use]
pub fn format_local_hms(epoch_ms: u64) -> String {
    format_hms_with_offset(epoch_ms, local_utc_offset_secs())
}
