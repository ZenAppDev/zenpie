//! Pure unit tests for `ui/usage` (log parsing & formatting).
//!
//! Phase 1 (`cpui-overview-usage`) will restore CPUI offscreen visual assertions alongside these.

use super::log_parser::{ParsedLogLevel, format_log_ts_hms, parse_single_log_line};

#[core::prelude::v1::test]
fn parses_standard_gateway_log_lines() {
    let parsed = parse_single_log_line(
        "2026-04-12T10:15:30Z WARN zenpie_gateway::router upstream timed out",
        None,
    );
    assert_eq!(parsed.level, ParsedLogLevel::Warn);
    assert!(parsed.matches_query("timed out"));
    assert!(format_log_ts_hms(1_700_000_000).is_some());
}
