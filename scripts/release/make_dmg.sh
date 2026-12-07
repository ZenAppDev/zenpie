#!/usr/bin/env bash
# make_dmg.sh <version> <bin-dir> <out-dir> 或 --self-test
set -euo pipefail
scripts=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/zenpie-dmg.XXXXXXXX")
mountpoint="$work/volume"
mkdir "$mountpoint"
cleanup() {
  # 空挂载点可 rmdir；若 detach 失败，保留整个临时目录供诊断。
  if mount | grep -Fq " on $mountpoint ("; then
    hdiutil detach "$mountpoint" || return 1
  fi
  rmdir "$mountpoint" && rm -rf "$work"
}
trap cleanup EXIT

self_test=false
if [[ ${1:-} == --self-test ]]; then
  self_test=true
  version=0.1.0
  bins="$work/test binaries"
  out="$work/output"
  mkdir "$bins"
  cp /usr/bin/true "$bins/zenpie-desktop"
  cp /usr/bin/true "$bins/zenpied"
else
  version=${1:?version required}
  bins=${2:?binary directory required}
  out=${3:?output directory required}
fi
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
mkdir -p "$out"
out=$(cd "$out" && pwd)
name="zenpie-desktop-v${version}-aarch64-apple-darwin.dmg"
app="$work/ZenPie.app"
icons="$work/ZenPie.iconset"
mkdir -p "$icons" "$app/Contents/Resources" "$app/Contents/MacOS"
for bin in zenpied zenpie-desktop; do install -m 755 "$bins/$bin" "$app/Contents/MacOS/$bin"; done
python3 "$scripts/package.py" --icon-png "$work/icon.png"
for size in 16 32 128 256 512; do
  sips -s format png -z "$size" "$size" "$work/icon.png" --out "$icons/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -s format png -z "$double" "$double" "$work/icon.png" --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/icon.icns"
python3 - "$app/Contents/Info.plist" "$version" <<'PY'
import plistlib
import sys
with open(sys.argv[1], 'wb') as f:
    plistlib.dump(dict(CFBundleName='ZenPie', CFBundleIdentifier='com.zenappdev.zenpie',
                       CFBundleExecutable='zenpie-desktop', CFBundlePackageType='APPL',
                       CFBundleIconFile='icon.icns', CFBundleVersion=sys.argv[2],
                       CFBundleShortVersionString=sys.argv[2], NSHighResolutionCapable=True,
                       LSMinimumSystemVersion='11.0'), f)
PY
codesign --force --sign - "$app/Contents/MacOS/zenpied"
codesign --force --deep --sign - "$app"
codesign --verify --strict --deep "$app"
kb=$(du -sk "$app" | awk '{print $1}')
hdiutil create -quiet -fs HFS+ -volname ZenPie -size "$((2 * kb / 1024 + 129))m" "$work/rw.dmg"
hdiutil attach -quiet -nobrowse -mountpoint "$mountpoint" "$work/rw.dmg"
ditto "$app" "$mountpoint/ZenPie.app"
ln -s /Applications "$mountpoint/Applications"
hdiutil detach -quiet "$mountpoint"
mkdir -p "$mountpoint"
hdiutil convert -quiet "$work/rw.dmg" -format UDZO -imagekey zlib-level=9 -o "$out/$name"
(cd "$out" && shasum -a 256 "$name" > "$name.sha256")
if $self_test; then
  (cd "$out" && shasum -a 256 -c "$name.sha256")
  hdiutil attach -quiet -readonly -nobrowse -mountpoint "$mountpoint" "$out/$name"
  codesign --verify --strict --deep "$mountpoint/ZenPie.app"
  [[ $(readlink "$mountpoint/Applications") == /Applications ]]
  "$mountpoint/ZenPie.app/Contents/MacOS/zenpie-desktop"
  "$mountpoint/ZenPie.app/Contents/MacOS/zenpied"
  hdiutil detach -quiet "$mountpoint"
  mkdir -p "$mountpoint"
fi
