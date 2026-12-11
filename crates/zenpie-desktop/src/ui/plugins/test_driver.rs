//! Pure unit tests for `ui/plugins` declarative schema & marketplace helpers.
//!
//! Phase 1 (`cpui-plugins`) will restore full CPUI inspector visual tests alongside these.

use super::decl_merge::{parse_hosts_text, parse_string_list};

#[core::prelude::v1::test]
fn parses_plugin_config_hosts_and_lists() {
    assert_eq!(
        parse_hosts_text("api.openai.com, api.anthropic.com\napi.openai.com"),
        vec!["api.openai.com", "api.anthropic.com"]
    );
    assert_eq!(parse_string_list("alpha\n\n beta \n"), vec!["alpha", "beta"]);
}
