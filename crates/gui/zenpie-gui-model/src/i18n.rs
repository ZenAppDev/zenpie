//! Compile-time i18n dictionary, locale preferences, and zero-allocation lookup tables.

use std::fmt;
use std::str::FromStr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LocalePreference {
    #[default]
    System,
    ZhCn,
    EnUs,
}

impl Serialize for LocalePreference {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        zenpie_x::json::display_from_str_or_default::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for LocalePreference {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        zenpie_x::json::display_from_str_or_default::deserialize(deserializer)
    }
}

impl fmt::Display for LocalePreference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_key())
    }
}

impl FromStr for LocalePreference {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or("unknown locale preference")
    }
}

impl LocalePreference {
    pub const ALL: &'static [Self] = &[Self::System, Self::ZhCn, Self::EnUs];

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let normalized = normalize_tag(raw);
        match normalized.as_str() {
            "system" | "auto" => Some(Self::System),
            "zh" | "zh-cn" | "zh-hans" | "zh-hans-cn" | "zh-sg" | "zh-hans-sg" => Some(Self::ZhCn),
            "en" | "en-us" => Some(Self::EnUs),
            _ => None,
        }
    }

    pub fn resolve(self, system_tag: Option<&str>) -> Locale {
        match self {
            Self::ZhCn => Locale::ZhCn,
            Self::EnUs => Locale::EnUs,
            Self::System => Locale::resolve_from_tag(system_tag),
        }
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Locale {
    ZhCn = 0,
    #[default]
    EnUs = 1,
}

impl Locale {
    pub const ALL: &'static [Self] = &[Self::ZhCn, Self::EnUs];

    pub const fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match normalize_tag(code).as_str() {
            "zh-cn" => Some(Self::ZhCn),
            "en-us" => Some(Self::EnUs),
            _ => None,
        }
    }

    /// Resolve an OS BCP-47 / POSIX locale tag to a supported `Locale`.
    ///
    /// Simplified Chinese tags (`zh`, `zh-CN`, `zh-Hans*`, `zh-SG`) map to `Locale::ZhCn`;
    /// everything else (including Traditional Chinese `zh-TW`/`zh-HK`/`zh-Hant*`, `C`/`POSIX`,
    /// or `None`) falls back to `Locale::EnUs`.
    pub fn resolve_from_tag(tag: Option<&str>) -> Self {
        let Some(raw) = tag else {
            return Self::EnUs;
        };
        let normalized = normalize_tag(raw);
        let mut parts = normalized.split('-').filter(|s| !s.is_empty());
        let Some(lang) = parts.next() else {
            return Self::EnUs;
        };
        if lang != "zh" {
            return Self::EnUs;
        }
        match parts.next() {
            None => Self::ZhCn,
            Some("cn" | "sg" | "hans") => Self::ZhCn,
            Some(_) => Self::EnUs,
        }
    }
}

fn normalize_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_encoding = trimmed.split(['.', '@']).next().unwrap_or("");
    without_encoding.replace('_', "-").to_ascii_lowercase()
}

include!(concat!(env!("OUT_DIR"), "/i18n_gen.rs"));

