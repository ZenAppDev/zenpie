#!/bin/bash
# Unified developer workflow entrypoint for ZenPie.
# Usage: ./scripts/dev.sh <setup|doctor|build|build-gateway|build-gui|test|check|check-ui|gallery|scene|board|clean>
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
LAB=${ZENPIE_LAB:-/tmp/zenpie-lab}
KEEP=${ZENPIE_LAB_PLUGINS:-$HOME/.cache/zenpie-lab/plugins}
TARGET_WARN_KB=12582912 # 12 GiB

cmd=${1:-help}
shift || true

cargo_bin_dir() {
  printf '%s' "${CARGO_HOME:-$HOME/.cargo}/bin"
}

add_cargo_bin_to_path() {
  local bindir
  bindir=$(cargo_bin_dir)
  case ":$PATH:" in
    *":$bindir:"*) ;;
    *) export PATH="$bindir:$PATH" ;;
  esac
}

cargo_config_path() {
  printf '%s' "${CARGO_HOME:-$HOME/.cargo}/config.toml"
}

sccache_cache_dir() {
  if [ -n "${SCCACHE_DIR:-}" ]; then
    printf '%s' "$SCCACHE_DIR"
  elif [ -n "${LOCALAPPDATA:-}" ] && command -v cygpath >/dev/null 2>&1; then
    cygpath -m "$LOCALAPPDATA/Mozilla/sccache/cache"
  elif [ "$(uname -s)" = "Darwin" ]; then
    printf '%s' "$HOME/Library/Caches/Mozilla.sccache"
  else
    printf '%s' "${XDG_CACHE_HOME:-$HOME/.cache}/sccache"
  fi
}

ensure_tools() {
  add_cargo_bin_to_path
  if ! command -v sccache >/dev/null 2>&1; then
    echo "==> Installing sccache via cargo install sccache..."
    cargo install sccache
  fi
  if ! command -v cargo-nextest >/dev/null 2>&1; then
    echo "==> Installing cargo-nextest via cargo install cargo-nextest..."
    cargo install cargo-nextest
  fi
  add_cargo_bin_to_path
  echo "sccache: $(sccache --version)"
  echo "nextest: $(cargo nextest --version)"
}

use_sccache() {
  add_cargo_bin_to_path
  if command -v sccache >/dev/null 2>&1; then
    export CARGO_INCREMENTAL=${CARGO_INCREMENTAL:-0}
    export RUSTC_WRAPPER
    RUSTC_WRAPPER=$(command -v sccache)
  fi
}

ensure_ui_deps() {
  if [ ! -d "$ROOT/apps/desktop-ui/node_modules" ]; then
    echo "==> apps/desktop-ui/node_modules missing; running npm ci..."
    (cd "$ROOT/apps/desktop-ui" && npm ci)
  fi
}

cmd_build_ui() {
  ensure_ui_deps
  (cd "$ROOT/apps/desktop-ui" && npm run build)
}

cmd_build_gateway() {
  cd "$ROOT"
  use_sccache
  cargo build --locked -p zenpie-gateway --bin zenpie
}

cmd_build_gui() {
  cd "$ROOT"
  cmd_build_ui
  use_sccache
  cargo build --locked -p zenpie-gateway --bin zenpie -p zenpie-gui --bin zenpie-gui
}

cmd_test() {
  cd "$ROOT"
  use_sccache
  add_cargo_bin_to_path
  if command -v cargo-nextest >/dev/null 2>&1; then
    cargo nextest run --workspace --locked --no-fail-fast --status-level fail --final-status-level pass
  else
    cargo test --workspace --locked
  fi
}

kb_to_human() {
  awk -v kb="$1" 'BEGIN {
    if (kb >= 1048576) printf "%.1f GB", kb / 1048576;
    else if (kb >= 1024) printf "%.1f MB", kb / 1024;
    else printf "%d KB", kb;
  }'
}

