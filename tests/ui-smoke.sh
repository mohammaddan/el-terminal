#!/usr/bin/env bash
# UI smoke test: drives a real El-Terminal window on a virtual X display and
# checks the results through files the shells write, not screenshots.
#
#   tests/ui-smoke.sh [path/to/el-terminal]
#
# Needs Xvfb and xdotool. Everything runs in a throwaway HOME and XDG
# folders with bash as the shell, so your own settings are never touched.
set -u

BIN=$(realpath "${1:-target/debug/el-terminal}")
WORK=$(mktemp -d)
OUT=$WORK/out
LOG=$WORK/app.log
DISPLAY_NUM=${UI_SMOKE_DISPLAY:-:97}
APP_PID=
XVFB_PID=

cleanup() {
    [ -n "$APP_PID" ] && kill "$APP_PID" 2>/dev/null
    [ -n "$XVFB_PID" ] && kill "$XVFB_PID" 2>/dev/null
    rm -rf "${WORK:?}"
}
trap cleanup EXIT

fail() {
    echo "FAIL: $*"
    echo "--- app log ---"
    grep -v 'EGL\|libEGL\|MESA' "$LOG" 2>/dev/null | tail -40
    exit 1
}

pass() { echo "ok: $*"; }

# Wait up to $2 seconds for file $1 to exist and be non-empty.
wait_for() {
    local file=$1 limit=${2:-20} i
    for ((i = 0; i < limit * 10; i++)); do
        [ -s "$file" ] && return 0
        sleep 0.1
    done
    return 1
}

key() {
    xdotool key --clearmodifiers "$@"
    sleep 0.4
}

type_line() {
    xdotool type --delay 15 "$1"
    xdotool key Return
    sleep 0.4
}

mkdir -p "$OUT" "$WORK/home" "$WORK/config/el-terminal" "$WORK/state" "$WORK/cache" \
    "$WORK/a" "$WORK/b"
printf "PS1='smoke\\\\$ '\n" >"$WORK/home/.bashrc"

# A profile with three panes in a grid; each reports its folder.
cat >"$WORK/config/el-terminal/settings.json" <<EOF
{
  "theme": "glass-dark",
  "font_size": 10,
  "font_family": "monospace",
  "llm_endpoint": "",
  "llm_api_key": "",
  "llm_model": "",
  "show_shortcuts": false,
  "restore_session": true,
  "profiles": [
    {
      "name": "Smoke",
      "folder": "$WORK/a",
      "command": "pwd > $OUT/pane1",
      "panes": [
        { "command": "pwd > $OUT/pane2" },
        { "folder": "$WORK/b", "command": "pwd > $OUT/pane3" }
      ],
      "arrangement": "grid"
    }
  ]
}
EOF

Xvfb "$DISPLAY_NUM" -screen 0 1200x800x24 >/dev/null 2>&1 &
XVFB_PID=$!
sleep 1

export DISPLAY=$DISPLAY_NUM GDK_BACKEND=x11 HOME=$WORK/home SHELL=/bin/bash \
    XDG_CONFIG_HOME=$WORK/config XDG_STATE_HOME=$WORK/state XDG_CACHE_HOME=$WORK/cache \
    DBUS_SESSION_BUS_ADDRESS=disabled: GSETTINGS_BACKEND=memory GTK_A11Y=none
unset WAYLAND_DISPLAY

(cd "$WORK" && exec "$BIN" --profile smoke >"$LOG" 2>&1) &
APP_PID=$!

# 1. A profile opens its panes, each in its folder, with its command run.
wait_for "$OUT/pane1" 30 || fail "profile pane 1 did not run its command"
wait_for "$OUT/pane2" 10 || fail "profile pane 2 did not run its command"
wait_for "$OUT/pane3" 10 || fail "profile pane 3 did not run its command"
[ "$(cat "$OUT/pane1")" = "$WORK/a" ] || fail "pane 1 is in $(cat "$OUT/pane1"), not $WORK/a"
[ "$(cat "$OUT/pane2")" = "$WORK/a" ] || fail "pane 2 should share the profile's folder"
[ "$(cat "$OUT/pane3")" = "$WORK/b" ] || fail "pane 3 is in $(cat "$OUT/pane3"), not $WORK/b"
pass "--profile opens a three-pane layout in the right folders"

WINDOW=$(xdotool search --name El-Terminal | tail -1)
[ -n "$WINDOW" ] || fail "no El-Terminal window"
xdotool windowfocus "$WINDOW"
sleep 0.5

# 2. Typing reaches the focused shell.
type_line "echo typed > $OUT/typed"
wait_for "$OUT/typed" 10 || fail "typed command did not run"
pass "typing reaches the shell"

# 3. Copy mode: select the output line above the prompt, copy, paste it back.
type_line "echo COPY-ME-123"
key ctrl+shift+x
key k
key V
key y
xdotool type --delay 15 "printf '%s' \""
key ctrl+shift+v
xdotool type --delay 15 "\" > $OUT/copied"
xdotool key Return
wait_for "$OUT/copied" 10 || fail "pasting the copy-mode text did not run"
[ "$(cat "$OUT/copied")" = "COPY-ME-123" ] || fail "copy mode copied '$(cat "$OUT/copied")'"
pass "copy mode copies the selected line"

# 4. Find in All Tabs: a match in another tab switches to it.
key ctrl+shift+t
sleep 1
type_line "WHERE=second-tab; echo FIND-ME-42; seq 1 200"
key ctrl+Page_Up
key ctrl+shift+h
xdotool type --delay 30 "FIND-ME-42"
sleep 1
# The first result is the command line; the second its output.
key Down
key Return
sleep 1
key Escape
type_line "echo \"[\$WHERE]\" > $OUT/where"
wait_for "$OUT/where" 10 || fail "no shell answered after Find in All Tabs"
[ "$(cat "$OUT/where")" = "[second-tab]" ] || fail "Find in All Tabs left focus in '$(cat "$OUT/where")'"
pass "Find in All Tabs jumps to the match's tab and gives focus back"

# 5. Quitting saves the session.
key ctrl+shift+q
for ((i = 0; i < 100; i++)); do
    kill -0 "$APP_PID" 2>/dev/null || break
    sleep 0.1
done
kill -0 "$APP_PID" 2>/dev/null && fail "window did not close on Ctrl+Shift+Q"
APP_PID=
SESSION=$WORK/config/el-terminal/session.json
[ -s "$SESSION" ] || fail "no session saved on quit"
grep -q '"Smoke"' "$SESSION" || fail "saved session lacks the profile's tab"
pass "quitting saves the session"

# 6. Nothing panicked along the way.
if grep -q 'panicked' "$LOG"; then
    fail "the app panicked"
fi
pass "no panics"
echo "UI smoke test passed"
