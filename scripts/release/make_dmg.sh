#!/usr/bin/env bash
set -euo pipefail
scripts=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$scripts/../.." && pwd)
brand_icns="$repo/assets/brand/icons/zenpie-graphite-light.icns"
background="$repo/assets/installer/zenpie-dmg-background.png"
work=$(mktemp -d "${TMPDIR:-/tmp}/zenpie-dmg.XXXXXXXX")
work=$(cd "$work" && pwd -P)
mountpoint="$work/volume"
mkdir "$mountpoint"
detach_volume() {
  local mp="$1"
  sync
  for attempt in 1 2 3 4 5; do
    if ! mount | grep -Fq " on $mp ("; then
      return 0
    fi
    if hdiutil detach -quiet "$mp" 2>/dev/null; then
      return 0
    fi
    sleep $((attempt * 2))
  done
  if mount | grep -Fq " on $mp ("; then
    hdiutil detach -force -quiet "$mp"
  fi
}

retry_hdiutil() {
  local attempt
  for attempt in 1 2 3 4 5; do
    if hdiutil "$@"; then
      return 0
    fi
    sleep $((attempt * 2))
  done
  return 1
}

cleanup() {
  detach_volume "$mountpoint" || true
  rmdir "$mountpoint" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

self_test=false
if [[ ${1:-} == --self-test ]]; then
  self_test=true
  version=${2:-0.0.1}
  bins="$work/test binaries"
  out="$work/output"
  mkdir "$bins"
  cp /usr/bin/true "$bins/zenpie"
else
  version=${1:?version required}
  bins=${2:?binary directory required}
  out=${3:?output directory required}
fi
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-rc\.[1-9][0-9]*)?$ ]]
mkdir -p "$out"
out=$(cd "$out" && pwd)
name="zenpie-v${version}-aarch64-apple-darwin.dmg"
app="$work/ZenPie.app"
mkdir -p "$app/Contents/Resources" "$app/Contents/MacOS"
install -m 755 "$bins/zenpie" "$app/Contents/MacOS/zenpie"
install -m 644 "$brand_icns" "$app/Contents/Resources/icon.icns"
python3 - "$app/Contents/Info.plist" "$version" <<'PY'
import plistlib
import re
import sys
ver = sys.argv[2]
m = re.fullmatch(r'(\d+\.\d+\.\d+)-rc\.([1-9]\d*)', ver)
bundle_version = f'{m.group(1)}.{m.group(2)}' if m else ver
with open(sys.argv[1], 'wb') as f:
    plistlib.dump(dict(CFBundleName='ZenPie', CFBundleDisplayName='ZenPie',
                       CFBundleIdentifier='com.zenappdev.zenpie',
                       CFBundleExecutable='zenpie', CFBundlePackageType='APPL',
                       CFBundleIconFile='icon.icns', CFBundleVersion=bundle_version,
                       CFBundleShortVersionString=ver, NSHighResolutionCapable=True,
                       LSMinimumSystemVersion='11.0',
                       LSEnvironment=dict(ZENPIE_GUI='1')), f)
PY
sips -z 512 768 -s format tiff "$background" --out "$work/background-1x.tiff" >/dev/null
sips -s format tiff "$background" --out "$work/background-2x.tiff" >/dev/null
tiffutil -cathidpicheck "$work/background-1x.tiff" "$work/background-2x.tiff" -out "$app/Contents/Resources/installer-background.tiff" >/dev/null
if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]] && ! $self_test; then
  sign_args=(--force --options runtime --timestamp --sign "$APPLE_SIGNING_IDENTITY")
  dmg_sign_args=(--force --timestamp --sign "$APPLE_SIGNING_IDENTITY")
  if [[ -n "${APPLE_KEYCHAIN_PATH:-}" ]]; then
    sign_args+=(--keychain "$APPLE_KEYCHAIN_PATH")
    dmg_sign_args+=(--keychain "$APPLE_KEYCHAIN_PATH")
  fi
  codesign "${sign_args[@]}" "$app"
  codesign --verify --strict --deep --verbose=2 "$app"
else
  codesign --force --deep --sign - "$app"
  codesign --verify --strict --deep "$app"
fi
kb=$(du -sk "$app" | awk '{print $1}')
retry_hdiutil create -quiet -fs HFS+ -volname ZenPie -size "$((2 * kb / 1024 + 129))m" "$work/rw.dmg"
retry_hdiutil attach -quiet -nobrowse -mountpoint "$mountpoint" "$work/rw.dmg"
touch "$mountpoint/.metadata_never_index" || true
mdutil -i off "$mountpoint" >/dev/null 2>&1 || true
ditto "$app" "$mountpoint/ZenPie.app"
ln -s /Applications "$mountpoint/Applications"
python3 "$scripts/configure_dmg.py" "$mountpoint"
detach_volume "$mountpoint"
mkdir -p "$mountpoint"
retry_hdiutil convert -quiet "$work/rw.dmg" -format UDZO -imagekey zlib-level=9 -o "$out/$name"
if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]] && ! $self_test; then
  codesign "${dmg_sign_args[@]}" "$out/$name"
  codesign --verify --verbose=2 "$out/$name"
  if [[ -n "${APPLE_ID:-}" || -n "${APPLE_TEAM_ID:-}" || -n "${APPLE_APP_SPECIFIC_PASSWORD:-}" ]]; then
    python3 "$scripts/macos_sign.py" notarize "$out/$name" --staple
  fi
fi
(cd "$out" && shasum -a 256 "$name" > "$name.sha256")
if $self_test; then
  (cd "$out" && shasum -a 256 -c "$name.sha256")
  retry_hdiutil attach -quiet -readonly -nobrowse -mountpoint "$mountpoint" "$out/$name"
  codesign --verify --strict --deep "$mountpoint/ZenPie.app"
  [[ $(readlink "$mountpoint/Applications") == /Applications ]]
  python3 "$scripts/configure_dmg.py" "$mountpoint" --verify
  python3 - "$mountpoint/ZenPie.app/Contents/Info.plist" "$version" <<'PY'
import plistlib, re, sys
with open(sys.argv[1], 'rb') as f:
    info = plistlib.load(f)
ver = sys.argv[2]
m = re.fullmatch(r'(\d+\.\d+\.\d+)-rc\.([1-9]\d*)', ver)
expected_bundle_ver = f'{m.group(1)}.{m.group(2)}' if m else ver
assert info['CFBundleExecutable'] == 'zenpie', info
assert info['CFBundleShortVersionString'] == ver, info
assert info['CFBundleVersion'] == expected_bundle_ver, info
assert info['LSEnvironment'] == {'ZENPIE_GUI': '1'}, info
PY
  "$mountpoint/ZenPie.app/Contents/MacOS/zenpie"
  detach_volume "$mountpoint"
  mkdir -p "$mountpoint"
fi