cmd_doctor() {
  cd "$ROOT"
  echo "== ZenPie Doctor =="
  echo "rustc:   $(rustc --version)"
  if command -v node >/dev/null 2>&1 && command -v npm >/dev/null 2>&1; then
    echo "node:    $(node --version) / npm $(npm --version)"
  else
    echo "WARN:    missing node or npm (required for apps/desktop-ui)"
  fi
  if [ -d "$ROOT/apps/desktop-ui/node_modules" ]; then
    echo "ui deps: ok ($ROOT/apps/desktop-ui/node_modules)"
  else
    echo "WARN:    missing apps/desktop-ui/node_modules (run 'npm ci' in apps/desktop-ui)"
  fi
  add_cargo_bin_to_path
  if command -v cargo-nextest >/dev/null 2>&1; then
    echo "nextest: $(cargo nextest --version | head -1)"
  else
    echo "nextest: MISSING (will fall back to cargo test; run './scripts/dev.sh setup')"
  fi
  if command -v sccache >/dev/null 2>&1; then
    echo "sccache: $(sccache --version) (cache dir: $(sccache_cache_dir))"
  else
    echo "sccache: MISSING (run './scripts/dev.sh setup')"
  fi
  if pgrep -f 'serve --inference-addr 127.0.0.1:4625' >/dev/null 2>&1; then
    echo "WARN:    stranded isolated zenpie serve on 127.0.0.1:4625"
  else
    echo "sandbox: clean (no stranded 4625 process)"
  fi
  if [ -d "$KEEP" ]; then
    echo "plugins: ok ($KEEP)"
  else
    echo "WARN:    missing plugin cache ($KEEP)"
  fi
  if [ -d "$ROOT/target" ]; then
    tkb=$(du -sk "$ROOT/target" | cut -f1)
    printf "target:  %s" "$(kb_to_human "$tkb")"
    if [ "$tkb" -gt "$TARGET_WARN_KB" ]; then
      printf " (WARN > 12 GB, run './scripts/dev.sh clean --all' after milestone)"
    fi
    printf "\n"
  else
    echo "target:  0 KB"
  fi
  if [ -d "$LAB" ]; then
    lkb=$(du -sk "$LAB" | cut -f1)
    echo "lab tmp: $(kb_to_human "$lkb") ($LAB)"
  else
    echo "lab tmp: 0 KB"
  fi
}

cmd_check_docs() {
  if command -v docstrata >/dev/null 2>&1; then
    docstrata check --no-write
  fi
}

cmd_check_ui() {
  use_sccache
  ensure_ui_deps
  local py
  py=$(command -v python3 2>/dev/null || command -v python)
  "$py" "$ROOT/scripts/check-words.py"
  "$py" "$ROOT/scripts/check-i18n.py"
  "$py" - "$ROOT" <<'PY'
import pathlib, re, sys

root = pathlib.Path(sys.argv[1])
pat = re.compile(
    r'(?<![\w-])(?:text-\[(?:length:)?|\[font-size:)((?:\d+(?:\.\d+)?|\.\d+))(px|rem|pt)\]',
    re.IGNORECASE,
)
comment = re.compile(r'^\s*(//|/\*|\*|\{/\*)')
bad = []
for path in sorted((root / 'apps/desktop-ui/src').rglob('*')):
    # Exempt vendored PanelUI component primitives (aligned with scripts/check-words.py).
    if path.suffix not in ('.ts', '.tsx', '.css') or 'panelui' in path.parts:
        continue
    for lineno, line in enumerate(path.read_text(encoding='utf-8').splitlines(), 1):
        if comment.match(line):
            continue
        for match in pat.finditer(line):
            value, unit = float(match.group(1)), match.group(2).lower()
            if (
                (unit == 'px' and value < 12.0)
                or (unit == 'rem' and value < 0.75)
                or (unit == 'pt' and value < 9.0)
            ):
                bad.append(f'{path.relative_to(root)}:{lineno}: {match.group(0)} (< 12px floor)')
if bad:
    print('\n'.join(bad))
    sys.exit(1)
print('font-size ok')
PY
  (cd "$ROOT/apps/desktop-ui" && npm run lint && npm test && npm run build >/dev/null)
}

