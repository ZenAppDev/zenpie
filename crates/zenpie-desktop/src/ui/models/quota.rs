//! 模型页配额派生、延迟聚合与紧凑格式化辅助函数。

use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::Hsla;
use zenpie_api::{PoolStatus, ProviderQuotaEntry, ProviderQuotaStatus, ProviderQuotaWindow};

use crate::tokens::MotionTokens;
use crate::ui::components::compact_latency_ms;
use crate::ui::state::{DesktopModel, QUOTA_WARN_REMAINING_PCT};

use super::projection::find_pool_models_entry;

/// 单个供应商密钥池在列表行与抽屉中的配额派生视图。
#[derive(Debug, Clone, PartialEq)]
pub enum PoolQuotaDisplay {
    /// 成功获取到配额或余额快照。
    Ok {
        /// 主受限窗口的剩余百分比（`0.0..=100.0`）。
        remaining_pct: f64,
        /// 已用百分比（`> 100.0` 时表示超限）。
        used_pct: f64,
        /// 归一化到 `0.0..=1.0` 的游标刻度位置。
        normalized: f32,
        /// 是否低于 `45%` 警示阈值或已超限。
        is_low: bool,
        /// 是否已超过 100% 额度上限。
        is_over_limit: bool,
        /// 列表行 / 抽屉配额数值读数（如 `"66%"`、`"32%"`、`"已用 142%（超限）"`）。
        readout: String,
        /// 主受限窗口名称（如 `"5 小时"`）。
        primary_window_name: Option<String>,
        /// 余额展示文本（如 `"$78.40"`）。
        balance_display: Option<String>,
        /// 告警提示（如有）。
        warning: Option<String>,
        /// 探测延迟（毫秒）。
        latency_ms: u64,
    },
    /// 供应商不支持配额查询。
    Unsupported(String),
    /// 尚未配置配额查询密钥。
    Unconfigured(String),
    /// 上游配额查询失败。
    Error(String),
    /// 尚未有配额快照条目。
    Missing,
}

/// 推导单个密钥池的首字延迟（毫秒）：优先活跃追踪 TTFT，其次健康密钥延迟、模型目录探测延迟、配额延迟。
pub fn pool_latency_ms(
    model: &DesktopModel,
    pool: &PoolStatus,
    probed_override: Option<u64>,
) -> Option<u64> {
    if let Some(ms) = probed_override.filter(|&v| v > 0) {
        return Some(ms);
    }

    // 1. 来自近期真实推理追踪的 TTFT
    let pool_lower = pool.pool.to_ascii_lowercase();
    let mut trace_sum = 0u64;
    let mut trace_cnt = 0u64;
    for row in model.trace_rows() {
        if row.kind != "inference" {
            continue;
        }
        let prov_lower = row.provider.to_ascii_lowercase();
        let matches = prov_lower == pool_lower
            || (!prov_lower.is_empty()
                && (pool_lower.starts_with(&prov_lower) || prov_lower.starts_with(&pool_lower)));
        if matches && let Some(ttft) = row.ttft_ms.filter(|&v| v > 0) {
            trace_sum = trace_sum.saturating_add(ttft);
            trace_cnt += 1;
        }
    }
    if let Some(avg) = trace_sum
        .saturating_add(trace_cnt / 2)
        .checked_div(trace_cnt)
    {
        return Some(avg);
    }

    // 2. 启用密钥的平均连通测试延迟
    let mut key_sum = 0u64;
    let mut key_cnt = 0u64;
    for key in &pool.keys {
        let Some(meta) = model.key_meta(&pool.plugin, &pool.pool, key.id) else {
            continue;
        };
        if !meta.disabled
            && let Some(ms) = meta.latency_ms.filter(|&v| v > 0)
        {
            key_sum = key_sum.saturating_add(ms);
            key_cnt += 1;
        }
    }
    if let Some(avg) = key_sum.saturating_add(key_cnt / 2).checked_div(key_cnt) {
        return Some(avg);
    }

    // 3. 供应商模型目录拉取延迟
    if let Some(entry) = find_pool_models_entry(model, pool)
        && entry.latency_ms > 0
    {
        return Some(entry.latency_ms);
    }

    // 4. 供应商配额探测延迟
    if let Some(entry) = find_pool_quota_entry(model, pool)
        && entry.latency_ms > 0
    {
        return Some(entry.latency_ms);
    }

    None
}

