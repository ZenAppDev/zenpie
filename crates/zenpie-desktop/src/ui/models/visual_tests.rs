//! Pure unit tests for `ui/models` catalog helpers.
//!
//! Phase 1 (`cpui-models`) will add CPUI offscreen visual assertions alongside these.

use super::catalog::{auth_supports_api_key, strip_prefix_ci};
use super::route_catalog::{format_context_input_value, parse_context_tokens_input};

#[core::prelude::v1::test]
fn models_catalog_and_context_helpers_work() {
    assert!(auth_supports_api_key(&[]));
    assert!(auth_supports_api_key(&["api_key".into()]));
    assert!(!auth_supports_api_key(&["oauth".into()]));
    assert_eq!(strip_prefix_ci("Provider-OpenAI", "provider-"), Some("OpenAI"));
    assert_eq!(format_context_input_value(Some(262_144)), "262144");
    assert_eq!(parse_context_tokens_input("256K"), Ok(Some(256_000)));
}
