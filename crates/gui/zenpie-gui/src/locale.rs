//! Host OS locale detection and priority resolution (`--lang` > `ZENPIE_LANG` > prefs > OS > `en-US`).

use std::sync::RwLock;

use zenpie_gui_model::i18n::{Locale, LocalePreference};

static CLI_LANG_OVERRIDE: RwLock<Option<LocalePreference>> = RwLock::new(None);

/// Record an explicit CLI `--lang` override for the current process.
pub fn set_cli_lang_override(raw: Option<&str>) {
    let parsed = raw.and_then(LocalePreference::parse);
    let mut guard = match CLI_LANG_OVERRIDE.write() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    *guard = parsed;
}

/// Read the CLI `--lang` override if set.
pub fn cli_lang_override() -> Option<LocalePreference> {
    let guard = match CLI_LANG_OVERRIDE.read() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    *guard
}

/// Read and parse `ZENPIE_LANG` from the environment.
pub fn env_lang_override() -> Option<LocalePreference> {
    let raw = std::env::var("ZENPIE_LANG").ok()?;
    LocalePreference::parse(&raw)
}

/// Return the highest-priority explicit override (`--lang` > `ZENPIE_LANG`), if any.
pub fn explicit_lang_override() -> Option<LocalePreference> {
    cli_lang_override().or_else(env_lang_override)
}

/// Pure priority resolution helper:
/// CLI `--lang` > env `ZENPIE_LANG` > `DesktopPrefs.locale` (if not `System`) > OS locale > `Locale::EnUs`.
pub fn resolve_locale(
    cli_override: Option<LocalePreference>,
    env_override: Option<LocalePreference>,
    pref: LocalePreference,
    os_tag: Option<&str>,
) -> Locale {
    let effective_pref = cli_override.or(env_override).unwrap_or(pref);
    effective_pref.resolve(os_tag)
}

/// Resolve a stored `DesktopPrefs.locale` preference against the host OS locale (ignoring CLI/env override).
pub fn resolve_preference_locale(pref: LocalePreference) -> Locale {
    let os_tag = if matches!(pref, LocalePreference::System) {
        detect_os_locale_tag()
    } else {
        None
    };
    pref.resolve(os_tag.as_deref())
}

/// Resolve the active locale for the current process (`--lang` > `ZENPIE_LANG` > `pref` > OS > `en-US`).
pub fn resolve_active_locale(pref: LocalePreference) -> Locale {
    let cli = cli_lang_override();
    let env = env_lang_override();
    let effective = cli.or(env).unwrap_or(pref);
    let os_tag = if matches!(effective, LocalePreference::System) {
        detect_os_locale_tag()
    } else {
        None
    };
    resolve_locale(cli, env, pref, os_tag.as_deref())
}

/// Resolved locale code when `--lang` or `ZENPIE_LANG` is active; `None` otherwise.
pub fn locale_override_code() -> Option<&'static str> {
    let ov = explicit_lang_override()?;
    Some(resolve_preference_locale(ov).code())
}

#[cfg(any(target_os = "macos", not(target_os = "windows")))]
fn detect_posix_env_locale() -> Option<String> {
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

#[cfg(target_os = "macos")]
#[expect(
    unsafe_code,
    reason = "macOS 通过 Objective-C 运行时读取 NSLocale.preferredLanguages 获取系统首选语言"
)]
pub fn detect_os_locale_tag() -> Option<String> {
    use objc2::rc::Retained;
    use objc2::{class, msg_send};
    use objc2_foundation::{NSArray, NSString};

    let langs: Option<Retained<NSArray<NSString>>> =
        unsafe { msg_send![class!(NSLocale), preferredLanguages] };
    if let Some(langs) = langs
        && let Some(first) = langs.firstObject()
    {
        let s = first.to_string();
        if !s.trim().is_empty() {
            return Some(s);
        }
    }
    detect_posix_env_locale()
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "Windows 直接调用 kernel32 GetUserDefaultLocaleName 获取系统用户区域标签，避免改动 Cargo.lock"
)]
pub fn detect_os_locale_tag() -> Option<String> {
    const LOCALE_NAME_MAX_LENGTH: usize = 85;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
    }

    let mut buf = [0u16; LOCALE_NAME_MAX_LENGTH];
    // SAFETY: `buf` has length `LOCALE_NAME_MAX_LENGTH` UTF-16 code units as required by Win32.
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len > 1 {
        let slice = &buf[..(len as usize - 1)];
        let tag = String::from_utf16_lossy(slice);
        if !tag.trim().is_empty() {
            return Some(tag);
        }
    }
    None
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn detect_os_locale_tag() -> Option<String> {
    detect_posix_env_locale()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_order_cli_then_env_then_pref_then_os_then_en_us() {
        // CLI overrides env, pref, and OS.
        assert_eq!(
            resolve_locale(
                Some(LocalePreference::EnUs),
                Some(LocalePreference::ZhCn),
                LocalePreference::ZhCn,
                Some("zh-Hans-CN"),
            ),
            Locale::EnUs
        );

        // CLI `system` overrides env & pref to follow OS locale.
        assert_eq!(
            resolve_locale(
                Some(LocalePreference::System),
                Some(LocalePreference::EnUs),
                LocalePreference::EnUs,
                Some("zh-Hans-CN"),
            ),
            Locale::ZhCn
        );

        // Env overrides pref and OS.
        assert_eq!(
            resolve_locale(
                None,
                Some(LocalePreference::EnUs),
                LocalePreference::ZhCn,
                Some("zh-CN"),
            ),
            Locale::EnUs
        );

        // Pref overrides OS when not System.
        assert_eq!(
            resolve_locale(None, None, LocalePreference::ZhCn, Some("en-US")),
            Locale::ZhCn
        );

        // Pref System follows OS, falling back to EnUs on unsupported locale.
        assert_eq!(
            resolve_locale(None, None, LocalePreference::System, Some("zh-SG")),
            Locale::ZhCn
        );
        assert_eq!(
            resolve_locale(None, None, LocalePreference::System, Some("ja-JP")),
            Locale::EnUs
        );
        assert_eq!(
            resolve_locale(None, None, LocalePreference::System, None),
            Locale::EnUs
        );
    }
}