/// 聚合页头「首字延迟」均值（优先取在用供应商，若均未使用则回退全部池）。
pub fn aggregate_first_token_latency_ms(
    model: &DesktopModel,
    probed: &BTreeMap<String, u64>,
    removed_pools: &BTreeSet<String>,
) -> Option<u64> {
    let active_latencies: Vec<u64> = model
        .keypools()
        .iter()
        .filter(|p| !removed_pools.contains(&p.pool) && model.is_pool_used(&p.pool))
        .filter_map(|p| pool_latency_ms(model, p, probed.get(&p.pool).copied()))
        .collect();

    let source = if !active_latencies.is_empty() {
        active_latencies
    } else {
        model
            .keypools()
            .iter()
            .filter(|p| !removed_pools.contains(&p.pool))
            .filter_map(|p| pool_latency_ms(model, p, probed.get(&p.pool).copied()))
            .collect()
    };

    let count = source.len() as u64;
    let sum: u64 = source.into_iter().sum();
    sum.saturating_add(count / 2).checked_div(count)
}

/// 紧凑格式化毫秒延迟（`< 10_000ms` 显示 `"{ms}ms"`，`>= 10_000ms` 转为 `"{:.1}s"`，永不截断精确数字）。
#[inline]
pub(super) fn format_latency_compact(ms: u64) -> String {
    compact_latency_ms(ms.min(u64::from(u32::MAX)) as u32)
}

/// 紧凑格式化单把密钥的今日请求次数（大数自动转为 `K` / `M`，永不截断或溢出固定列）。
#[inline]
pub(super) fn format_request_count(requests: u64) -> String {
    if requests == 0 {
        "—".to_string()
    } else if requests >= 1_000_000 {
        format!("{:.1}M 次", requests as f64 / 1_000_000.0)
    } else if requests >= 10_000 {
        format!("{:.1}K 次", requests as f64 / 1_000.0)
    } else {
        format!("{requests} 次")
    }
}

/// 根据 1.4s `event_lit_intensity`（`1.0 -> 0.0`）按 `ease-out` 曲线平滑混色（`reduced_motion` 直接返回基色）。
pub fn blend_event_lit_color(
    base: Hsla,
    live_fg: Hsla,
    intensity: f32,
    motion: &MotionTokens,
    reduced_motion: bool,
) -> Hsla {
    if reduced_motion || intensity <= 0.0 {
        return base;
    }
    let progress = (1.0 - intensity).clamp(0.0, 1.0);
    let eased_remaining = (1.0 - motion.gpui_ease_out().sample(progress)).clamp(0.0, 1.0);
    base.blend(live_fg.alpha(eased_remaining))
}

/// 查找密钥池对应的配额条目。
fn find_pool_quota_entry<'a>(
    model: &'a DesktopModel,
    pool: &PoolStatus,
) -> Option<&'a ProviderQuotaEntry> {
    model
        .provider_quotas()
        .entries
        .iter()
        .find(|e| e.plugin_id == pool.plugin && e.provider_id == pool.pool)
        .or_else(|| {
            model
                .provider_quotas()
                .entries
                .iter()
                .find(|e| e.provider_id == pool.pool)
        })
}

/// 选取最受限的主配额窗口（优先非 `aside` 窗口，按使用率最高排序）。
fn select_primary_quota_window(windows: &[ProviderQuotaWindow]) -> Option<&ProviderQuotaWindow> {
    let pick_from = |only_primary: bool| {
        windows
            .iter()
            .filter(|w| (!only_primary || !w.aside) && w.usage_percent.is_some())
            .max_by(|a, b| {
                let ua = a.usage_percent.unwrap_or(0.0);
                let ub = b.usage_percent.unwrap_or(0.0);
                ua.total_cmp(&ub)
            })
    };
    pick_from(true).or_else(|| pick_from(false))
}

