#!/bin/sh
# Check an installed El-Terminal package: its files are in place, and the app
# opens a window and runs a command in a shell. Needs Xvfb. CI runs it in a
# clean container after installing each package, so a missing dependency shows.
set -u

fail() {
    echo "FAIL: $*"
    [ -f "${WORK:-}/log" ] && grep -v 'EGL\|MESA\|Vulkan' "$WORK/log" | tail -30
    exit 1
}

for file in /usr/share/applications/el-terminal.desktop \
    /usr/share/icons/hicolor/512x512/apps/el-terminal.png \
    /usr/share/pixmaps/el-terminal.png \
    /usr/share/el-terminal/themes/glass-dark.json; do
    [ -s "$file" ] || fail "missing $file"
done
[ -s /usr/share/licenses/el-terminal/LICENSE ] || [ -s /usr/share/doc/el-terminal/copyright ] ||
    fail "no license text"
[ -x /usr/bin/el-terminal ] || fail "el-terminal is not in /usr/bin"
! ldd /usr/bin/el-terminal | grep 'not found' || fail "missing libraries"
echo "ok: files are in place"

WORK=$(mktemp -d)
XVFB=
trap 'kill $XVFB 2>/dev/null; rm -rf "${WORK:?}"' EXIT
export HOME="$WORK" XDG_CONFIG_HOME="$WORK/config" XDG_STATE_HOME="$WORK/state" \
    XDG_CACHE_HOME="$WORK/cache" SHELL=/bin/sh DISPLAY=:98 GDK_BACKEND=x11 \
    DBUS_SESSION_BUS_ADDRESS=disabled: GSETTINGS_BACKEND=memory GTK_A11Y=none
Xvfb :98 -screen 0 1000x700x24 >/dev/null 2>&1 &
XVFB=$!
sleep 1

# The window closes by itself when the command ends.
timeout 30 /usr/bin/el-terminal -e "echo opened > $WORK/opened" >"$WORK/log" 2>&1
status=$?
[ -s "$WORK/opened" ] || fail "the app didn't run a command (exit $status)"
[ "$status" -eq 0 ] || fail "the app exited with $status"
if grep -E 'panicked|no themes found' "$WORK/log"; then fail "errors in the log"; fi
echo "ok: the app opens and runs a command"
