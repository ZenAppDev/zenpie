#!/bin/sh
# System launcher wrapper for ZenPie Linux packages (.deb / .rpm).
# Seeds binaries from /usr/lib/zenpie into ${ZENPIE_HOME:-$HOME/.zenpie}/bin
# so both zenpie-gui and zenpie run from a user-writable directory and support
# in-app OTA updates without root privileges.
set -eu

SYS_DIR="/usr/lib/zenpie"
TARGET_BIN="@TARGET_BIN@"
PKG_VER=""
if [ -r "$SYS_DIR/VERSION" ]; then
    IFS= read -r PKG_VER < "$SYS_DIR/VERSION" || true
fi

semver_gt() {
    a="$1"
    b="$2"
    a_core="${a%%-*}"
    b_core="${b%%-*}"
    a_pre=""
    b_pre=""
    case "$a" in *-*) a_pre="${a#*-}" ;; esac
    case "$b" in *-*) b_pre="${b#*-}" ;; esac

    a1="" a2="" a3=""
    b1="" b2="" b3=""
    IFS='.' read -r a1 a2 a3 <<EOF
$a_core
EOF
    IFS='.' read -r b1 b2 b3 <<EOF
$b_core
EOF
    if [ -z "$a1" ] || [ -z "$a2" ] || [ -z "$a3" ] || [ -z "$b1" ] || [ -z "$b2" ] || [ -z "$b3" ]; then
        return 1
    fi
    case "${a1}${a2}${a3}${b1}${b2}${b3}" in
        *[!0-9]*) return 1 ;;
    esac

    if [ "$a1" -ne "$b1" ]; then
        if [ "$a1" -gt "$b1" ]; then return 0; else return 1; fi
    fi
    if [ "$a2" -ne "$b2" ]; then
        if [ "$a2" -gt "$b2" ]; then return 0; else return 1; fi
    fi
    if [ "$a3" -ne "$b3" ]; then
        if [ "$a3" -gt "$b3" ]; then return 0; else return 1; fi
    fi

    if [ -z "$a_pre" ] && [ -z "$b_pre" ]; then
        return 1
    elif [ -z "$a_pre" ]; then
        return 0
    elif [ -z "$b_pre" ]; then
        return 1
    fi

    case "$a_pre:$b_pre" in
        rc.*:rc.*)
            a_rc="${a_pre#rc.}"
            b_rc="${b_pre#rc.}"
            case "${a_rc}${b_rc}" in
                ""|*[!0-9]*) ;;
                *)
                    if [ "$a_rc" -gt "$b_rc" ]; then return 0; else return 1; fi
                    ;;
            esac
            ;;
    esac
    if [ "$a_pre" != "$b_pre" ] && [ "$(printf '%s\n%s\n' "$a_pre" "$b_pre" | LC_ALL=C sort | tail -n 1)" = "$a_pre" ]; then
        return 0
    fi
    return 1
}

seed_one() {
    name="$1"
    src="$SYS_DIR/$name"
    dst="$BIN_DIR/$name"
    stamp="$BIN_DIR/.${name}.pkg-version"
    [ -x "$src" ] || return 0

    if [ -n "$PKG_VER" ] && [ -x "$dst" ] && [ -r "$stamp" ]; then
        recorded=""
        IFS= read -r recorded < "$stamp" || true
        if [ "$recorded" = "$PKG_VER" ]; then
            return 0
        fi
    fi

    need_copy=0
    if [ ! -x "$dst" ]; then
        need_copy=1
    elif [ -n "$PKG_VER" ]; then
        cur_out=""
        cur_line=""
        cur_ver=""
        if cur_out="$("$dst" --version 2>/dev/null)"; then
            IFS= read -r cur_line <<EOF
$cur_out
EOF
            cur_ver="${cur_line##* }"
        fi
        if [ -z "$cur_ver" ] || semver_gt "$PKG_VER" "$cur_ver"; then
            need_copy=1
        fi
    fi

    if [ "$need_copy" -eq 1 ]; then
        tmp="$BIN_DIR/.${name}.seed.$$"
        if cp "$src" "$tmp" 2>/dev/null && chmod 0755 "$tmp" 2>/dev/null && mv -f "$tmp" "$dst" 2>/dev/null; then
            :
        else
            rm -f "$tmp" 2>/dev/null || true
            return 1
        fi
    fi

    if [ -n "$PKG_VER" ]; then
        tmp_stamp="$BIN_DIR/.${name}.pkg-version.$$"
        if printf '%s\n' "$PKG_VER" > "$tmp_stamp" 2>/dev/null && mv -f "$tmp_stamp" "$stamp" 2>/dev/null; then
            :
        else
            rm -f "$tmp_stamp" 2>/dev/null || true
        fi
    fi
    return 0
}

BIN_DIR=""
if [ -n "${ZENPIE_HOME:-}" ]; then
    BIN_DIR="${ZENPIE_HOME}/bin"
elif [ -n "${HOME:-}" ]; then
    BIN_DIR="${HOME}/.zenpie/bin"
fi

if [ -n "$BIN_DIR" ] && mkdir -p "$BIN_DIR" 2>/dev/null; then
    if [ "$TARGET_BIN" = "zenpie-gui" ]; then
        seed_one "zenpie" || true
    fi
    if seed_one "$TARGET_BIN" && [ -x "$BIN_DIR/$TARGET_BIN" ]; then
        exec "$BIN_DIR/$TARGET_BIN" "$@"
    fi
fi

exec "$SYS_DIR/$TARGET_BIN" "$@"
