#!/bin/bash
# Run one command with a throwaway home, unable to reach the ZenPie in daily use or the operator's files.
HERE=$(cd "$(dirname "$0")" && pwd)
exec env -i HOME="$LAB/home" ZENPIE_HOME="$LAB/home/.zenpie" PATH="$LAB/bin:/usr/bin:/bin:/usr/sbin:/sbin" \
  TMPDIR="$LAB/tmp" LANG=zh_CN.UTF-8 SEED="${SEED-}" RUST_LOG="${RUST_LOG-}" \
  ZENPIE_THEME="${ZENPIE_THEME-}" ZENPIE_LANG="${ZENPIE_LANG-}" ZENPIE_NO_FOCUS="${ZENPIE_NO_FOCUS-}" \
  ZENPIE_EXIT_AFTER_MS="${ZENPIE_EXIT_AFTER_MS-}" \
  ZENPIE_TRAY_SCREENSHOT="${ZENPIE_TRAY_SCREENSHOT-}" \
  ZENPIE_TRAY_SHOWCASE="${ZENPIE_TRAY_SHOWCASE-}" \
  ZENPIE_GATEWAY_BIN="${ZENPIE_GATEWAY_BIN-}" \
  ZENPIE_DAEMON_BIN="${ZENPIE_DAEMON_BIN-}" \
  ZENPIE_VERIFY_DIR="${ZENPIE_VERIFY_DIR-}" \
  ZENPIE_VERIFY_SCRIPT="${ZENPIE_VERIFY_SCRIPT-}" \
  /usr/bin/sandbox-exec -D "REAL_HOME=$HOME" -f "$HERE/${BOX:-box}.sb" "$@"
