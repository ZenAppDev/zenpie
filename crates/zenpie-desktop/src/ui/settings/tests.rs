//! Pure unit tests for `ui/settings`.
//!
//! Phase 1 (`cpui-settings-remote`) will add CPUI offscreen visual tests alongside these.

use crate::shell::SettingsSection;

#[core::prelude::v1::test]
fn settings_sections_have_non_empty_labels_and_keys() {
    for section in SettingsSection::ALL {
        assert!(!section.label().is_empty());
        assert!(!section.as_key().is_empty());
    }
}
