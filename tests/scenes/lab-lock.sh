#!/bin/bash
# Shared sandbox lock and anti-sleep helpers for scripts/dev.sh and tests/scenes/run.sh.
# Sourced by callers with different shell flags (set -euo pipefail vs set -u); do not set shell options here.
#
# Locking uses kernel-managed BSD flock(2) via Python's fcntl.flock on inherited fd 9.
# Because $LAB_LOCK is never unlinked on release, concurrent callers always lock the same inode,
# and the kernel automatically releases the lock on crash or SIGKILL (zero TOCTOU / stale-PID race).

LAB=${LAB:-${ZENPIE_LAB:-/tmp/zenpie-lab}}
LAB=${LAB%/}
LAB_LOCK=${ZENPIE_LAB_LOCK:-/tmp/zenpie-lab.lock}
LAB_LOCK=${LAB_LOCK%/}
LAB_LOCK_HELD=0
LAB_LOCK_WAITER=""

lab_lock_owner_pid() {
  local pid=""
  if [ -f "$LAB_LOCK" ]; then
    pid=$(tr -dc '0-9' < "$LAB_LOCK" 2>/dev/null || true)
  elif [ -f "$LAB_LOCK/pid" ]; then
    pid=$(tr -dc '0-9' < "$LAB_LOCK/pid" 2>/dev/null || true)
  fi
  printf '%s' "$pid"
}

