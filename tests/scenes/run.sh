#!/bin/bash
# Play one scenario against the real program in a throwaway home, and record it.
#   tests/scenes/run.sh first|model|vendor|install|offline|ext|link|ops
# SERVICE=<binary> plays it against another build of the service.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
export LAB=${ZENPIE_LAB:-/tmp/zenpie-lab}
LAB=${LAB%/}
KEEP=${ZENPIE_LAB_PLUGINS:-$HOME/.cache/zenpie-lab/plugins}
# shellcheck source=tests/scenes/lab-lock.sh
. "$HERE/lab-lock.sh"
name=${1:?usage: run.sh first|model|vendor|install|offline|ext|link|ops}
plugins=$KEEP before=$HERE/settings.before.json seed= box=box
case $name in
  first) plugins= before=$HERE/settings.relay.json title="首次使用" side="~/.claude/settings.json" ;;
  model) seed=all title="切换模型" side="~/.claude/settings.json" ;;
  vendor) seed=plugins title="添加供应商" side="已保存的供应商" ;;
  install) plugins= title="首次安装供应商" side="已安装的插件" ;;
  link) seed=all title="从链接添加技能" side="磁盘上的内容" ;;
  ext) seed=ext before=$HERE/settings.relay.json title="工具" side="磁盘上的内容" ;;
  ops) seed=all title="实时、用量与设置" side="" ;;
  offline) plugins= box=offline title="网络断开" side="" ;;
  *) echo "unknown scenario $name"; exit 2 ;;
esac

if [ -n "$plugins" ] && [ ! -d "$plugins" ]; then
  echo "no saved plugins in $plugins"
  exit 1
fi

cd "$ROOT" || exit 1
if [ ! -d "$ROOT/apps/desktop-ui/node_modules" ]; then
  echo "==> apps/desktop-ui/node_modules missing; running npm ci --prefer-offline --no-audit --no-fund..."
  (cd "$ROOT/apps/desktop-ui" && npm ci --prefer-offline --no-audit --no-fund) || exit 1
fi
(cd "$ROOT/apps/desktop-ui" && npm run build >/dev/null) || exit 1
cargo build -q --locked -p zenpie-gateway --bin zenpie -p zenpie-gui --bin zenpie-gui -p zenpie-verify --example seed || exit 1

UPSTREAM_PID=
SERVE_PID=
cleanup() {
  [ -n "$SERVE_PID" ] && kill "$SERVE_PID" 2>/dev/null || true
  [ -n "$UPSTREAM_PID" ] && kill "$UPSTREAM_PID" 2>/dev/null || true
  wait "$SERVE_PID" "$UPSTREAM_PID" 2>/dev/null || true
  if [ "${LAB_LOCK_HELD:-0}" -eq 1 ]; then
    # Remove disposable runtime state while keeping $LAB/out/ proof artifacts intact.
    rm -rf "$LAB/home" "$LAB/old" "$LAB/bin" "$LAB/tmp"
  fi
  release_lab_lock
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

acquire_lab_lock

rm -rf "$LAB/home" "$LAB/old" "$LAB/bin" "$LAB/tmp"
mkdir -p "$LAB/bin" "$LAB/tmp" "$LAB/out/$name" "$LAB/home/.zenpie/data/plugins" "$LAB/home/.claude"
[ -n "$plugins" ] && cp -R "$plugins/." "$LAB/home/.zenpie/data/plugins/"
if [ "$seed" = ext ]; then
  [ -d "$KEEP/../skills-hub" ] || { echo "no saved skills-hub: play the link scenario first"; exit 1; }
  cp -R "$KEEP/../skills-hub" "$LAB/home/.zenpie/data/plugins/"
  mkdir -p "$LAB/home/.agents/skills/word-check"
  printf -- '---\nname: word-check\ndescription: 检查中文文档里的错别字。\n---\n\n# 查错别字\n' > "$LAB/home/.agents/skills/word-check/SKILL.md"
fi
cp "$before" "$LAB/home/.claude/settings.json"
for agent in claude codex pi; do
  printf '#!/bin/sh\necho "2.1.0 (test stand-in)"\n' > "$LAB/bin/$agent"
  chmod +x "$LAB/bin/$agent"
done

clone_bin() {
  cp -c "$1" "$2" 2>/dev/null || cp "$1" "$2"
}
clone_bin target/debug/zenpie-gui "$LAB/bin/ui"
clone_bin "${SERVICE:-target/debug/zenpie}" "$LAB/bin/zenpie"
clone_bin target/debug/examples/seed "$LAB/bin/seed"

cd "$LAB" || exit 1
export BOX=$box
export ZENPIE_GATEWAY_BIN="$LAB/bin/zenpie"
"$HERE/in-box.sh" /usr/bin/python3 -I "$HERE/upstream.py" > upstream.log 2>&1 9>&- &
UPSTREAM_PID=$!
"$HERE/in-box.sh" "$LAB/bin/zenpie" serve --inference-addr 127.0.0.1:4625 --admin-addr 127.0.0.1:4626 > serve.log 2>&1 9>&- &
SERVE_PID=$!

for _ in $(seq 100); do
  grep -q '"event":"ready"' serve.log && break
  sleep 0.1
done
grep -q '"event":"ready"' serve.log || { echo "service did not start"; tail -5 serve.log; exit 1; }
if [ -n "$seed" ]; then
  SEED=$seed "$HERE/in-box.sh" "$LAB/bin/seed" > seed.log 2>&1 9>&-
  [ "$(tail -1 seed.log)" = ready ] || { echo "seed failed"; tail -5 seed.log; exit 1; }
fi

run_with_caffeinate python3 "$HERE/scene_$name.py" "$LAB/bin/ui" "$LAB/out/$name" 2>&1 | tee result.log | tail -30
[ -f "out/$name/path.json" ] && python3 "$HERE/page.py" "$LAB/out" "$name" "$title" "$side" && echo "board: $LAB/out/index.html#$name"
grep -q '^PASS' result.log && ! grep -q '^FAIL\|Traceback' result.log
