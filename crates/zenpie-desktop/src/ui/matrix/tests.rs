//! Pure unit tests for `ui/matrix`.
//!
//! Phase 1 (`cpui-matrix`) will add CPUI visual tests alongside these.

use super::skill_meta::{friendly_tool_label, is_builtin_search_id, short_tool_column_label};

#[core::prelude::v1::test]
fn skill_meta_helpers_format_known_tools_and_search_ids() {
    assert!(is_builtin_search_id("web_search"));
    assert!(is_builtin_search_id("fetch"));
    assert!(!is_builtin_search_id("custom-skill"));
    assert_eq!(friendly_tool_label("agent-claude"), "Claude Code");
    assert_eq!(short_tool_column_label("agent-opencode"), "OpenCode");
}
