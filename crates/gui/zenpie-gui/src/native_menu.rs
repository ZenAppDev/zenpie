//! Native macOS application menu bar, localized from `locales/*/host.json`.
//!
//! Mirrors Tauri's default macOS menu (app, File, Edit, View, Window, Help) so every
//! label follows the window language, including switches made in Settings.

use std::sync::atomic::{AtomicU8, Ordering};

use tauri::menu::{
    AboutMetadata, HELP_SUBMENU_ID, Menu, PredefinedMenuItem, Submenu, WINDOW_SUBMENU_ID,
};
use tauri::{AppHandle, Runtime};
use zenpie_gui_model::i18n::{HostKey, Locale, current_locale, host_fmt, host_text};

/// Last locale this process applied to the menu bar; `u8::MAX` means "not built yet".
static APPLIED_LOCALE: AtomicU8 = AtomicU8::new(u8::MAX);

/// Build the menu bar for the active process locale and record it as applied.
pub fn build_current<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let locale = current_locale();
    let menu = build(app, locale)?;
    APPLIED_LOCALE.store(locale as u8, Ordering::Release);
    Ok(menu)
}

/// Use the locale resolved by the window, not the process-wide startup override.
pub fn refresh<R: Runtime>(app: &AppHandle<R>, locale: Locale) {
    let result = install_if_changed(&APPLIED_LOCALE, locale, |locale| {
        app.set_menu(build(app, locale)?).map(|_| ())
    });
    if let Err(error) = result {
        tracing::warn!(%error, "failed to refresh localized native menu");
    }
}

fn install_if_changed<E>(
    applied: &AtomicU8,
    locale: Locale,
    install: impl FnOnce(Locale) -> Result<(), E>,
) -> Result<(), E> {
    if applied.load(Ordering::Acquire) != locale as u8 {
        install(locale)?;
        applied.store(locale as u8, Ordering::Release);
    }
    Ok(())
}