cmd_check_isolation() {
  local gw_tree gui_tree gui_x_features forbidden
  gw_tree=$(cargo tree --locked -p zenpie-gateway --prefix none)
  for forbidden in \
    tauri wry tao tauri-build \
    cpui cpui-desktop cpui-icons objc2-app-kit \
    zenpie-gui zenpie-gui-model zenpie-client \
    deser deser-json h2 reqwest tokio-tungstenite \
    openssl-sys ring aws-lc-sys aws-lc-fips-sys libsqlite3-sys zstd-sys; do
    if grep -qE "^${forbidden} v" <<< "$gw_tree"; then
      echo "ERROR: zenpie-gateway must not depend on ${forbidden}" >&2
      exit 1
    fi
  done
  gui_tree=$(cargo tree --locked -p zenpie-gui --prefix none)
  for forbidden in \
    zenpie-gateway zenpie-core zenpie-host zenpie-agent \
    wasmi axum deser deser-json hyper hyper-util h2 reqwest tokio-tungstenite; do
    if grep -qE "^${forbidden} v" <<< "$gui_tree"; then
      echo "ERROR: zenpie-gui must not depend on ${forbidden}" >&2
      exit 1
    fi
  done
  gui_x_features=$(cargo tree --locked -p zenpie-gui -e features -i zenpie-x)
  if grep -q 'zenpie-x feature "gateway"' <<< "$gui_x_features"; then
    echo "ERROR: zenpie-gui must not enable zenpie-x/gateway feature" >&2
    exit 1
  fi
}

cmd_check() {
  cd "$ROOT"
  use_sccache
  cmd_check_docs
  cmd_check_ui
  cmd_check_isolation
  cargo clippy -q --workspace --all-targets --locked -- -D warnings
  if command -v cargo-nextest >/dev/null 2>&1; then
    cargo nextest run --workspace --locked --no-fail-fast --status-level fail --final-status-level pass
  else
    cargo test -q --workspace --locked
  fi
}

cmd_gallery() {
  cd "$ROOT"
  use_sccache
  if [ ! -d "$KEEP" ]; then
    echo "missing saved plugins in $KEEP"
    exit 1
  fi
  (cd "$ROOT/apps/desktop-ui" && npm run build >/dev/null)
  cargo build -q --locked -p zenpie-gateway --bin zenpie -p zenpie-gui --bin zenpie-gui
  cargo build -q --locked -p zenpie-verify --example seed

  UP_PID=""
  SRV_PID=""
  cleanup_gallery() {
    [ -n "${SRV_PID:-}" ] && kill "$SRV_PID" 2>/dev/null || true
    [ -n "${UP_PID:-}" ] && kill "$UP_PID" 2>/dev/null || true
    wait "${SRV_PID:-}" "${UP_PID:-}" 2>/dev/null || true
    rm -rf "$LAB/home" "$LAB/old" "$LAB/bin" "$LAB/tmp"
  }
  trap cleanup_gallery EXIT

  rm -rf "$LAB/home" "$LAB/old" "$LAB/bin" "$LAB/tmp"
  mkdir -p "$LAB/bin" "$LAB/tmp" "$LAB/out/gallery" "$LAB/home/.zenpie/data/plugins" "$LAB/home/.claude"
  cp -R "$KEEP/." "$LAB/home/.zenpie/data/plugins/"
  cp "$ROOT/tests/scenes/settings.before.json" "$LAB/home/.claude/settings.json"
  for agent in claude codex pi; do
    printf '#!/bin/sh\necho "2.1.0 (test stand-in)"\n' > "$LAB/bin/$agent"
    chmod +x "$LAB/bin/$agent"
  done
  cp -c "$ROOT/target/debug/zenpie-gui" "$LAB/bin/ui" 2>/dev/null || cp "$ROOT/target/debug/zenpie-gui" "$LAB/bin/ui"
  cp -c "${SERVICE:-$ROOT/target/debug/zenpie}" "$LAB/bin/zenpie" 2>/dev/null || cp "${SERVICE:-$ROOT/target/debug/zenpie}" "$LAB/bin/zenpie"
  cp -c "$ROOT/target/debug/examples/seed" "$LAB/bin/seed" 2>/dev/null || cp "$ROOT/target/debug/examples/seed" "$LAB/bin/seed"

  export LAB
  export BOX=box
  export ZENPIE_GATEWAY_BIN="$LAB/bin/zenpie"

  "$ROOT/tests/scenes/in-box.sh" /usr/bin/python3 -I "$ROOT/tests/scenes/upstream.py" > "$LAB/upstream.log" 2>&1 &
  UP_PID=$!
  "$ROOT/tests/scenes/in-box.sh" "$LAB/bin/zenpie" serve --inference-addr 127.0.0.1:4625 --admin-addr 127.0.0.1:4626 > "$LAB/serve.log" 2>&1 &
  SRV_PID=$!

  for _ in $(seq 100); do
    grep -q '"event":"ready"' "$LAB/serve.log" && break
    sleep 0.1
  done
  grep -q '"event":"ready"' "$LAB/serve.log" || { echo "service did not start"; tail -5 "$LAB/serve.log"; exit 1; }

  SEED=all "$ROOT/tests/scenes/in-box.sh" "$LAB/bin/seed" > "$LAB/seed.log" 2>&1
  [ "$(tail -1 "$LAB/seed.log")" = ready ] || { echo "seed failed"; tail -5 "$LAB/seed.log"; exit 1; }

  ZENPIE_SERVE_PID="$SRV_PID" python3 "$ROOT/tests/scenes/gallery.py" "$LAB/bin/ui" "$LAB/out/gallery"
  echo "board: $LAB/out/index.html#gallery"
}