_prepare_lab_lock_path() {
  mkdir -p "$(dirname "$LAB_LOCK")" 2>/dev/null || return 1
  if [ -d "$LAB_LOCK" ]; then
    # One-time migration from legacy mkdir-based lock directories without clobbering a live owner.
    local legacy_pid="" entry=""
    if [ -f "$LAB_LOCK/pid" ]; then
      legacy_pid=$(tr -dc '0-9' < "$LAB_LOCK/pid" 2>/dev/null || true)
      if [ -n "$legacy_pid" ] && kill -0 "$legacy_pid" 2>/dev/null; then
        return 11
      fi
    fi
    for entry in "$LAB_LOCK"/pid.*; do
      [ -e "$entry" ] || continue
      legacy_pid=$(tr -dc '0-9' < "$entry" 2>/dev/null || true)
      if [ -z "$legacy_pid" ]; then
        legacy_pid=${entry##*.}
        legacy_pid=$(printf '%s' "$legacy_pid" | tr -dc '0-9')
      fi
      if [ -n "$legacy_pid" ] && kill -0 "$legacy_pid" 2>/dev/null; then
        return 11
      fi
    done
    rm -rf "$LAB_LOCK" 2>/dev/null || return 1
    [ ! -d "$LAB_LOCK" ] || return 1
  fi
  return 0
}

try_acquire_lab_lock() {
  if [ "${LAB_LOCK_HELD:-0}" -eq 1 ]; then
    return 0
  fi
  local rc=0
  if _prepare_lab_lock_path; then
    :
  else
    rc=$?
    return "$rc"
  fi
  if ! exec 9<>"$LAB_LOCK"; then
    return 1
  fi
  if python3 - "$$" <<'PY'
import fcntl, os, sys

pid = sys.argv[1]
try:
    fcntl.flock(9, fcntl.LOCK_EX | fcntl.LOCK_NB)
except BlockingIOError:
    sys.exit(11)
except OSError as exc:
    sys.stderr.write(f"sandbox lock error: {exc}\n")
    sys.exit(12)
os.ftruncate(9, 0)
os.lseek(9, 0, os.SEEK_SET)
os.write(9, f"{pid}\n".encode("ascii"))
os.fsync(9)
PY
  then
    LAB_LOCK_HELD=1
    return 0
  else
    rc=$?
    exec 9>&-
    return "$rc"
  fi
}

acquire_lab_lock() {
  local rc=0
  if try_acquire_lab_lock; then
    return 0
  else
    rc=$?
  fi
  if [ "$rc" -ne 11 ]; then
    echo "ERROR: failed to access sandbox lock $LAB_LOCK (exit $rc)" >&2
    return 1
  fi

  local last_owner="" owner_pid=""
  owner_pid=$(lab_lock_owner_pid)
  echo "==> Waiting for sandbox lock $LAB_LOCK (held by PID ${owner_pid:-unknown})..."
  last_owner="$owner_pid"

  # Wait out any active legacy directory lock before switching to flock on the regular file.
  while [ -d "$LAB_LOCK" ]; do
    if _prepare_lab_lock_path; then
      break
    else
      rc=$?
      if [ "$rc" -ne 11 ]; then
        echo "ERROR: failed to migrate legacy sandbox lock $LAB_LOCK (exit $rc)" >&2
        return 1
      fi
    fi
    owner_pid=$(lab_lock_owner_pid)
    if [ -n "$owner_pid" ] && [ "$owner_pid" != "$last_owner" ]; then
      echo "==> Waiting for sandbox lock $LAB_LOCK (held by PID $owner_pid)..."
      last_owner="$owner_pid"
    fi
    sleep 1
  done

  if ! exec 9<>"$LAB_LOCK"; then
    echo "ERROR: failed to open sandbox lock $LAB_LOCK" >&2
    return 1
  fi

  # Run blocking flock in a child and wait on it so bash traps (INT/TERM) interrupt immediately.
  python3 - "$$" <<'PY' &
import fcntl, os, sys

pid = sys.argv[1]
try:
    fcntl.flock(9, fcntl.LOCK_EX)
except OSError as exc:
    sys.stderr.write(f"sandbox lock error: {exc}\n")
    sys.exit(1)
os.ftruncate(9, 0)
os.lseek(9, 0, os.SEEK_SET)
os.write(9, f"{pid}\n".encode("ascii"))
os.fsync(9)
PY
  LAB_LOCK_WAITER=$!
  if wait "$LAB_LOCK_WAITER"; then
    LAB_LOCK_WAITER=""
    LAB_LOCK_HELD=1
    return 0
  else
    rc=$?
    LAB_LOCK_WAITER=""
    exec 9>&-
    return "$rc"
  fi
}

release_lab_lock() {
  if [ -n "${LAB_LOCK_WAITER:-}" ]; then
    kill "$LAB_LOCK_WAITER" 2>/dev/null || true
    wait "$LAB_LOCK_WAITER" 2>/dev/null || true
    LAB_LOCK_WAITER=""
  fi
  if [ "${LAB_LOCK_HELD:-0}" -eq 1 ]; then
    # Clear owner PID while still holding the exclusive flock; never unlink $LAB_LOCK.
    python3 -c 'import os
try:
    os.ftruncate(9, 0)
except OSError:
    pass
' 2>/dev/null || true
  fi
  exec 9>&-
  LAB_LOCK_HELD=0
}

run_with_caffeinate() {
  if [ "$(uname -s)" = "Darwin" ] && [ -x /usr/bin/caffeinate ]; then
    /usr/bin/caffeinate -di "$@" 9>&-
  else
    "$@" 9>&-
  fi
}

build_ui_if_needed() {
  local root_dir=$1
  local ui_dir="$root_dir/apps/desktop-ui"
  local dist_stamp="$ui_dir/dist/index.html"
  if [ ! -f "$dist_stamp" ]; then
    (cd "$ui_dir" && npm run build >/dev/null)
    return $?
  fi
  local p
  local inputs=(
    "$ui_dir/src"
    "$ui_dir/public"
    "$root_dir/locales"
    "$ui_dir/index.html"
    "$ui_dir/package.json"
    "$ui_dir/package-lock.json"
    "$ui_dir/vite.config.ts"
    "$ui_dir/tsconfig.json"
    "$ui_dir/tsconfig.app.json"
    "$ui_dir/tsconfig.node.json"
    "$ui_dir/node_modules/.package-lock.json"
    "$root_dir/scripts/gen-i18n-types.mjs"
  )
  for p in "${inputs[@]}"; do
    if [ ! -e "$p" ]; then
      (cd "$ui_dir" && npm run build >/dev/null)
      return $?
    fi
  done
  local newer=""
  if ! newer=$(find "${inputs[@]}" -newer "$dist_stamp"); then
    (cd "$ui_dir" && npm run build >/dev/null)
    return $?
  fi
  if [ -n "$newer" ]; then
    (cd "$ui_dir" && npm run build >/dev/null)
  fi
}