/// Single-pass `{name}` placeholder interpolation.
///
/// Values substituted for one placeholder are never re-scanned for additional placeholders.
pub fn format_args(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                out.push('{');
                i += 2;
                continue;
            }
            if let Some(rel_end) = template[i + 1..].find('}') {
                let end = i + 1 + rel_end;
                let name = &template[i + 1..end];
                if let Some((_, val)) = args.iter().find(|(k, _)| *k == name) {
                    out.push_str(val);
                } else {
                    out.push_str(&template[i..=end]);
                }
                i = end + 1;
                continue;
            }
        } else if bytes[i] == b'}' && i + 1 < bytes.len() && bytes[i + 1] == b'}' {
            out.push('}');
            i += 2;
            continue;
        }
        let ch = template[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn tray_fmt(locale: Locale, key: TrayKey, args: &[(&str, &str)]) -> String {
    format_args(tray_text(locale, key), args)
}

pub fn host_fmt(locale: Locale, key: HostKey, args: &[(&str, &str)]) -> String {
    format_args(host_text(locale, key), args)
}

pub const fn is_singular(locale: Locale, count: u64) -> bool {
    match locale {
        Locale::EnUs => count == 1,
        Locale::ZhCn => false,
    }
}

static CURRENT_LOCALE: AtomicU8 = AtomicU8::new(Locale::ZhCn as u8);
static OS_LOCALE_DETECTOR: OnceLock<fn() -> Option<String>> = OnceLock::new();

/// Read the active process locale used by Rust host/model feedback helpers.
pub fn current_locale() -> Locale {
    match CURRENT_LOCALE.load(Ordering::Acquire) {
        0 => Locale::ZhCn,
        _ => Locale::EnUs,
    }
}

/// Update the active process locale used by Rust host/model feedback helpers.
pub fn set_current_locale(locale: Locale) {
    CURRENT_LOCALE.store(locale as u8, Ordering::Release);
}

/// Register the platform OS locale detector (e.g. macOS `NSLocale` / Windows `GetUserDefaultLocaleName`).
pub fn register_os_locale_detector(detector: fn() -> Option<String>) {
    let _ = OS_LOCALE_DETECTOR.set(detector);
}

/// Detect the OS locale tag via the registered platform hook or POSIX environment fallback.
pub fn detect_os_locale_tag() -> Option<String> {
    if let Some(detector) = OS_LOCALE_DETECTOR.get() {
        return detector();
    }
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Resolve and store the process locale from `ZENPIE_LANG` > `pref` > OS locale > `en-US`.
pub fn sync_current_locale_from_pref(pref: LocalePreference) -> Locale {
    let env_override = std::env::var("ZENPIE_LANG")
        .ok()
        .and_then(|v| LocalePreference::parse(&v));
    let effective = env_override.unwrap_or(pref);
    let os_tag = if matches!(effective, LocalePreference::System) {
        detect_os_locale_tag()
    } else {
        None
    };
    let resolved = effective.resolve(os_tag.as_deref());
    set_current_locale(resolved);
    resolved
}

/// Lookup a `HostKey` string for the active process locale.
pub fn host_t(key: HostKey) -> &'static str {
    host_text(current_locale(), key)
}

/// Format a `HostKey` template for the active process locale.
pub fn host_f(key: HostKey, args: &[(&str, &str)]) -> String {
    host_fmt(current_locale(), key, args)
}

/// Format a count-dependent `HostKey` pair (`one`/`other`) for an explicit `locale`.
pub fn host_plural_for(
    locale: Locale,
    one: HostKey,
    other: HostKey,
    count: u64,
    extra: &[(&str, &str)],
) -> String {
    let key = if is_singular(locale, count) {
        one
    } else {
        other
    };
    let count_str = count.to_string();
    let mut args = Vec::with_capacity(extra.len() + 1);
    args.push(("count", count_str.as_str()));
    args.extend_from_slice(extra);
    host_fmt(locale, key, &args)
}

/// Format a count-dependent `HostKey` pair (`one`/`other`) for the active process locale.
pub fn host_plural(one: HostKey, other: HostKey, count: u64, extra: &[(&str, &str)]) -> String {
    host_plural_for(current_locale(), one, other, count, extra)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::DesktopPrefs;

    #[test]
    fn locale_preference_deser_roundtrip_and_fallback() {
        for (pref, expected_json) in [
            (LocalePreference::System, "\"system\""),
            (LocalePreference::ZhCn, "\"zh-CN\""),
            (LocalePreference::EnUs, "\"en-US\""),
        ] {
            let encoded = zenpie_x::json::to_string(&pref).expect("serialize LocalePreference");
            assert_eq!(encoded, expected_json);
            let decoded: LocalePreference =
                zenpie_x::json::from_str(&encoded).expect("deserialize LocalePreference");
            assert_eq!(decoded, pref);
        }

        let unknown: LocalePreference =
            zenpie_x::json::from_str("\"fr-FR\"").expect("unknown falls back to default");
        assert_eq!(unknown, LocalePreference::System);

        // Legacy desktop.json without `locale` field deserializes cleanly to System.
        let legacy: DesktopPrefs =
            zenpie_x::json::from_str(r#"{"schema_version":2,"appearance_mode":"dark"}"#)
                .expect("legacy DesktopPrefs");
        assert_eq!(legacy.locale, LocalePreference::System);

        let prefs = DesktopPrefs {
            locale: LocalePreference::EnUs,
            ..Default::default()
        };
        let raw = zenpie_x::json::to_string(&prefs).expect("serialize DesktopPrefs");
        assert!(raw.contains("\"locale\":\"en-US\""));
        let back: DesktopPrefs = zenpie_x::json::from_str(&raw).expect("deserialize DesktopPrefs");
        assert_eq!(back.locale, LocalePreference::EnUs);
    }

    #[test]
    fn resolve_from_tag_covers_os_variants() {
        for zh_tag in [
            "zh",
            "ZH",
            "zh-CN",
            "zh_CN",
            "zh_CN.UTF-8",
            "zh-Hans",
            "zh-Hans-CN",
            "zh-Hans-US",
            "zh-SG",
            "zh_SG.UTF-8",
            " zh-CN@euro ",
        ] {
            assert_eq!(
                Locale::resolve_from_tag(Some(zh_tag)),
                Locale::ZhCn,
                "expected {zh_tag:?} -> ZhCn"
            );
        }

        for en_tag in [
            "",
            "   ",
            "C",
            "POSIX",
            "en",
            "en-US",
            "en_US.UTF-8",
            "en-GB",
            "ja-JP",
            "fr-FR",
            "zh-TW",
            "zh_TW.UTF-8",
            "zh-HK",
            "zh-Hant",
            "zh-Hant-TW",
            "zh-Hant-HK",
        ] {
            assert_eq!(
                Locale::resolve_from_tag(Some(en_tag)),
                Locale::EnUs,
                "expected {en_tag:?} -> EnUs"
            );
        }
        assert_eq!(Locale::resolve_from_tag(None), Locale::EnUs);

        assert_eq!(LocalePreference::ZhCn.resolve(Some("en-US")), Locale::ZhCn);
        assert_eq!(LocalePreference::EnUs.resolve(Some("zh-CN")), Locale::EnUs);
        assert_eq!(
            LocalePreference::System.resolve(Some("zh-Hans-CN")),
            Locale::ZhCn
        );
        assert_eq!(
            LocalePreference::System.resolve(Some("de-DE")),
            Locale::EnUs
        );
    }

    #[test]
    fn lookup_tables_format_args_and_plural() {
        assert_eq!(Locale::from_code("zh-CN"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_code("en-US"), Some(Locale::EnUs));
        assert_eq!(Locale::from_code("fr-FR"), None);

        assert_eq!(tray_text(Locale::ZhCn, TrayKey::MenuOpen), "打开 ZenPie");
        assert_eq!(tray_text(Locale::EnUs, TrayKey::MenuOpen), "Open ZenPie");
        assert_eq!(
            tray_fmt(Locale::ZhCn, TrayKey::StatusActiveCount, &[("count", "3")]),
            "3 个进行中"
        );
        assert_eq!(
            tray_fmt(Locale::EnUs, TrayKey::StatusActiveCount, &[("count", "3")]),
            "3 active"
        );

        assert_eq!(
            host_fmt(
                Locale::EnUs,
                HostKey::ErrorOpenUrlFailed,
                &[("detail", "denied")]
            ),
            "Unable to open URL: denied"
        );

        // Single-pass guarantee: arg value containing `{b}` is not re-expanded.
        assert_eq!(
            format_args("{a} -> {b}", &[("a", "{b}"), ("b", "ok")]),
            "{b} -> ok"
        );
        assert_eq!(format_args("{{literal}} {x}", &[("x", "1")]), "{literal} 1");

        assert!(is_singular(Locale::EnUs, 1));
        assert!(!is_singular(Locale::EnUs, 0));
        assert!(!is_singular(Locale::EnUs, 2));
        assert!(!is_singular(Locale::ZhCn, 1));

        assert_eq!(
            host_plural_for(
                Locale::EnUs,
                HostKey::HubMcpAddedWithToolsOne,
                HostKey::HubMcpAddedWithToolsOther,
                1,
                &[("id", "github")]
            ),
            "Added github; connected (1 tool)"
        );
        assert_eq!(
            host_plural_for(
                Locale::EnUs,
                HostKey::HubMcpAddedWithToolsOne,
                HostKey::HubMcpAddedWithToolsOther,
                3,
                &[("id", "github")]
            ),
            "Added github; connected (3 tools)"
        );
    }

    #[test]
    fn model_bilingual_helpers_localize_en_us_and_zh_cn() {
        use crate::federation::zone_label_for;
        use crate::oauth_loopback::callback_html;
        use crate::plugins::{ApprovalDialogModel, PluginHost, format_capability_summary_for};
        use crate::shell::{PluginCategory, SettingsSection};
        use crate::skill_meta::load_mode_short_label_for;
        use crate::tokens::{AppearanceMode, ThemePreset};
        use crate::updater::hint_for_state_for;
        use zenpie_api::{CapabilityDiff, NetworkZone, PluginUpdateDiff};
        use zenpie_decl::LoadMode;
        use zenpie_x::ota::UpdateState;

        assert_eq!(zone_label_for(NetworkZone::Local, Locale::ZhCn), "本机");
        assert_eq!(zone_label_for(NetworkZone::Local, Locale::EnUs), "Local");
        assert_eq!(
            SettingsSection::Network.label_for(Locale::EnUs),
            "Network & Proxy"
        );
        assert_eq!(
            PluginCategory::Provider.label_for(Locale::EnUs),
            "Providers"
        );
        assert_eq!(
            ThemePreset::GoogleBlue.label_for(Locale::EnUs),
            "Google Blue"
        );
        assert_eq!(AppearanceMode::System.label_for(Locale::EnUs), "System");
        assert_eq!(
            load_mode_short_label_for(LoadMode::Dynamic, Locale::EnUs),
            "On demand"
        );
        assert_eq!(
            load_mode_short_label_for(LoadMode::Static, Locale::EnUs),
            "Always"
        );

        let html_en = callback_html(Locale::EnUs, false);
        assert!(html_en.contains("lang=\"en-US\""));
        assert!(html_en.contains("Signed in — return to ZenPie"));
        let html_err_en = callback_html(Locale::EnUs, true);
        assert!(html_err_en.contains("lang=\"en-US\""));
        assert!(html_err_en.contains("Authorization incomplete"));

        let diff = PluginUpdateDiff {
            id: "test-plugin".into(),
            repository: "org/repo".into(),
            from_version: None,
            to_version: "1.0.0".into(),
            old_combined_sha256: None,
            new_combined_sha256: "abc".into(),
            package_sha256: "def".into(),
            kind: "wasm".into(),
            kind_escalated: false,
            requires_individual_confirmation: true,
            added: CapabilityDiff {
                allow_private_network: true,
                http_allow_hosts: vec!["api.example.com".into()],
                ..Default::default()
            },
            capabilities: zenpie_x::json::Value::Null,
        };
        let dialog_en = ApprovalDialogModel::from_diff_for(diff, PluginHost::Gateway, Locale::EnUs);
        assert_eq!(dialog_en.primary_action, "Install & Enable");
        assert_eq!(
            dialog_en.permission_summary_for(Locale::EnUs),
            "Review the permissions requested by this plugin before installing"
        );
        assert!(
            dialog_en
                .permission_diffs
                .iter()
                .any(|line| line.category == "Allowed Domains")
        );

        let caps = zenpie_x::json::json!({ "storage": true, "mcp_stdio": true });
        let cap_rows = format_capability_summary_for(&caps, Locale::EnUs);
        assert!(cap_rows.iter().any(|(k, _)| *k == "Plugin Storage"));
        assert!(cap_rows.iter().any(|(k, _)| *k == "Run Local Commands"));

        let client_lbl = host_text(Locale::EnUs, HostKey::OpsOtaClientLabel);
        assert_eq!(
            hint_for_state_for(
                &UpdateState::Downloading {
                    version: "1.2.3".into()
                },
                client_lbl,
                Locale::EnUs
            )
            .as_deref(),
            Some(format!("Downloading {client_lbl} v1.2.3…").as_str())
        );
    }
}
