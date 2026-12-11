//! Phase 0 CPUI compile stub for Usage / Requests / Runtime Logs (`用量与日志`).
//!
//! Keeps pure [`log_parser`], [`parse_iso8601_unix_secs`], and [`format_timestamp_hms`] intact,
//! and renders live summary views wired to [`LiveMatrix`] and [`FlowCanvasView`].
//! Phase 1 (`cpui-overview-usage`) will restore full 1:1 views from
//! `git show main:crates/zenpie-desktop/src/ui/usage.rs`.

pub(super) mod log_parser;
mod logs;
mod overview;
mod requests;
#[cfg(test)]
mod tests;
mod trace_drawer;

use cpui::Ui;
use cpui_icons::IconName;

use crate::session::Command;
use crate::shell::PageId;
use crate::ui::ShellView;
use crate::ui::components::{padded_page, page_header_bar, segmented_control};

fn split_iso8601_time_and_offset(time_part: &str) -> Option<(&str, i64)> {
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
        let off_str = &trimmed[idx..];
        let sign = if off_str.starts_with('+') {
            1i64
        } else {
            -1i64
        };
        let body = &off_str[1..];
        let (h_str, m_str) = match body.split_once(':') {
            Some((h, m)) => (h, m),
            None if body.len() == 4 && body.bytes().all(|b| b.is_ascii_digit()) => {
                (&body[..2], &body[2..])
            }
            None => (body, "0"),
        };
        if let (Ok(hours), Ok(mins)) = (h_str.parse::<i64>(), m_str.parse::<i64>())
            && (0..=23).contains(&hours)
            && (0..=59).contains(&mins)
        {
            return Some((&trimmed[..idx], sign * (hours * 3_600 + mins * 60)));
        }
        return None;
    }
    Some((trimmed, 0))
}

/// Parse ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SSZ`, `±HH:MM`, or naive UTC) into true UTC Unix seconds.
pub(super) fn parse_iso8601_unix_secs(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    let (date_part, time_part) = trimmed
        .split_once('T')
        .or_else(|| trimmed.split_once(' '))?;
    let mut d_it = date_part.split('-');
    let year: i64 = d_it.next()?.parse().ok()?;
    let month: u32 = d_it.next()?.parse().ok()?;
    let day: u32 = d_it.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || d_it.next().is_some() {
        return None;
    }
    let (time_no_tz, offset_secs) = split_iso8601_time_and_offset(time_part)?;
    let time_clean = time_no_tz.split('.').next().unwrap_or(time_no_tz);
    let mut t_it = time_clean.split(':');
    let hour: i64 = t_it.next()?.parse().ok()?;
    let minute: i64 = t_it.next()?.parse().ok()?;
    let second: i64 = t_it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second) {
        return None;
    }
    let days = zenpie_x::local_time::days_from_civil(year, month, day);
    let naive_secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
    let utc_secs = naive_secs - offset_secs;
    u64::try_from(utc_secs).ok()
}

/// Format millisecond Unix timestamp into local `HH:MM:SS`.
pub(super) fn format_timestamp_hms(ms: u64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    let (_, _, _, h, m, s, _) = zenpie_x::local_time::civil_local_from_unix_secs(ms / 1_000);
    Some(format!("{h:02}:{m:02}:{s:02}"))
}

impl ShellView {
    /// Render Usage Overview (`用量统计`), Request Logs (`请求记录`), or Runtime Logs (`运行日志`).
    pub(super) fn live_usage(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let current_tab = match self.page {
            PageId::Requests => 1,
            PageId::Logs => 2,
            _ => 0,
        };
        let title = match self.page {
            PageId::Requests => "请求记录",
            PageId::Logs => "运行日志",
            _ => "用量统计",
        };
        let mut next_tab = current_tab;
        let mut trigger_refresh = false;

        padded_page(ui).children(|ui| {
            page_header_bar(
                ui,
                &p,
                title,
                Some("网关用量统计、实时请求流与本地运行日志"),
                |ui| {
                    if let Some(picked) = segmented_control(
                        ui,
                        &p,
                        &["用量统计", "请求记录", "运行日志"],
                        current_tab,
                    ) {
                        next_tab = picked;
                    }
                    if ui.button("刷新额度").icon(IconName::Refresh).clicked() {
                        trigger_refresh = true;
                    }
                },
            );

            match current_tab {
                1 => {
                    self.render_usage_requests_stub(ui);
                    self.render_trace_drawer_stub(ui);
                }
                2 => self.render_usage_logs_stub(ui),
                _ => self.render_usage_overview_stub(ui),
            }
        });

        if next_tab != current_tab {
            let target = match next_tab {
                1 => PageId::Requests,
                2 => PageId::Logs,
                _ => PageId::Usage,
            };
            self.navigate_to(target);
        }
        if trigger_refresh && let Some(live) = &self.live {
            let _ = live.tx.send(Command::RefreshProviderQuotas);
        }
    }
}
