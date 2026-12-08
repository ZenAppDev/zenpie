#!/usr/bin/env bash
# 桌面端窗口冒烟（E2E-DESKTOP-001 图形轨道）：逐页拉起真实窗口、截图、校验干净退出。
# 用法：desktop-smoke.sh <zenpie-desktop 可执行文件> <截图输出目录> <平台名>
# macOS 用 screencapture，Linux 需在 Xvfb 下运行并提供 ImageMagick 的 import。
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
for spec in "overview" "capability:mcp-hub" "agents --drawer" "settings"; do
  read -r page extra <<<"$spec"
  name="${PLATFORM}-${page//:/-}"
  # shellcheck disable=SC2086
  "$BIN" --demo --page "$page" $extra --size 1240x800 --exit-after-ms 12000 >"$OUT/$name.log" 2>&1 &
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
