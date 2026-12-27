use std::collections::BTreeSet;

use cpui::FontSpec;

pub use desktop_model::viewmodels::font_store::{
    DOWNLOADABLE_FONTS, DownloadableFont, FontAvailability, download_font_blocking,
    filter_visible_presets, find_downloadable, fonts_dir, installed_font_set, is_font_installed,
    missing_downloadables_for_scheme, normalize_family, probe_curated_system_fonts_with,
};

pub fn probe_curated_system_fonts() -> BTreeSet<String> {
    probe_curated_system_fonts_with(
        |path| FontSpec::Path(path.to_path_buf()).check().is_ok(),
        |family| FontSpec::Name(family.to_string()).check().is_ok(),
    )
}
