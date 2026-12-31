#!/bin/bash
# Shared sandbox lock and anti-sleep helpers for scripts/dev.sh and tests/scenes/run.sh.
# Sourced by callers with different shell flags (set -euo pipefail vs set -u); do not set shell options here.

LAB=${LAB:-${ZENPIE_LAB:-/tmp/zenpie-lab}}
LAB=${LAB%/}
LAB_LOCK=${ZENPIE_LAB_LOCK:-/tmp/zenpie-lab.lock}
LAB_LOCK=${LAB_LOCK%/}
LAB_LOCK_HELD=0

lab_lock_owner_pid() {
  local pid=""
  if [ -f "$LAB_LOCK/pid" ]; then
    pid=$(tr -dc '0-9' < "$LAB_LOCK/pid" 2>/dev/null || true)
  fi
  printf '%s' "$pid"
}

_reclaim_stale_lab_lock() {
  local reclaim_dir="${LAB_LOCK}.reclaim"
  local attempts=0
  while ! mkdir "$reclaim_dir" 2>/dev/null; do
    attempts=$((attempts + 1))
    if [ "$attempts" -ge 5 ]; then
      local rpid=""
      if [ -f "$reclaim_dir/pid" ]; then
        rpid=$(tr -dc '0-9' < "$reclaim_dir/pid" 2>/dev/null || true)
      fi
      if [ -z "$rpid" ] || ! kill -0 "$rpid" 2>/dev/null; then
        rm -rf "$reclaim_dir" 2>/dev/null || true
        attempts=0
        continue
      fi
      return 1
    fi
    sleep 0.2
  done

  printf '%s\n' "$$" > "$reclaim_dir/pid" 2>/dev/null || true
  if [ -e "$LAB_LOCK" ]; then
    if [ ! -d "$LAB_LOCK" ]; then
      echo "==> Reclaiming stale sandbox lock $LAB_LOCK (non-directory)"
      rm -f "$LAB_LOCK" 2>/dev/null || true
    elif [ ! -e "$LAB_LOCK/pid" ]; then
      # Clean up dead legacy temporary pid.<pid> files while preserving any live legacy publisher.
      local entry legacy_pid
      for entry in "$LAB_LOCK"/pid.*; do
        [ -e "$entry" ] || continue
        legacy_pid=$(tr -dc '0-9' < "$entry" 2>/dev/null || true)
        if [ -z "$legacy_pid" ]; then
          legacy_pid=${entry##*.}
          legacy_pid=$(printf '%s' "$legacy_pid" | tr -dc '0-9')
        fi
        if [ -n "$legacy_pid" ] && kill -0 "$legacy_pid" 2>/dev/null; then
          rm -rf "$reclaim_dir" 2>/dev/null || true
          return 1
        fi
        rm -f "$entry" 2>/dev/null || true
      done
      # Atomic rmdir fails with ENOTEMPTY if a concurrent owner links $LAB_LOCK/pid first.
      if rmdir "$LAB_LOCK" 2>/dev/null; then
        echo "==> Reclaiming stale sandbox lock $LAB_LOCK (dead PID unknown)"
      else
        rm -rf "$reclaim_dir" 2>/dev/null || true
        return 1
      fi
    else
      local owner_pid
      owner_pid=$(lab_lock_owner_pid)
      if [ -z "$owner_pid" ] || ! kill -0 "$owner_pid" 2>/dev/null; then
        echo "==> Reclaiming stale sandbox lock $LAB_LOCK (dead PID ${owner_pid:-unknown})"
        rm -rf "$LAB_LOCK"
      fi
    fi
  fi
  rm -rf "$reclaim_dir" 2>/dev/null || true
  return 0
}

try_acquire_lab_lock() {
  mkdir -p "$(dirname "$LAB_LOCK")"
  local missing_checks=0
  local reclaim_failures=0
  while true; do
    if mkdir "$LAB_LOCK" 2>/dev/null; then
      # Stage PID outside $LAB_LOCK and publish via atomic hard link so:
      # 1. $LAB_LOCK stays empty until published (enabling atomic rmdir on stale reclaim),
      # 2. ln never overwrites an existing $LAB_LOCK/pid (EEXIST) and fails if reclaimed (ENOENT).
      local tmp_pid="${LAB_LOCK}.pid.$$"
      if ! printf '%s\n' "$$" > "$tmp_pid" 2>/dev/null; then
        rm -f "$tmp_pid" 2>/dev/null || true
        rmdir "$LAB_LOCK" 2>/dev/null || true
        return 1
      fi
      if ! ln "$tmp_pid" "$LAB_LOCK/pid" 2>/dev/null; then
        rm -f "$tmp_pid" 2>/dev/null || true
        return 1
      fi
      rm -f "$tmp_pid" 2>/dev/null || true
      if [ "$(lab_lock_owner_pid)" != "$$" ]; then
        return 1
      fi
      LAB_LOCK_HELD=1
      return 0
    fi
    local owner_pid
    owner_pid=$(lab_lock_owner_pid)
    if [ -z "$owner_pid" ]; then
      missing_checks=$((missing_checks + 1))
      if [ "$missing_checks" -lt 5 ]; then
        sleep 0.2
        continue
      fi
      if _reclaim_stale_lab_lock; then
        reclaim_failures=0
      else
        reclaim_failures=$((reclaim_failures + 1))
        if [ "$reclaim_failures" -ge 2 ]; then
          return 1
        fi
      fi
      missing_checks=0
      continue
    fi
    if ! kill -0 "$owner_pid" 2>/dev/null; then
      if _reclaim_stale_lab_lock; then
        reclaim_failures=0
      else
        reclaim_failures=$((reclaim_failures + 1))
        if [ "$reclaim_failures" -ge 2 ]; then
          return 1
        fi
      fi
      missing_checks=0
      continue
    fi
    return 1
  done
}

acquire_lab_lock() {
  local last_owner="" owner_pid=""
  while ! try_acquire_lab_lock; do
    owner_pid=$(lab_lock_owner_pid)
    if [ -n "$owner_pid" ] && [ "$owner_pid" != "$last_owner" ]; then
      echo "==> Waiting for sandbox lock $LAB_LOCK (held by PID $owner_pid)..."
      last_owner="$owner_pid"
    fi
    sleep 1
  done
}

release_lab_lock() {
  rm -f "${LAB_LOCK}.pid.$$" 2>/dev/null || true
  if [ "${LAB_LOCK_HELD:-0}" -eq 1 ] && [ -f "$LAB_LOCK/pid" ]; then
    local cur_pid
    cur_pid=$(lab_lock_owner_pid)
    if [ "$cur_pid" = "$$" ]; then
      rm -rf "$LAB_LOCK"
    fi
  fi
  LAB_LOCK_HELD=0
}

run_with_caffeinate() {
  if [ "$(uname -s)" = "Darwin" ] && [ -x /usr/bin/caffeinate ]; then
    /usr/bin/caffeinate -di "$@"
  else
    "$@"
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
