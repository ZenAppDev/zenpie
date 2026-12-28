# Legacy Single-Binary OTA Bridge Inventory

Bridge scope: enables `<= v0.2.9-rc.4` single-binary (`zenpie`) installations to OTA-upgrade into the split `zenpie-gateway` (`zenpie`) + `zenpie-gui` binaries via legacy `zenpie-v*` release assets.

Non-bridge fix kept permanently: `assets/installer/zenpie.nsi` (`IsWow64Process2` out-param syntax and integer machine-id comparison) and `sync_windows_uninstall_version` (`DisplayIcon` sync).

## Files to Delete

- `crates/gateway/zenpie-gateway/src/cli/legacy_bridge.rs`
- `crates/gui/zenpie-gui/src/bin/zenpie-macos-bridge.rs`
- `docs/legacy-bridge-removal.md`

## Code Symbols and Entries to Remove

### `crates/shared/zenpie-x`

- `crates/shared/zenpie-x/src/ota/status.rs`: `PendingHealth::confirm_legacy_healthy` and its `.or_else(...)` call in `PendingHealth::confirm_healthy`; unused `clean_legacy_staging_files` import.
- `crates/shared/zenpie-x/src/ota/reconcile.rs`: `is_legacy_staging_entry`, `clean_legacy_staging_files`, legacy `PendingHealth::confirm_legacy_healthy` fallbacks in `reconcile_pending_update_dyn`, and legacy `data_dir.join("update")` entry in `cleanup_previous_binaries`.

### `crates/gateway/zenpie-gateway`

- `crates/gateway/zenpie-gateway/src/cli.rs`: `pub(crate) mod legacy_bridge;`.
- `crates/gateway/zenpie-gateway/src/main.rs`:
  - `cli::legacy_bridge::try_run(&raw_args)` dispatch.
  - `#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]`, `AttachConsole` / `SetStdHandle` / `GetFileType` / `valid_std_handle` / `attach_parent_console`, and `attach_console_for_cli()` calls (if reverting `zenpie.exe` to console subsystem).

### `crates/gui/zenpie-gui`

- `crates/gui/zenpie-gui/Cargo.toml`: `[[bin]] name = "zenpie-macos-bridge"` target and `"Win32_Storage_FileSystem"` feature on `windows`.
- `crates/gui/zenpie-gui/src/model/win_shortcuts.rs`: `migrate_legacy_shortcuts` and `ShortcutBackends.read_shortcut_target`.
- `crates/gui/zenpie-gui/src/app/win_shell.rs`: `read_shortcut_target`, `STGM` import, and `read_shortcut_target` field registration in `register_backends`.
- `crates/gui/zenpie-gui/src/app/main_window.rs`: `crate::model::win_shortcuts::migrate_legacy_shortcuts()` call.
- `crates/gui/zenpie-gui/src/app/tray_app.rs`: `crate::model::win_shortcuts::migrate_legacy_shortcuts()` call and `super::win_shell::register_backends()` call (if unused by tray).

### Release Script and Workflows

- `scripts/release.py`:
  - `"zenpie": "zenpie"` entry in `FAMILY_BINARIES`.
  - `legacy_bridge` parameter and branch in `dmg_name`.
  - `archive_name("zenpie", ...)` and `dmg_name(ver, legacy_bridge=True)` in `expected_platform_assets`.
  - `--bridge-bin` CLI flag and `bridge_src` / `app_bridge_dst` / `helper_bridge_dst` copy and codesign steps in `cmd_dmg`.
- `.github/workflows/ci.yml`:
  - `zenpie-macos-bridge` `cargo build`, `sign-binaries`, and `notarize-binaries` arguments.
  - `--family zenpie` `release.py package` steps on Linux, Windows, and macOS.
  - `--bridge-bin` `release.py dmg` step and `dist/zenpie-v${VERSION}-${TARGET}.dmg` notarization job.
- `.github/workflows/gateway.yml`:
  - `--family zenpie` `release.py package` step.
- `.github/workflows/desktop.yml`:
  - `zenpie-macos-bridge` `cargo build`, `sign-binaries`, and `notarize-binaries` arguments.
  - `--bridge-bin` `release.py dmg` step and `dist/zenpie-v${VERSION}-${TARGET}.dmg` notarization job.

## Verification After Removal

- `cargo fmt --all --check`
- `cargo check --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `python scripts/release.py package --verify-only --version <ver> --out <dir>`