cmd_scene() {
  local name=${1:?usage: ./scripts/dev.sh scene <first|model|vendor|install|offline|ext|link|ops>}
  exec "$ROOT/tests/scenes/run.sh" "$name"
}

cmd_board() {
  python3 "$ROOT/tests/scenes/page.py" "$LAB/out"
  echo "board: $LAB/out/index.html"
}

cmd_clean() {
  local all=0 cache=0
  while [ $# -gt 0 ]; do
    case "$1" in
      --all) all=1 ;;
      --cache|--sccache) cache=1 ;;
      *) ;;
    esac
    shift
  done
  if [ -d "$LAB" ]; then
    rm -rf "$LAB"
    echo "cleaned $LAB"
  fi
  if [ "$all" -eq 1 ]; then
    (cd "$ROOT" && cargo clean)
    echo "cleaned $ROOT/target"
  elif [ -d "$ROOT/target" ]; then
    tkb=$(du -sk "$ROOT/target" | cut -f1)
    if [ "$tkb" -gt "$TARGET_WARN_KB" ]; then
      echo "target/ is $(kb_to_human "$tkb") (> 12 GB); running cargo clean..."
      (cd "$ROOT" && cargo clean)
    else
      echo "kept warm target/ ($(kb_to_human "$tkb"), <= 12 GB; pass --all to wipe)"
    fi
  fi
  if [ "$cache" -eq 1 ]; then
    clean_sccache_cache
  fi
}

clean_sccache_cache() {
  add_cargo_bin_to_path
  local dir
  dir=$(sccache_cache_dir)
  if command -v sccache >/dev/null 2>&1; then
    sccache --stop-server >/dev/null 2>&1 || true
  fi
  sleep 1
  if [ -d "$dir" ]; then
    rm -rf "$dir"
    echo "cleaned sccache cache ($dir)"
  else
    echo "sccache cache already empty ($dir)"
  fi
}

case "$cmd" in
  setup) ensure_tools ;;
  doctor) cmd_doctor ;;
  build) cmd_build_gui ;;
  build-gateway) cmd_build_gateway ;;
  build-gui) cmd_build_gui ;;
  test) cmd_test ;;
  check) cmd_check ;;
  check-ui) cmd_check_ui ;;
  gallery) cmd_gallery "$@" ;;
  scene) cmd_scene "$@" ;;
  board) cmd_board ;;
  clean) cmd_clean "$@" ;;
  *)
    echo "usage: ./scripts/dev.sh <setup|doctor|build|build-gateway|build-gui|test|check|check-ui|gallery|scene <name>|board|clean [--all] [--cache]>"
    exit 2
    ;;
esac
