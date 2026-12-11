//! Pure unit tests for `ui/agents`.
//!
//! Phase 1 (`cpui-agents`) will restore full CPUI visual tests alongside these.

use super::canonical_agent_id;

#[core::prelude::v1::test]
fn canonicalizes_agent_plugin_ids() {
    assert_eq!(canonical_agent_id("agent-claude"), "claude");
    assert_eq!(canonical_agent_id("codex"), "codex");
}
