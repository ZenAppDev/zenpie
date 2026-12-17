#!/usr/bin/env bash
set -euo pipefail
BIN=$1
OUT=$2
PLATFORM=$3
mkdir -p "$OUT"

shot() {
  local file=$1
  case "$PLATFORM" in
    macos) screencapture -x "$file" ;;
    linux) import -window root "$file" ;;
    *) echo "未知平台 $PLATFORM" >&2; return 1 ;;
  esac
}

status=0
for spec in "overview" "mcp" "agents --drawer" "settings"; do
  read -r page extra <<<"$spec"
  name="${PLATFORM}-${page//:/-}"
  "$BIN" --gui --demo --page "$page" $extra --size 1240x800 --exit-after-ms 12000 >"$OUT/$name.log" 2>&1 &
  pid=$!
  sleep 8
  if ! kill -0 "$pid" 2>/dev/null; then
    echo "::error::${page} 窗口提前退出"; cat "$OUT/$name.log"; status=1; continue
  fi
  shot "$OUT/$name.png"
  if wait "$pid"; then
    echo "${page}：截图完成，进程干净退出"
  else
    echo "::error::${page} 非零退出"; cat "$OUT/$name.log"; status=1
  fi
done
exit $status
