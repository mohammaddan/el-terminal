#!/usr/bin/env bash
# UI smoke test: drives a real El-Terminal window and checks the results
# through files the shells write, not screenshots.
#
#   tests/ui-smoke.sh [path/to/el-terminal]
#
# Settings, all optional:
#   UI_SMOKE_SHELL    shell to run (default /bin/bash; zsh and fish work too)
#   UI_SMOKE_BACKEND  x11 (default: Xvfb + xdotool) or wayland (headless
#                     sway + wtype)
#   UI_SMOKE_SSH      a command that logs in somewhere, e.g.
#                     "ssh -p 2222 localhost"; typing, copy mode and Find in
#                     All Tabs are then checked inside that session. Its
#                     host must share this machine's files.
#   UI_SMOKE_DISPLAY  X display to use (default :97)
#   UI_SMOKE_RELEASE  set to 1 for a release build, which can't crash on
#                     request; skips the crash report checks
#
# Everything runs in a throwaway HOME and XDG folders, so your own settings
# are never touched.
set -u

BIN=$(realpath "${1:-target/debug/el-terminal}")
SHELL_PATH=${UI_SMOKE_SHELL:-/bin/bash}
BACKEND=${UI_SMOKE_BACKEND:-x11}
SSH_COMMAND=${UI_SMOKE_SSH:-}
WORK=$(mktemp -d)
OUT=$WORK/out
LOG=$WORK/app.log
APP_PID=
SERVER_PID=