/// 从 `DesktopModel` 派生指定密钥池的配额展示模型。
pub fn derive_pool_quota(model: &DesktopModel, pool: &PoolStatus) -> PoolQuotaDisplay {
    let Some(entry) = find_pool_quota_entry(model, pool) else {
        return PoolQuotaDisplay::Missing;
    };
    match entry.status {
        ProviderQuotaStatus::Unsupported => PoolQuotaDisplay::Unsupported(
            entry
                .message
                .clone()
                .unwrap_or_else(|| "无配额接口".to_string()),
        ),
        ProviderQuotaStatus::Unconfigured => PoolQuotaDisplay::Unconfigured(
            entry
                .message
                .clone()
                .unwrap_or_else(|| "未配置配额密钥".to_string()),
        ),
        ProviderQuotaStatus::Error => PoolQuotaDisplay::Error(
            entry
                .message
                .clone()
                .unwrap_or_else(|| "配额查询失败".to_string()),
        ),
        ProviderQuotaStatus::Ok => {
            let Some(snapshot) = &entry.quota else {
                return PoolQuotaDisplay::Missing;
            };
            let primary = select_primary_quota_window(&snapshot.windows);
            if let Some(window) = primary {
                let used_pct = window.usage_percent.unwrap_or(0.0);
                let remaining_pct = (100.0 - used_pct).clamp(0.0, 100.0);
                let normalized = (remaining_pct / 100.0).clamp(0.0, 1.0) as f32;
                let is_over_limit = used_pct > 100.0;
                let is_low = remaining_pct < QUOTA_WARN_REMAINING_PCT || is_over_limit;
                let readout = if is_over_limit {
                    format!("已用 {:.0}%（超限）", used_pct)
                } else {
                    format!("{:.0}%", remaining_pct)
                };
                PoolQuotaDisplay::Ok {
                    remaining_pct,
                    used_pct,
                    normalized,
                    is_low,
                    is_over_limit,
                    readout,
                    primary_window_name: if window.name.trim().is_empty() {
                        None
                    } else {
                        Some(window.name.clone())
                    },
                    balance_display: snapshot.display.clone(),
                    warning: snapshot.warning.clone(),
                    latency_ms: entry.latency_ms,
                }
            } else if let Some(display) = &snapshot.display {
                let is_negative = snapshot.balance.is_some_and(|b| b < 0.0);
                PoolQuotaDisplay::Ok {
                    remaining_pct: if is_negative { 0.0 } else { 100.0 },
                    used_pct: if is_negative { 100.0 } else { 0.0 },
                    normalized: if is_negative { 0.0 } else { 1.0 },
                    is_low: is_negative,
                    is_over_limit: is_negative,
                    readout: display.clone(),
                    primary_window_name: None,
                    balance_display: Some(display.clone()),
                    warning: snapshot.warning.clone(),
                    latency_ms: entry.latency_ms,
                }
            } else {
                PoolQuotaDisplay::Missing
            }
        }
        _ => PoolQuotaDisplay::Missing,
    }
}

/// 解析「全局最大上下文 Token 上限」输入（留空表示不限，支持 `128K` / `256k` / `1M` 或纯正整数）。
pub fn parse_context_cap_input(raw: &str) -> Result<Option<u64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let clean = trimmed.replace([',', '_', ' '], "");
    let lower = clean.to_ascii_lowercase();
    let parsed = if let Some(num) = lower.strip_suffix('k') {
        num.parse::<u64>().ok().and_then(|v| v.checked_mul(1_000))
    } else if let Some(num) = lower.strip_suffix('m') {
        num.parse::<u64>()
            .ok()
            .and_then(|v| v.checked_mul(1_000_000))
    } else {
        lower.parse::<u64>().ok()
    };
    match parsed {
        Some(v) if v > 0 => Ok(Some(v)),
        _ => Err("全局上下文上限必须为正整数（如 524288、200K），或留空表示不限".to_string()),
    }
}

/// 将上下文 / 输出 token 上限格式化为紧凑对齐文本（如 `200K`、`1M`）。
pub fn format_token_limit(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        if tokens.is_multiple_of(1_000_000) {
            format!("{}M", tokens / 1_000_000)
        } else {
            format!("{:.1}M", tokens as f64 / 1_000_000.0)
        }
    } else if tokens >= 1_000 {
        if tokens.is_multiple_of(1_000) {
            format!("{}K", tokens / 1_000)
        } else {
            format!("{:.1}K", tokens as f64 / 1_000.0)
        }
    } else {
        tokens.to_string()
    }
}
