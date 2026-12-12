use std::path::PathBuf;
use std::time::Duration;

use zenpie_desktop::demo::DemoMode;
use zenpie_desktop::orrery::CameraPose;
use zenpie_desktop::tokens::ThemeMode;
use zenpie_desktop::ui::{NavTab, SystemSection};

use super::story_runner::{DEFAULT_STORY_SPEC, StoryTarget, parse_story_spec};
use super::{GuiArgs, LifecyclePolicy, WindowCloseOutcome};

#[test]
fn parses_gui_cli_options_and_rejects_invalid_values() {
    let args = GuiArgs::from_cli(
        Some("models"),
        Some("dark"),
        Some("operational"),
        false,
        Some("1240x800"),
        Some(500),
        true,
        true,
        true,
        true,
        Some(PathBuf::from("target/ui-snapshots")),
        Some("workbench,dark:models:drawer"),
        Some(PathBuf::from("target/tokens.dev.json")),
    )
    .expect("valid gui args");
    assert_eq!(
        args,
        GuiArgs {
            page: Some(NavTab::Models),
            theme: Some(ThemeMode::Dark),
            orrery: Some(CameraPose::Operational),
            size: Some((1240.0, 800.0)),
            exit_after: Some(Duration::from_millis(500)),
            demo: true,
            gallery: true,
            worst_case: true,
            minimized: true,
            snapshot_dir: Some(PathBuf::from("target/ui-snapshots")),
            story_spec: Some("workbench,dark:models:drawer".into()),
            watch_tokens: Some(PathBuf::from("target/tokens.dev.json")),
        }
    );

    let compat = GuiArgs::from_cli(
        Some("capability:mcp-hub"),
        Some("light"),
        Some("expanded"),
        true,
        None,
        None,
        false,
        false,
        false,
        false,
        None,
        None,
        None,
    )
    .expect("compat page alias");
    assert_eq!(compat.page, Some(NavTab::Capabilities));
    assert_eq!(compat.orrery, Some(CameraPose::Expanded));

    assert!(
        GuiArgs::from_cli(
            Some("invalid"),
            None,
            None,
            false,
            None,
            None,
            false,
            false,
            false,
            false,
            None,
            None,
            None
        )
        .is_err()
    );
    assert!(
        GuiArgs::from_cli(
            None,
            None,
            Some("invalid"),
            false,
            None,
            None,
            false,
            false,
            false,
            false,
            None,
            None,
            None
        )
        .is_err()
    );
    assert!(
        GuiArgs::from_cli(
            None,
            None,
            None,
            false,
            None,
            None,
            false,
            false,
            false,
            false,
            None,
            Some("unknown_step"),
            None
        )
        .is_err()
    );
}

#[test]
fn parses_default_and_custom_story_specs() {
    let default_steps = parse_story_spec(DEFAULT_STORY_SPEC).expect("default story");
    assert_eq!(default_steps.len(), 6);
    assert_eq!(default_steps[0].target, StoryTarget::Workbench);
    assert_eq!(
        default_steps[1].target,
        StoryTarget::Models { drawer: true }
    );
    assert_eq!(
        default_steps[2].target,
        StoryTarget::Capabilities { drawer: true }
    );
    assert_eq!(default_steps[4].theme, Some(ThemeMode::Dark));
    assert_eq!(default_steps[5].demo_mode, Some(DemoMode::WorstCase));

    let custom =
        parse_story_spec("dark:operational:system:updates,cmdk,diff,console,empty:capabilities")
            .expect("custom story");
    assert_eq!(custom.len(), 5);
    assert_eq!(custom[0].theme, Some(ThemeMode::Dark));
    assert_eq!(custom[0].pose, Some(CameraPose::Operational));
    assert_eq!(
        custom[0].target,
        StoryTarget::System(SystemSection::Updates)
    );
    assert_eq!(custom[1].target, StoryTarget::CommandPalette);
    assert_eq!(custom[2].target, StoryTarget::SyncDiff);
    assert_eq!(
        custom[3].target,
        StoryTarget::RuntimeConsole { drawer: false }
    );
    assert_eq!(custom[4].demo_mode, Some(DemoMode::Empty));
    assert_eq!(
        custom[4].target,
        StoryTarget::Capabilities { drawer: false }
    );

    assert!(parse_story_spec(" , ").is_err());
    assert!(parse_story_spec("bogus:step").is_err());
}

#[test]
fn lifecycle_policy_distinguishes_tray_close_from_full_quit() {
    assert!(LifecyclePolicy::should_init_tray(false, false));
    assert!(!LifecyclePolicy::should_init_tray(true, false));
    assert!(!LifecyclePolicy::should_init_tray(false, true));
    assert!(!LifecyclePolicy::should_init_tray(true, true));

    let live_with_tray = LifecyclePolicy {
        tray_available: true,
        is_demo: false,
        is_gallery: false,
        has_exit_after: false,
    };
    assert_eq!(
        live_with_tray.on_window_close(),
        WindowCloseOutcome::CloseToTray
    );
    assert!(live_with_tray.should_stop_local_daemon_on_quit());

    let linux_no_tray = LifecyclePolicy {
        tray_available: false,
        is_demo: false,
        is_gallery: false,
        has_exit_after: false,
    };
    assert_eq!(
        linux_no_tray.on_window_close(),
        WindowCloseOutcome::FullQuit
    );
    assert!(linux_no_tray.should_stop_local_daemon_on_quit());

    let demo_with_tray = LifecyclePolicy {
        tray_available: true,
        is_demo: true,
        is_gallery: false,
        has_exit_after: false,
    };
    assert_eq!(
        demo_with_tray.on_window_close(),
        WindowCloseOutcome::CloseToTray
    );
    assert!(!demo_with_tray.should_stop_local_daemon_on_quit());

    let smoke = LifecyclePolicy {
        tray_available: false,
        is_demo: true,
        is_gallery: false,
        has_exit_after: true,
    };
    assert_eq!(smoke.on_window_close(), WindowCloseOutcome::FullQuit);
    assert!(!smoke.should_stop_local_daemon_on_quit());

    let gallery = LifecyclePolicy {
        tray_available: true,
        is_demo: false,
        is_gallery: true,
        has_exit_after: false,
    };
    assert_eq!(gallery.on_window_close(), WindowCloseOutcome::FullQuit);
    assert!(!gallery.should_stop_local_daemon_on_quit());
}