cleanup() {
    [ -n "$APP_PID" ] && kill "$APP_PID" 2>/dev/null
    [ -n "$SERVER_PID" ] && kill "$SERVER_PID" 2>/dev/null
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

# key ctrl+shift+x, key Down, key V: one key press with its modifiers.
# Every wtype call adds a new virtual keyboard, and a key sent before the
# app has loaded its keymap is lost, hence the pause (-s) before each one.
key() {
    if [ "$BACKEND" = wayland ]; then
        local parts mods name args=() m
        IFS=+ read -ra parts <<<"$1"
        name=${parts[-1]}
        mods=("${parts[@]:0:${#parts[@]}-1}")
        # wtype -k ignores case (-k H sends h), so send a lone letter as text.
        if [ ${#mods[@]} -eq 0 ] && [ ${#name} -eq 1 ]; then
            wtype -s 150 -- "$name"
            sleep 0.4
            return
        fi
        for m in "${mods[@]}"; do args+=(-M "$m"); done
        args+=(-k "$name")
        for m in "${mods[@]}"; do args+=(-m "$m"); done
        wtype -s 150 "${args[@]}"
    else
        xdotool key --clearmodifiers "$1"
    fi
    sleep 0.4
}

type_text() {
    if [ "$BACKEND" = wayland ]; then
        wtype -s 150 -d 10 -- "$1"
    else
        xdotool type --delay 15 -- "$1"
    fi
}

type_line() {
    type_text "$1"
    key Return
}

mkdir -p "$OUT" "$WORK/home" "$WORK/config/el-terminal" "$WORK/config/fish" \
    "$WORK/state" "$WORK/cache" "$WORK/a" "$WORK/b"
# A short prompt and no greeting in each shell.
printf "PS1='smoke\\\\$ '\n" >"$WORK/home/.bashrc"
printf "PROMPT='smoke%%%% '\n" >"$WORK/home/.zshrc"
# Ubuntu's global zshrc runs compinit, which stops at an "insecure
# directories" question on machines with group-writable completion folders
# (GitHub's runners) and swallows the first command typed.
echo 'skip_global_compinit=1' >"$WORK/home/.zshenv"
cat >"$WORK/config/fish/config.fish" <<'EOF'
set -g fish_greeting
function fish_prompt
    echo -n 'smoke> '
end
EOF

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
  "saved_commands": [
    { "name": "Fill Me", "command": "echo {first=one}-{second} > $OUT/saved" }
  ],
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

export HOME=$WORK/home SHELL=$SHELL_PATH \
    XDG_CONFIG_HOME=$WORK/config XDG_STATE_HOME=$WORK/state XDG_CACHE_HOME=$WORK/cache \
    DBUS_SESSION_BUS_ADDRESS=disabled: GSETTINGS_BACKEND=memory GTK_A11Y=none

if [ "$BACKEND" = wayland ]; then
    export XDG_RUNTIME_DIR=$WORK/run WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 \
        WLR_RENDERER=pixman GDK_BACKEND=wayland
    mkdir -m 700 "$XDG_RUNTIME_DIR"
    unset DISPLAY WAYLAND_DISPLAY
    echo 'output HEADLESS-1 resolution 1200x800' >"$WORK/sway.conf"
    sway -c "$WORK/sway.conf" >"$WORK/sway.log" 2>&1 &
    SERVER_PID=$!
    socket=
    for ((i = 0; i < 100; i++)); do
        socket=$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -name 'wayland-*' ! -name '*.lock' | head -1)
        [ -n "$socket" ] && break
        sleep 0.1
    done
    [ -n "$socket" ] || { cat "$WORK/sway.log"; fail "sway did not start"; }
    WAYLAND_DISPLAY=$(basename "$socket")
    export WAYLAND_DISPLAY
else
    DISPLAY_NUM=${UI_SMOKE_DISPLAY:-:97}
    Xvfb "$DISPLAY_NUM" -screen 0 1200x800x24 >/dev/null 2>&1 &
    SERVER_PID=$!
    sleep 1
    export DISPLAY=$DISPLAY_NUM GDK_BACKEND=x11
    unset WAYLAND_DISPLAY
fi

# The shortcut list prints in any terminal, without opening a window.
"$BIN" --shortcuts >"$WORK/shortcuts.txt" 2>"$LOG" || fail "--shortcuts failed"
grep -q 'Ctrl+Shift+P.*All commands' "$WORK/shortcuts.txt" || fail "--shortcuts printed: $(cat "$WORK/shortcuts.txt")"
pass "--shortcuts prints the list"

# 0. A crash leaves a report behind (debug builds crash on request).
CRASHES=$WORK/state/el-terminal/crashes
if [ -z "${UI_SMOKE_RELEASE:-}" ]; then
    (cd "$WORK" && EL_TERMINAL_TEST_CRASH=1 timeout 20 "$BIN" >"$WORK/crash.log" 2>&1)
    REPORT=$(find "$CRASHES" -name 'crash-*.new.txt' 2>/dev/null | head -1)
    [ -n "$REPORT" ] || { cat "$WORK/crash.log"; fail "a crash left no report"; }
    grep -q '^Panic: test crash' "$REPORT" || fail "the report lacks the panic message"
    grep -q '^Version: ' "$REPORT" || fail "the report lacks the version"
    grep -qF "$HOME" "$REPORT" && fail "the report shows the home folder"
    pass "a crash saves a report"
fi

(cd "$WORK" && exec "$BIN" --profile smoke >"$LOG" 2>&1) &
APP_PID=$!

# 1. A profile opens its panes, each in its folder, with its command run.
wait_for "$OUT/pane1" 30 || fail "profile pane 1 did not run its command"
wait_for "$OUT/pane2" 10 || fail "profile pane 2 did not run its command"
wait_for "$OUT/pane3" 10 || fail "profile pane 3 did not run its command"
[ "$(cat "$OUT/pane1")" = "$WORK/a" ] || fail "pane 1 is in $(cat "$OUT/pane1"), not $WORK/a"
[ "$(cat "$OUT/pane2")" = "$WORK/a" ] || fail "pane 2 should share the profile's folder"
[ "$(cat "$OUT/pane3")" = "$WORK/b" ] || fail "pane 3 is in $(cat "$OUT/pane3"), not $WORK/b"
pass "--profile opens a three-pane layout in the right folders ($(basename "$SHELL_PATH"), $BACKEND)"
if [ -z "${UI_SMOKE_RELEASE:-}" ]; then
    [ -e "$REPORT" ] && fail "the crash report wasn't mentioned at start"
    [ -n "$(find "$CRASHES" -name 'crash-*.txt' ! -name '*.new.txt')" ] || fail "the crash report is gone"
    pass "the next start mentions the crash"
fi

# Without a window manager, X leaves focus nowhere when a dialog closes.
refocus() {
    [ "$BACKEND" = x11 ] && xdotool windowfocus "$WINDOW"
    sleep 0.3
}

if [ "$BACKEND" = x11 ]; then
    WINDOW=$(xdotool search --name El-Terminal | tail -1)
    [ -n "$WINDOW" ] || fail "no El-Terminal window"
    xdotool windowfocus "$WINDOW"
fi
sleep 0.5

# Optionally carry on inside a remote login.
if [ -n "$SSH_COMMAND" ]; then
    type_line "$SSH_COMMAND"
    sleep 2
    type_line "echo \$SSH_CONNECTION > $OUT/ssh"
    wait_for "$OUT/ssh" 20 || fail "no shell answered over ssh"
    pass "logged in with: $SSH_COMMAND"
fi

# 2. Typing reaches the focused shell.
type_line "echo typed > $OUT/typed"
wait_for "$OUT/typed" 10 || fail "typed command did not run"
pass "typing reaches the shell"

# 3. Copy mode: select the line at the top of a cleared screen (whatever the
# prompt looks like), copy it and paste it back.
type_line "clear; echo COPY-ME-123"
sleep 0.5
key ctrl+shift+x
key H
key V
key y
type_text "printf '%s' \""
key ctrl+shift+v
type_line "\" > $OUT/copied"
wait_for "$OUT/copied" 10 || fail "pasting the copy-mode text did not run"
[ "$(cat "$OUT/copied")" = "COPY-ME-123" ] || fail "copy mode copied '$(cat "$OUT/copied")'"
pass "copy mode copies the selected line"

# 3b. Pasting several lines asks first; Escape pastes nothing.
type_line "clear; printf 'echo line%s >>$OUT/pasted\\n' 1 2"
sleep 0.5
key ctrl+shift+x
key H
key V
key j
key y
key ctrl+shift+v
sleep 1
key Escape
sleep 0.5
refocus
type_line "echo cancelled >>$OUT/pasted"
wait_for "$OUT/pasted" 10 || fail "the shell didn't answer after a cancelled paste"
[ "$(cat "$OUT/pasted")" = cancelled ] || fail "a cancelled paste still ran: $(cat "$OUT/pasted")"
key ctrl+shift+v
sleep 1
key Return
sleep 0.5
refocus
key Return
for ((i = 0; i < 100; i++)); do
    grep -q line2 "$OUT/pasted" && break
    sleep 0.1
done
[ "$(tr '\n' ' ' <"$OUT/pasted")" = "cancelled line1 line2 " ] ||
    fail "pasting two lines gave: $(cat "$OUT/pasted")"
pass "pasting several lines asks first"

# 3c. A saved command asks for its blanks and waits at the prompt.
key ctrl+shift+p
type_text "fill me"
key Return
sleep 0.7
type_text "two"
key Return
type_text "three"
key Return
sleep 0.7
refocus
[ -e "$OUT/saved" ] && fail "the saved command ran by itself"
key Return
wait_for "$OUT/saved" 10 || fail "the saved command wasn't at the prompt"
[ "$(cat "$OUT/saved")" = two-three ] || fail "the saved command gave '$(cat "$OUT/saved")'"
pass "a saved command is filled in and waits for Enter"

# 3d. Save Last Command keeps what was typed, without the prompt. (Commands
# inside an ssh login aren't marked.)
if [ -z "$SSH_COMMAND" ]; then
    type_line "echo 'keep  me' >$OUT/kept"
    wait_for "$OUT/kept" 10 || fail "the command to save did not run"
    sleep 0.5
    # An empty line isn't a command.
    key Return
    sleep 0.5
    key ctrl+shift+p
    type_text "save last"
    key Return
    sleep 0.7
    type_text "Kept"
    key Return
    sleep 0.7
    refocus
    python3 - "$WORK/config/el-terminal/settings.json" "echo 'keep  me' >$OUT/kept" <<'PY' || fail "the command wasn't saved as typed"
import json, sys
saved = json.load(open(sys.argv[1]))["saved_commands"]
print(saved)
sys.exit({"name": "Kept", "command": sys.argv[2]} not in saved or len(saved) != 2)
PY
    pass "Save Last Command keeps the command as typed"
fi

# 3e. The Saved Commands panel: Run replaces a half-typed line, and Delete.
rm -f "$OUT/saved"
# The cursor is in the middle: what is after it must not run either.
type_text "echo half-typed >$OUT/half"
key Home
key ctrl+shift+s
sleep 0.5
type_text "fill me"
key Tab
key space
sleep 0.7
# Long enough to need a second preview line; the form must stay open.
type_text "a-value-much-longer-than-the-default-one-which-wraps-the-preview"
key Return
type_text "five"
key Return
wait_for "$OUT/saved" 10 || fail "Run in the Saved Commands panel did nothing"
sleep 0.3
[ "$(cat "$OUT/saved")" = a-value-much-longer-than-the-default-one-which-wraps-the-preview-five ] || fail "the panel's Run gave '$(cat "$OUT/saved")'"
[ -e "$OUT/half" ] && fail "the panel's Run also ran the half-typed line"
refocus
key ctrl+shift+s
key ctrl+shift+s
sleep 0.5
type_text "fill me"
for _ in 1 2 3 4; do key Tab; done
key space
sleep 0.5
grep -q '"Fill Me"' "$WORK/config/el-terminal/settings.json" && fail "Delete kept the command"
key ctrl+shift+s
refocus
pass "the Saved Commands panel runs and deletes commands"

# 3f. The shell loaded the hook that reports command results.
[ -n "$(find "$WORK/cache/el-terminal/shell" -type f 2>/dev/null)" ] || fail "no shell hook was written"
pass "the shell reports command results"

# 4. Find in All Tabs: a match in another tab switches to it.
key ctrl+shift+t
sleep 1
type_line "cd $WORK/b; echo FIND-ME-42; seq 1 200"
sleep 0.5
key ctrl+Page_Up
key ctrl+shift+h
type_text "FIND-ME-42"
sleep 1
# The first result is the command line; the second its output.
key Down
key Return
sleep 1
key Escape
type_line "pwd > $OUT/where"
wait_for "$OUT/where" 10 || fail "no shell answered after Find in All Tabs"
[ "$(cat "$OUT/where")" = "$WORK/b" ] || fail "Find in All Tabs left focus in $(cat "$OUT/where")"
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