fn build<R: Runtime>(app: &AppHandle<R>, locale: Locale) -> tauri::Result<Menu<R>> {
    let pkg_info = app.package_info();
    let config = app.config();
    let app_name = pkg_info.name.as_str();
    let about_metadata = AboutMetadata {
        name: Some(pkg_info.name.clone()),
        version: Some(pkg_info.version.to_string()),
        copyright: config.bundle.copyright.clone(),
        authors: config.bundle.publisher.clone().map(|p| vec![p]),
        ..Default::default()
    };
    let named = |key: HostKey| host_fmt(locale, key, &[("name", app_name)]);
    let text = |key: HostKey| host_text(locale, key);

    let app_menu = Submenu::with_items(
        app,
        app_name,
        true,
        &[
            &PredefinedMenuItem::about(
                app,
                Some(&named(HostKey::MenuAbout)),
                Some(about_metadata),
            )?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, Some(text(HostKey::MenuServices)))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, Some(&named(HostKey::MenuHide)))?,
            &PredefinedMenuItem::hide_others(app, Some(text(HostKey::MenuHideOthers)))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::quit(app, Some(&named(HostKey::MenuQuit)))?,
        ],
    )?;

    let file_menu = Submenu::with_items(
        app,
        text(HostKey::MenuFile),
        true,
        &[&PredefinedMenuItem::close_window(
            app,
            Some(text(HostKey::MenuCloseWindow)),
        )?],
    )?;

    let edit_menu = Submenu::with_items(
        app,
        text(HostKey::MenuEdit),
        true,
        &[
            &PredefinedMenuItem::undo(app, Some(text(HostKey::MenuUndo)))?,
            &PredefinedMenuItem::redo(app, Some(text(HostKey::MenuRedo)))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, Some(text(HostKey::MenuCut)))?,
            &PredefinedMenuItem::copy(app, Some(text(HostKey::MenuCopy)))?,
            &PredefinedMenuItem::paste(app, Some(text(HostKey::MenuPaste)))?,
            &PredefinedMenuItem::select_all(app, Some(text(HostKey::MenuSelectAll)))?,
        ],
    )?;

    let view_menu = Submenu::with_items(
        app,
        text(HostKey::MenuView),
        true,
        &[&PredefinedMenuItem::fullscreen(
            app,
            Some(text(HostKey::MenuFullscreen)),
        )?],
    )?;

    let window_menu = Submenu::with_id_and_items(
        app,
        WINDOW_SUBMENU_ID,
        text(HostKey::MenuWindow),
        true,
        &[
            &PredefinedMenuItem::minimize(app, Some(text(HostKey::MenuMinimize)))?,
            &PredefinedMenuItem::maximize(app, Some(text(HostKey::MenuZoom)))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::close_window(app, Some(text(HostKey::MenuCloseWindow)))?,
        ],
    )?;

    let help_menu =
        Submenu::with_id_and_items(app, HELP_SUBMENU_ID, text(HostKey::MenuHelp), true, &[])?;

    Menu::with_items(
        app,
        &[
            &app_menu,
            &file_menu,
            &edit_menu,
            &view_menu,
            &window_menu,
            &help_menu,
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_selection_replaces_startup_override_and_retries_failed_installs() {
        for (startup, selected) in [(Locale::EnUs, Locale::ZhCn), (Locale::ZhCn, Locale::EnUs)] {
            let applied = AtomicU8::new(startup as u8);
            let mut attempts = Vec::new();
            let mut install = |locale| {
                attempts.push(locale);
                if attempts.len() == 1 { Err(()) } else { Ok(()) }
            };
            assert!(install_if_changed(&applied, selected, &mut install).is_err());
            assert_eq!(applied.load(Ordering::Acquire), startup as u8);
            install_if_changed(&applied, selected, &mut install).expect("retry installs the menu");
            install_if_changed(&applied, selected, &mut install).expect("skip unchanged locale");
            assert_eq!(attempts, [selected, selected]);
            assert_eq!(applied.load(Ordering::Acquire), selected as u8);
        }
    }

    #[test]
    fn menu_labels_follow_locale() {
        let zh = |key: HostKey| host_text(Locale::ZhCn, key);
        let en = |key: HostKey| host_text(Locale::EnUs, key);
        for key in [
            HostKey::MenuFile,
            HostKey::MenuEdit,
            HostKey::MenuView,
            HostKey::MenuWindow,
            HostKey::MenuHelp,
            HostKey::MenuServices,
            HostKey::MenuHideOthers,
            HostKey::MenuCloseWindow,
            HostKey::MenuUndo,
            HostKey::MenuRedo,
            HostKey::MenuCut,
            HostKey::MenuCopy,
            HostKey::MenuPaste,
            HostKey::MenuSelectAll,
            HostKey::MenuFullscreen,
            HostKey::MenuMinimize,
            HostKey::MenuZoom,
        ] {
            assert_ne!(zh(key), en(key), "menu label {key:?} must be translated");
            assert!(
                !zh(key).is_ascii(),
                "menu label {key:?} zh-CN must be Chinese"
            );
        }
        for key in [HostKey::MenuAbout, HostKey::MenuHide, HostKey::MenuQuit] {
            let zh_label = host_fmt(Locale::ZhCn, key, &[("name", "ZenPie")]);
            let en_label = host_fmt(Locale::EnUs, key, &[("name", "ZenPie")]);
            assert!(zh_label.ends_with(" ZenPie"), "{key:?} keeps the app name");
            assert!(en_label.ends_with(" ZenPie"), "{key:?} keeps the app name");
            assert!(
                !zh_label.trim_end_matches(" ZenPie").is_ascii(),
                "{key:?} zh-CN must be Chinese"
            );
        }
        assert_eq!(en(HostKey::MenuFile), "File");
        assert_eq!(en(HostKey::MenuEdit), "Edit");
        assert_eq!(en(HostKey::MenuView), "View");
        assert_eq!(en(HostKey::MenuWindow), "Window");
        assert_eq!(en(HostKey::MenuHelp), "Help");
        assert_eq!(en(HostKey::MenuFullscreen), "Toggle Full Screen");
        assert_eq!(en(HostKey::MenuCloseWindow), "Close Window");
        assert_eq!(zh(HostKey::MenuFile), "文件");
        assert_eq!(zh(HostKey::MenuEdit), "编辑");
    }
}
